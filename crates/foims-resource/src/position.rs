//! 机柜机位（positions）资源：U 位区间 CRUD 与占用设备的 IP 明细，
//! 供前端机位台账、机柜可视化与设备上架使用。
//!
//! 机位是机柜内的 U 位区间，可被设备占用并绑定 IP。列表过滤使用
//! sqlx `QueryBuilder` 动态拼接（关键字经 `escape_like` 转义、排序走
//! 白名单），行映射统一为 `query_as` + `FromRow` 强类型结构。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use sqlx::{PgExecutor, Postgres, QueryBuilder};
use uuid::Uuid;
use validator::Validate;

use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, msg};
use foims_models::{
    CabinetPosition, CabinetPositionCreate, CabinetPositionUpdate, CabinetPositionWithDetails,
    IpDetail,
};

use crate::helpers::PowerScope;

/// 追加机位列表过滤条件（关键字 + 机柜 + 机房），供 COUNT 与数据查询共用。
fn push_position_filters(
    builder: &mut QueryBuilder<Postgres>,
    search_pattern: Option<&str>,
    cabinet_id: Option<Uuid>,
    room_id: Option<Uuid>,
) {
    let mut first = true;
    if let Some(pattern) = search_pattern {
        builder
            .push(" WHERE (p.name ILIKE ")
            .push_bind(pattern)
            .push(" OR p.description ILIKE ")
            .push_bind(pattern)
            .push(")");
        first = false;
    }
    if let Some(cabinet_id) = cabinet_id {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("p.cabinet_id = ")
            .push_bind(cabinet_id);
        first = false;
    }
    if let Some(room_id) = room_id {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("c.room_id = ")
            .push_bind(room_id);
    }
}

/// GET /api/resources/positions：分页获取机位列表（支持关键字、机柜、机房过滤与白名单排序）。
pub async fn get_positions<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let search = query.get("search").cloned().unwrap_or_default();
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let cabinet_id = crate::helpers::parse_optional_uuid(&query, "cabinet_id")?;
    let room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY name DESC, p.id DESC",
        ("cabinet_name", "desc") => "ORDER BY cabinet_name DESC, name ASC, p.id ASC",
        ("cabinet_name", _) => "ORDER BY cabinet_name ASC, name ASC, p.id ASC",
        ("start_u", "desc") => "ORDER BY start_u DESC, name ASC, p.id ASC",
        ("start_u", _) => "ORDER BY start_u ASC, name ASC, p.id ASC",
        ("created_at", "desc") => "ORDER BY created_at DESC, p.id DESC",
        ("created_at", _) => "ORDER BY created_at ASC, p.id ASC",
        _ => "ORDER BY name ASC, p.id ASC",
    };

    let search_pattern = (!search.is_empty()).then(|| foims_common::net::escape_like(&search));

    let mut count_builder = QueryBuilder::<Postgres>::new(
        "SELECT COUNT(*) FROM positions p LEFT JOIN cabinets c ON p.cabinet_id = c.id",
    );
    push_position_filters(
        &mut count_builder,
        search_pattern.as_deref(),
        cabinet_id,
        room_id,
    );
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut data_builder = QueryBuilder::<Postgres>::new(
        r"SELECT p.id, p.name, p.cabinet_id,
                  c.name as cabinet_name, c.room_id, r.name as room_name,
                  p.start_u, p.end_u, p.description,
                  p.created_at::TIMESTAMPTZ as created_at, p.updated_at::TIMESTAMPTZ as updated_at
           FROM positions p
           LEFT JOIN cabinets c ON p.cabinet_id = c.id
           LEFT JOIN rooms r ON c.room_id = r.id",
    );
    push_position_filters(
        &mut data_builder,
        search_pattern.as_deref(),
        cabinet_id,
        room_id,
    );
    data_builder
        .push(" ")
        .push(order_clause)
        .push(" LIMIT ")
        .push_bind(pagination.page_size)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let items = data_builder
        .build_query_as::<CabinetPositionWithDetails>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(items, total, &pagination),
        "server.position.list_retrieved",
    ))
}

/// 批量复核机柜最终容量，供 CSV 全部写入后使用。返回首个越界机柜，
/// 不依据 CSV 中单行的旧容量或中间 U 值提前拒绝。
pub async fn validate_cabinets_positions_capacity(
    conn: &mut sqlx::PgConnection,
    cabinet_ids: &[Uuid],
) -> Result<(), AppError> {
    if cabinet_ids.is_empty() {
        return Ok(());
    }
    let exceeded: Option<(Uuid, i32, i32)> = sqlx::query_as(
        "SELECT c.id, c.capacity, MAX(p.end_u)::int AS max_end_u \
           FROM cabinets c JOIN positions p ON p.cabinet_id = c.id \
          WHERE c.id = ANY($1) \
          GROUP BY c.id, c.capacity \
         HAVING MAX(p.end_u) > c.capacity \
          LIMIT 1",
    )
    .bind(cabinet_ids)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((_, capacity, max_end_u)) = exceeded {
        tracing::warn!(capacity, max_end_u, "机柜最终容量低于机位结束 U");
        return Err(AppError::Validation(
            msg("server.position.u_exceeds_capacity")
                .with("capacity", capacity)
                .with("end_u", max_end_u),
        ));
    }
    Ok(())
}

/// U 位区间重叠预检（与 trg_check_position_overlap 触发器同口径）：
/// 预检返回 400；并发窗口由触发器兜底，触发 P0001 的语句统一在
/// map_err 中映射为校验错误。
pub(crate) async fn ensure_no_u_overlap(
    conn: &mut sqlx::PgConnection,
    cabinet_id: Option<Uuid>,
    start_u: i32,
    end_u: i32,
    exclude_id: Option<Uuid>,
) -> Result<(), AppError> {
    let overlap: i64 = sqlx::query_scalar(
        r"SELECT COUNT(*) FROM positions
           WHERE cabinet_id IS NOT DISTINCT FROM $1
             AND ($4::uuid IS NULL OR id != $4)
             AND start_u <= $3 AND end_u >= $2",
    )
    .bind(cabinet_id)
    .bind(start_u)
    .bind(end_u)
    .bind(exclude_id)
    .fetch_one(conn)
    .await?;
    if overlap > 0 {
        return Err(AppError::Validation(msg("server.position.u_range_overlap")));
    }
    Ok(())
}

/// 校验机位结束 U 不超过所属机柜容量；空调用仅适用于无柜机位。
pub(crate) async fn ensure_position_within_capacity(
    conn: &mut sqlx::PgConnection,
    cabinet_id: Option<Uuid>,
    end_u: i32,
) -> Result<(), AppError> {
    let Some(cabinet_id) = cabinet_id else {
        return Ok(());
    };
    let capacity: Option<i32> = sqlx::query_scalar("SELECT capacity FROM cabinets WHERE id = $1")
        .bind(cabinet_id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(capacity) = capacity else {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    };
    if end_u > capacity {
        return Err(AppError::Validation(
            msg("server.position.u_exceeds_capacity")
                .with("capacity", capacity)
                .with("end_u", end_u),
        ));
    }
    Ok(())
}

/// 按 UUID 顺序锁定房间行，保证所有涉及多房间的父资源迁移使用同一锁序。
pub(crate) async fn lock_rooms_in_order(
    conn: &mut sqlx::PgConnection,
    room_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut room_ids = room_ids.to_vec();
    room_ids.sort_unstable();
    room_ids.dedup();
    for room_id in room_ids {
        sqlx::query("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(room_id)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(())
}

/// 按“房间 → 机柜”顺序锁定机柜及其房间；多个 id 均按 UUID 排序。
///
/// 先快照房间并排序加锁，再锁机柜；若等待机柜期间其房间被其他事务迁走，
/// 返回 409 让调用方重试，避免在持有机柜后反向补锁房间形成死锁。
pub(crate) async fn lock_cabinets_in_order(
    conn: &mut sqlx::PgConnection,
    cabinet_ids: &[Option<Uuid>],
    extra_room_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut cabinet_ids = cabinet_ids.iter().flatten().copied().collect::<Vec<_>>();
    cabinet_ids.sort_unstable();
    cabinet_ids.dedup();

    let snapshots: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, room_id FROM cabinets WHERE id = ANY($1)")
            .bind(&cabinet_ids)
            .fetch_all(&mut *conn)
            .await?;
    if snapshots.len() != cabinet_ids.len() {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }
    let snapshot_rooms = snapshots
        .iter()
        .map(|(_, room_id)| *room_id)
        .chain(extra_room_ids.iter().copied())
        .collect::<Vec<_>>();
    lock_rooms_in_order(conn, &snapshot_rooms).await?;

    for cabinet_id in cabinet_ids {
        let current_room: Option<Uuid> =
            sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1 FOR UPDATE")
                .bind(cabinet_id)
                .fetch_optional(&mut *conn)
                .await?;
        let Some(current_room) = current_room else {
            return Err(AppError::NotFound(msg("server.cabinet.not_found")));
        };
        let snapshot_room = snapshots
            .iter()
            .find(|(id, _)| *id == cabinet_id)
            .map(|(_, room_id)| *room_id);
        if snapshot_room != Some(current_room) {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    Ok(())
}

/// 设备空间父引用的统一加锁入口：全部房间（UUID 排序）→ 机柜（排序）→
/// 机位（排序）→ 工位（排序）。
///
/// 设备更新可能同时涉及旧/新机位、旧/新工位以及旧/新房间，集成方应把
/// 所有相关 id 一次传入，避免逐次加锁形成反向顺序。父级快照在锁后复核，
/// 若已被并发迁移则返回 409，由调用方回滚并重试。
pub async fn lock_device_space_parents(
    conn: &mut sqlx::PgConnection,
    room_ids: &[Uuid],
    position_ids: &[Uuid],
    workstation_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut position_ids = position_ids.to_vec();
    position_ids.sort_unstable();
    position_ids.dedup();
    let mut workstation_ids = workstation_ids.to_vec();
    workstation_ids.sort_unstable();
    workstation_ids.dedup();

    let position_snapshots: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT p.id, p.cabinet_id, c.room_id \
         FROM positions p LEFT JOIN cabinets c ON c.id = p.cabinet_id \
         WHERE p.id = ANY($1)",
    )
    .bind(&position_ids)
    .fetch_all(&mut *conn)
    .await?;
    if position_snapshots.len() != position_ids.len() {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    }
    let workstation_snapshots: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, room_id FROM workstations WHERE id = ANY($1)")
            .bind(&workstation_ids)
            .fetch_all(&mut *conn)
            .await?;
    if workstation_snapshots.len() != workstation_ids.len() {
        return Err(AppError::NotFound(msg("server.workstation.not_found")));
    }

    let mut all_room_ids = room_ids.to_vec();
    all_room_ids.extend(
        position_snapshots
            .iter()
            .filter_map(|(_, _, room_id)| *room_id),
    );
    all_room_ids.extend(workstation_snapshots.iter().map(|(_, room_id)| *room_id));
    lock_rooms_in_order(conn, &all_room_ids).await?;

    let cabinet_ids = position_snapshots
        .iter()
        .map(|(_, cabinet_id, _)| *cabinet_id)
        .collect::<Vec<_>>();
    lock_cabinets_in_order(conn, &cabinet_ids, &[]).await?;

    for position_id in position_ids {
        let locked_parent: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT p.cabinet_id, c.room_id \
             FROM positions p LEFT JOIN cabinets c ON c.id = p.cabinet_id \
             WHERE p.id = $1 FOR UPDATE OF p",
        )
        .bind(position_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(locked_parent) = locked_parent else {
            return Err(AppError::NotFound(msg("server.position.not_found")));
        };
        let snapshot_parent = position_snapshots
            .iter()
            .find(|(id, _, _)| *id == position_id)
            .map(|(_, cabinet_id, room_id)| (*cabinet_id, *room_id));
        if Some(locked_parent) != snapshot_parent {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    for workstation_id in workstation_ids {
        let locked_room_id: Option<Uuid> =
            sqlx::query_scalar("SELECT room_id FROM workstations WHERE id = $1 FOR UPDATE")
                .bind(workstation_id)
                .fetch_optional(&mut *conn)
                .await?;
        let snapshot_room_id = workstation_snapshots
            .iter()
            .find(|(id, _)| *id == workstation_id)
            .map(|(_, room_id)| *room_id);
        if locked_room_id != snapshot_room_id {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    Ok(())
}

/// 单机位挂靠的便捷入口；设备更新涉及多个父引用时改用
/// [`lock_device_space_parents`] 一次汇总加锁。
pub async fn lock_position_for_device(
    conn: &mut sqlx::PgConnection,
    position_id: Uuid,
) -> Result<(), AppError> {
    lock_device_space_parents(conn, &[], &[position_id], &[]).await
}

/// 删除/同步路径的外键竞争统一映射为 409；23503 表示并发引用仍存在，
/// 不能沿用通用数据库错误的 400/500 语义。
pub(crate) fn map_parent_fk_error(error: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(db_err) = &error
        && db_err.code().as_deref() == Some("23503")
    {
        return AppError::Conflict(msg("server.db.fk_violation"));
    }
    AppError::from(error)
}

/// POST /api/resources/positions：创建机位（机位必须隶属机柜；同机柜内名称唯一、
/// U 位区间不得重叠，预检与写入同事务：缺机柜或区间重叠 400、机柜不存在 404、
/// 重名 409）。
pub async fn create_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetPositionCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 机位必须隶属机柜：cabinet_id 可空时既不受 UNIQUE(cabinet_id,name) 保护，
    // 也不受 U 位重叠触发器保护（db-schema-review R8，已实测确认）
    let Some(cabinet_id) = req.cabinet_id else {
        return Err(AppError::Validation(msg(
            "server.position.cabinet_required",
        )));
    };

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 锁机柜行使 U 位预检、重叠触发器检查与该机柜的并发机位写入串行化；
    // 触发器 SQL 需对 NEW.cabinet_id 锁同一父行（见交付 SQL）。
    lock_cabinets_in_order(&mut tx, &[Some(cabinet_id)], &[]).await?;

    // 重名预检：同机柜内（UNIQUE(cabinet_id, name)）；cabinet_id 可空，
    // 共享预检的 IS NOT DISTINCT FROM 与更新路径口径一致
    crate::helpers::ensure_unique_name(
        &mut *tx,
        "positions",
        Some("cabinet_id"),
        req.cabinet_id,
        &req.name,
        None,
        "server.position.name_exists",
    )
    .await?;

    ensure_position_within_capacity(&mut tx, Some(cabinet_id), req.end_u).await?;
    ensure_no_u_overlap(&mut tx, Some(cabinet_id), req.start_u, req.end_u, None).await?;

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO positions (id, name, cabinet_id, start_u, end_u, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(req.cabinet_id)
    .bind(req.start_u)
    .bind(req.end_u)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_positions_cabinet_name 冲突映射为 409；
        // 重叠预检的并发窗口由 trg_check_position_overlap 兜底
        // （自定义 SQLSTATE P0401 → 400，按错误码匹配不依赖消息文本）
        if let sqlx::Error::Database(ref db_err) = e {
            if db_err.is_unique_violation() {
                return AppError::Conflict(msg("server.position.name_exists"));
            }
            if db_err.code().as_deref() == Some("P0401") {
                return AppError::Validation(msg("server.position.u_range_overlap"));
            }
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let position = CabinetPosition {
        id,
        name: req.name.clone(),
        cabinet_id: req.cabinet_id,
        start_u: req.start_u,
        end_u: req.end_u,
        description: req.description.clone(),
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": position.name,
        "cabinet_id": position.cabinet_id,
        "start_u": position.start_u,
        "end_u": position.end_u,
        "description": position.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "cabinet_position",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(position, "server.position.created"))
}

/// 查询机位基础信息（含机柜/机房名称联表）。
async fn fetch_position_base(
    executor: impl PgExecutor<'_>,
    id: Uuid,
) -> Result<Option<CabinetPositionWithDetails>, sqlx::Error> {
    sqlx::query_as::<_, CabinetPositionWithDetails>(
        r"SELECT p.id, p.name, p.cabinet_id,
                  c.name as cabinet_name, c.room_id, r.name as room_name,
                  p.start_u, p.end_u, p.description,
                  p.created_at::TIMESTAMPTZ, p.updated_at::TIMESTAMPTZ
           FROM positions p
           LEFT JOIN cabinets c ON p.cabinet_id = c.id
           LEFT JOIN rooms r ON c.room_id = r.id
           WHERE p.id = $1",
    )
    .bind(id)
    .fetch_optional(executor)
    .await
}

/// 查询占用机位的设备所绑定的 IP 明细。
async fn fetch_position_ips(
    executor: impl PgExecutor<'_>,
    id: Uuid,
) -> Result<Vec<IpDetail>, sqlx::Error> {
    sqlx::query_as(
        r"SELECT m.id, m.device_interface_id, di.device_id, m.subnet_id,
           nc.network_region_id AS network_region_id,
           nc.name AS network_name, nr.name AS network_region,
           host(m.ip_address) as ip_address, m.ip_version, di.mac_address AS mac_address,
           m.status, m.last_seen, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
           FROM interface_ips m
           JOIN device_interfaces di ON m.device_interface_id = di.id
           JOIN devices d ON di.device_id = d.id
           LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
           LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
           WHERE d.position_id = $1
           ORDER BY m.ip_address",
    )
    .bind(id)
    .fetch_all(executor)
    .await
}

/// GET /api/resources/positions/{id}：获取机位详情（含占用设备的 IP 明细；
/// 机位不存在 404）。
pub async fn get_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut position = fetch_position_base(&conn, id)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.position.not_found")))?;
    position.ips = fetch_position_ips(&conn, id).await?;

    Ok(foims_common::ok_json(position, "server.position.fetched"))
}

/// PUT /api/resources/positions/{id}：更新机位（字段缺失经 COALESCE 保留旧值；
/// 换柜时按目标房间与机柜的功率上限复核在柜设备，重名与 U 位重叠沿用创建口径：
/// 机位或机柜不存在 404、功率超限或区间重叠 400、重名 409）。
pub async fn update_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetPositionUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 现值一次取回：存在性校验 + 重名/U位/功率预检共用的
    // cabinet_id 与 U 区间（避免同一行反复查询）
    let existing: Option<(Option<Uuid>, i32, i32)> =
        sqlx::query_as("SELECT cabinet_id, start_u, end_u FROM positions WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((snapshot_cabinet_id, _, _)) = existing else {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    };

    let target_cabinet_id = req.cabinet_id.flatten();
    // 先锁房间/机柜，再锁机位行；换柜按 id 固定顺序锁源/目标两个父行，
    // 避免两个反向迁移互相等待。
    lock_cabinets_in_order(&mut tx, &[snapshot_cabinet_id, target_cabinet_id], &[]).await?;
    let Some((cur_cabinet_id, cur_start_u, cur_end_u)) =
        sqlx::query_as::<_, (Option<Uuid>, i32, i32)>(
            "SELECT cabinet_id, start_u, end_u FROM positions WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    };

    // 重名预检：以最终生效机柜为口径（UNIQUE(cabinet_id, name)，
    // NULL 与任意值互不相同，用 IS NOT DISTINCT FROM 覆盖清空后的比对）
    if let Some(name) = &req.name {
        let effective_cabinet_id: Option<Uuid> = match req.cabinet_id {
            Some(cabinet_id) => cabinet_id,
            None => cur_cabinet_id,
        };
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "positions",
            Some("cabinet_id"),
            effective_cabinet_id,
            name,
            Some(id),
            "server.position.name_exists",
        )
        .await?;
    }

    // U 位重叠预检：以最终生效的机柜与区间为口径
    {
        let final_cabinet_id = if req.cabinet_id.is_some() {
            req.cabinet_id.flatten()
        } else {
            cur_cabinet_id
        };
        let final_start_u = req.start_u.unwrap_or(cur_start_u);
        let final_end_u = req.end_u.unwrap_or(cur_end_u);
        ensure_position_within_capacity(&mut tx, final_cabinet_id, final_end_u).await?;
        ensure_no_u_overlap(
            &mut tx,
            final_cabinet_id,
            final_start_u,
            final_end_u,
            Some(id),
        )
        .await?;
    }

    // 功率容量校验：机位变更归属机柜时，挂载设备随位迁移计入目标
    // 机柜/房间功耗合计，不得超过其总功率上限。锁序与设备写入路径
    // 一致（房间行 → 机柜行 FOR UPDATE），防止校验-写入竞态；
    // 清空归属（Some(None)）或机柜未变化时分配只减不增，无需校验。
    // 房间口径先排除本机位全部设备再计入其功耗合计，兼容设备
    // room_id 尚未随位更新的存量数据（避免同房间内双算）。
    if let Some(target_cabinet_id) = req.cabinet_id.flatten()
        && cur_cabinet_id != Some(target_cabinet_id)
    {
        let moving_watts: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(power_watts), 0) FROM devices WHERE position_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if moving_watts > 0 {
            // 锁序 1：目标机柜所在房间行
            let (target_room_id, room_limit): (Uuid, Option<i32>) = sqlx::query_as(
                "SELECT r.id, r.total_power_watts \
                 FROM rooms r JOIN cabinets c ON c.room_id = r.id \
                 WHERE c.id = $1 FOR UPDATE OF r",
            )
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;
            // 锁序 2：目标机柜行
            let cabinet_limit: Option<i32> = sqlx::query_scalar(
                "SELECT total_power_watts FROM cabinets WHERE id = $1 FOR UPDATE",
            )
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;

            if let Some(total) = room_limit {
                let allocated: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(SUM(power_watts), 0) FROM devices \
                     WHERE room_id = $1 AND position_id IS DISTINCT FROM $2",
                )
                .bind(target_room_id)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
                if allocated + moving_watts > i64::from(total) {
                    return Err(AppError::Validation(
                        msg("server.device.room_power_exceeded")
                            .with("allocated", allocated)
                            .with("power", moving_watts)
                            .with("total", total),
                    ));
                }
            }

            // 机柜口径：移动设备挂在源机柜（或未归属），目标机柜
            // 合计天然不含它们，直接累加移动功耗
            if let Some(total) = cabinet_limit {
                let allocated = PowerScope::Cabinet(target_cabinet_id)
                    .allocated_power_excluding(&mut tx, None)
                    .await?;
                if allocated + moving_watts > i64::from(total) {
                    return Err(AppError::Validation(
                        msg("server.device.cabinet_power_exceeded")
                            .with("allocated", allocated)
                            .with("power", moving_watts)
                            .with("total", total),
                    ));
                }
            }
        }
    }

    sqlx::query(
        "UPDATE positions SET
         name = COALESCE($1, name),
         cabinet_id = CASE WHEN $2::boolean THEN $3::uuid ELSE cabinet_id END,
         start_u = COALESCE($4, start_u),
         end_u = COALESCE($5, end_u),
         description = CASE WHEN $6::boolean THEN $7::text ELSE description END,
         updated_at = $8
         WHERE id = $9",
    )
    .bind(&req.name)
    .bind(req.cabinet_id.is_some())
    .bind(req.cabinet_id.flatten())
    .bind(req.start_u)
    .bind(req.end_u)
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(Utc::now())
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_positions_cabinet_name 冲突映射为 409；
        // 重叠预检的并发窗口由 trg_check_position_overlap 兜底
        // （自定义 SQLSTATE P0401 → 400，按错误码匹配不依赖消息文本）
        if let sqlx::Error::Database(ref db_err) = e {
            if db_err.is_unique_violation() {
                return AppError::Conflict(msg("server.position.name_exists"));
            }
            if db_err.code().as_deref() == Some("P0401") {
                return AppError::Validation(msg("server.position.u_range_overlap"));
            }
        }
        AppError::from(e)
    })?;

    // 换柜后机位上的设备跟随新机柜房间（设备位置不变量 I1）：positions 已
    // 落库，设备行的 BEFORE 触发器回查的就是新房间；未归属机柜时无房间
    // 约束，不做联动
    let final_cabinet_id: Option<Uuid> = if req.cabinet_id.is_some() {
        req.cabinet_id.flatten()
    } else {
        cur_cabinet_id
    };
    if let Some(target_cabinet_id) = final_cabinet_id
        && cur_cabinet_id != final_cabinet_id
    {
        let target_room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1")
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;
        crate::helpers::sync_devices_room(
            &mut tx,
            crate::helpers::DeviceScope::Position(id),
            target_room_id,
        )
        .await?;
    }

    let mut result = fetch_position_base(&mut *tx, id)
        .await?
        .ok_or_else(|| AppError::Internal(msg("server.position.detail_query_failed")))?;
    result.ips = fetch_position_ips(&mut *tx, id).await?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": result.name,
        "cabinet_id": result.cabinet_id,
        "start_u": result.start_u,
        "end_u": result.end_u,
        "description": result.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "cabinet_position",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(result, "server.position.updated"))
}

/// DELETE /api/resources/positions/{id}：删除机位（不存在 404；被设备占用时
/// 400，占用检查与删除同事务）。
pub async fn delete_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 与设备挂靠共用“房间 → 机柜 → 机位”锁及父行锁；锁后 COUNT 才能
    // 与并发设备创建/移动串行化，避免 ON DELETE SET NULL 静默清空归属。
    lock_position_for_device(&mut tx, id).await?;

    let device_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE position_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if device_count > 0 {
        return Err(AppError::Validation(msg(
            "server.position.occupied_by_device",
        )));
    }

    sqlx::query("DELETE FROM positions WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_parent_fk_error)?;

    tx.commit().await.map_err(map_parent_fk_error)?;

    let details = serde_json::json!({
        "position_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "cabinet_position",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.position.deleted"))
}
