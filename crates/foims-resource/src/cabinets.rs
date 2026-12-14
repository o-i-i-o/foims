//! 机柜（cabinets）资源：机柜 CRUD、柜内机位差量同步与区域/网段视图，
//! 供前端机柜管理与设备上架定位使用。

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;

use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::dependencies::{DEPENDENCY_ITEM_LIMIT, DependencyItem, DependencyNode};
use foims_common::msg;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{
    Cabinet, CabinetCreate, CabinetPositionsSync, CabinetUpdate, CabinetWithNetworks, NetworkInfo,
    PatchPanelBrief, PositionBrief, PositionSyncItem,
};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;
use validator::Validate;

/// GET /api/resources/cabinets：分页获取机柜列表（关键字与房间过滤、白名单排序，批量补齐房间名/机位数/已分配功率）。
pub async fn get_cabinets<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    let search_pattern = foims_common::net::escape_like(&search);
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let parsed_room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;

    // ORDER BY 白名单，未匹配时回落默认序，避免注入；各查询分支 push 的排序段
    // 只取此处的常量
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY c.name DESC, c.id DESC",
        ("room_name", "desc") => "ORDER BY rm.name DESC NULLS LAST, c.name ASC, c.id ASC",
        ("room_name", _) => "ORDER BY rm.name ASC NULLS LAST, c.name ASC, c.id ASC",
        ("capacity", "desc") => "ORDER BY c.capacity DESC, c.name ASC, c.id ASC",
        ("capacity", _) => "ORDER BY c.capacity ASC, c.name ASC, c.id ASC",
        ("created_at", "desc") => "ORDER BY c.created_at DESC, c.id DESC",
        ("created_at", _) => "ORDER BY c.created_at ASC, c.id ASC",
        _ => "ORDER BY c.name ASC, c.id ASC",
    };

    let (total, cabinets) = if search.is_empty() && parsed_room_id.is_none() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets c")
            .fetch_one(&state.pool()?.get_conn())
            .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id",
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else if parsed_room_id.is_some() && search.is_empty() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets c WHERE c.room_id = $1")
            .bind(parsed_room_id)
            .fetch_one(&state.pool()?.get_conn())
            .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.room_id = ",
        );
        qb.push_bind(parsed_room_id);
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else if parsed_room_id.is_some() {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cabinets c WHERE c.room_id = $1 AND (c.name ILIKE $2 OR c.description ILIKE $2)"
        )
        .bind(parsed_room_id)
        .bind(&search_pattern)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.room_id = ",
        );
        qb.push_bind(parsed_room_id)
            .push(" AND (c.name ILIKE ")
            .push_bind(&search_pattern)
            .push(" OR c.description ILIKE ")
            .push_bind(&search_pattern)
            .push(")");
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cabinets c WHERE c.name ILIKE $1 OR c.description ILIKE $1",
        )
        .bind(&search_pattern)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.name ILIKE ",
        );
        qb.push_bind(&search_pattern)
            .push(" OR c.description ILIKE ")
            .push_bind(&search_pattern);
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    };

    // 机位数与房间名批量查询（ANY($1)）后内存组装，
    // 替代逐行 2 次查询的 N+1 模式（room.rs 批量写法同口径）
    let cabinet_ids: Vec<Uuid> = cabinets.iter().map(|c| c.id).collect();
    let position_counts: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT cabinet_id, COUNT(*) FROM positions WHERE cabinet_id = ANY($1) GROUP BY cabinet_id",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let position_count_map: std::collections::HashMap<Uuid, i64> =
        position_counts.into_iter().collect();
    // 已分配功率批量查询（经机位关联的设备功耗求和），与机位数同口径
    let allocated_powers: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1) GROUP BY p.cabinet_id",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let allocated_power_map: std::collections::HashMap<Uuid, i64> =
        allocated_powers.into_iter().collect();
    let room_names: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT r.id, r.name FROM rooms r JOIN cabinets c ON c.room_id = r.id WHERE c.id = ANY($1)",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let room_name_map: std::collections::HashMap<Uuid, String> = room_names.into_iter().collect();

    let cabinets_with_networks = cabinets
        .into_iter()
        .map(|cabinet| {
            let cabinet_id = cabinet.id;
            CabinetWithNetworks {
                room_name: room_name_map.get(&cabinet.room_id).cloned(),
                position_count: position_count_map.get(&cabinet_id).copied().unwrap_or(0),
                id: cabinet.id,
                name: cabinet.name,
                room_id: cabinet.room_id,
                capacity: cabinet.capacity,
                total_power_watts: cabinet.total_power_watts,
                allocated_power_watts: allocated_power_map.get(&cabinet_id).copied().unwrap_or(0),
                positions: None,
                patch_panels: None,
                description: cabinet.description,
                created_at: cabinet.created_at,
                updated_at: cabinet.updated_at,
            }
        })
        .collect();

    Ok(foims_common::ok_json(
        paged_response(cabinets_with_networks, total, &pagination),
        "server.cabinet.fetched",
    ))
}

/// GET /api/resources/network-regions/{id}/cabinets：获取网络区域下的机柜（可按网段收敛，
/// 网段不属于该区域时 400；不分页，按名称排序）。
pub async fn get_cabinets_by_network_region<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(region_id_str): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    let Ok(region_id) = Uuid::parse_str(&region_id_str) else {
        return Err(AppError::Validation(msg(
            "server.network.region_id_invalid",
        )));
    };

    // 显式拒绝非法 UUID 而非静默退化为全量列表（与 room_id 过滤同口径）
    let subnet_id_filter = match query.get("subnet_id") {
        Some(s) => Some(Uuid::parse_str(s).map_err(|e| {
            AppError::Validation(
                msg("server.common.invalid_param")
                    .with("param", "subnet_id")
                    .with("error", e),
            )
        })?),
        None => None,
    };

    let cabinets = if let Some(subnet_id) = subnet_id_filter {
        // 归属校验：提供的网段必须属于路径中的区域，防止跨区域越权枚举
        let network_in_region: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1 AND network_region_id = $2)",
        )
        .bind(subnet_id)
        .bind(region_id)
        .fetch_one(&state.pool()?.get_conn())
        .await?;
        if !network_in_region {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "subnet_id"),
            ));
        }
        sqlx::query_as::<_, Cabinet>(
            r"SELECT DISTINCT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at, c.updated_at
               FROM cabinets c
               LEFT JOIN rooms r ON c.room_id = r.id
               LEFT JOIN room_networks rn ON r.id = rn.room_id
               WHERE rn.subnet_id = $1
               ORDER BY c.name"
        )
        .bind(subnet_id)
        .fetch_all(&state.pool()?.get_conn())
        .await?
    } else {
        sqlx::query_as::<_, Cabinet>(
            r"SELECT DISTINCT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at, c.updated_at
               FROM cabinets c
               LEFT JOIN rooms r ON c.room_id = r.id
               LEFT JOIN room_networks rn ON r.id = rn.room_id
               LEFT JOIN network_cidrs nc ON rn.subnet_id = nc.id
               WHERE nc.network_region_id = $1
               ORDER BY c.name"
        )
        .bind(region_id)
        .fetch_all(&state.pool()?.get_conn())
        .await?
    };

    Ok(foims_common::ok_json(cabinets, "server.cabinet.fetched"))
}

/// POST /api/resources/cabinets：创建机柜（房间房型与同房间重名预检、写入同事务：房型不允许或房间不存在 400，
/// 重名 409）。
pub async fn create_cabinet<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 重名预检、引用存在性校验与写入放同一事务，避免 TOCTOU 与残缺写入
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 与房间删除共用房间行锁，防止校验后、INSERT 前房间被删除。
    crate::position::lock_rooms_in_order(&mut tx, &[req.room_id]).await?;
    // 空间归属校验：房间存在且房型允许放机柜（机房/弱电井类，不允许办公区堆机柜）
    let space = crate::helpers::load_room_space(&mut *tx, req.room_id).await?;
    if !crate::helpers::room_allows_cabinet(&space.room_type) {
        return Err(AppError::Validation(msg("server.room.cabinet_not_allowed")));
    }

    // 重名预检：同房间内（UNIQUE(room_id, name)）
    crate::helpers::ensure_unique_name(
        &mut *tx,
        "cabinets",
        Some("room_id"),
        Some(req.room_id),
        &req.name,
        None,
        "server.cabinet.name_exists",
    )
    .await?;

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO cabinets (id, name, room_id, capacity, total_power_watts, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(req.room_id)
    .bind(req.capacity)
    .bind(req.total_power_watts)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_cabinets_room_name 冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.cabinet.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let cabinet = Cabinet {
        id,
        name: req.name.clone(),
        room_id: req.room_id,
        capacity: req.capacity,
        total_power_watts: req.total_power_watts,
        description: req.description.clone(),
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": cabinet.name,
        "room_id": cabinet.room_id,
        "capacity": cabinet.capacity,
        "description": cabinet.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "cabinet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(cabinet, "server.cabinet.created"))
}

/// GET /api/resources/cabinets/{id}：获取机柜详情（含机位与配线架清单、机位数与已分配功率摘要；
/// 机柜不存在返回 404）。
pub async fn get_cabinet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let cabinet = sqlx::query_as::<_, Cabinet>(
        "SELECT id, name, room_id, capacity, total_power_watts, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM cabinets WHERE id = $1"
    ).bind(id)
    .fetch_optional(&state.pool()?.get_conn()).await?
    .ok_or_else(|| AppError::NotFound(msg("server.cabinet.not_found")))?;

    let position_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
            .bind(cabinet.id)
            .fetch_one(&state.pool()?.get_conn())
            .await?;

    // 已分配功率：柜内经机位关联的设备功耗之和（SUM 忽略 NULL）
    let allocated_power: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = $1",
    )
    .bind(cabinet.id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let room_name: Option<String> = sqlx::query_scalar("SELECT name FROM rooms WHERE id = $1")
        .bind(cabinet.room_id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;

    let pos_rows = sqlx::query(
        "SELECT id, name, start_u, end_u, description FROM positions WHERE cabinet_id = $1 ORDER BY start_u, name",
    )
    .bind(cabinet.id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let positions: Vec<PositionBrief> = pos_rows
        .iter()
        .map(|r| PositionBrief {
            id: r.get("id"),
            name: r.get("name"),
            start_u: r.get("start_u"),
            end_u: r.get("end_u"),
            description: r.get("description"),
        })
        .collect();

    let pp_rows =
        sqlx::query("SELECT id, name FROM patch_panels WHERE cabinet_id = $1 ORDER BY name")
            .bind(cabinet.id)
            .fetch_all(&state.pool()?.get_conn())
            .await?;
    let patch_panels: Vec<PatchPanelBrief> = pp_rows
        .iter()
        .map(|r| PatchPanelBrief {
            id: r.get("id"),
            name: r.get("name"),
        })
        .collect();

    let cabinet_with_networks = CabinetWithNetworks {
        id: cabinet.id,
        name: cabinet.name,
        room_id: cabinet.room_id,
        room_name,
        capacity: cabinet.capacity,
        total_power_watts: cabinet.total_power_watts,
        allocated_power_watts: allocated_power,
        position_count,
        positions: Some(positions),
        patch_panels: Some(patch_panels),
        description: cabinet.description,
        created_at: cabinet.created_at,
        updated_at: cabinet.updated_at,
    };

    Ok(foims_common::ok_json(
        cabinet_with_networks,
        "server.cabinet.fetched",
    ))
}

/// PUT /api/resources/cabinets/{id}：更新机柜（缺省字段保留旧值、null 清空总功率
/// 上限；行锁内复核房型/重名/功率后写入，换房时级联迁移柜内设备：房型不允许或
/// 新上限低于在柜设备功耗 400、机柜不存在 404、重名 409）。
pub async fn update_cabinet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 预检（存在性/重名/引用）与写入放同一事务，避免 TOCTOU；
    // 首查即 FOR UPDATE 锁行，为后续功率上限校验关闭并发写入窗口
    let mut tx = state.pool()?.get_conn().begin().await?;

    let current_room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.cabinet.not_found")))?;

    let effective_room_id = req.room_id.unwrap_or(current_room_id);
    // 房间 → 机柜固定锁序；换房同时锁源/目标房间并复核机柜未被并发迁走。
    crate::position::lock_cabinets_in_order(
        &mut tx,
        &[Some(id)],
        &[current_room_id, effective_room_id],
    )
    .await?;
    let locked_room_id: Uuid =
        sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if locked_room_id != current_room_id {
        return Err(AppError::Conflict(msg("server.db.conflict")));
    }

    // 空间归属校验：目标房间（缺省沿用现值）必须存在且房型允许放机柜。
    // 房型不可被改成与柜不兼容（update_room 拦截），故此处对现值同样复核
    let space = crate::helpers::load_room_space(&mut *tx, effective_room_id).await?;
    if !crate::helpers::room_allows_cabinet(&space.room_type) {
        return Err(AppError::Validation(msg("server.room.cabinet_not_allowed")));
    }

    // 重名预检：同房间内（UNIQUE(room_id, name)）名称冲突
    if let Some(name) = &req.name {
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "cabinets",
            Some("room_id"),
            Some(effective_room_id),
            name,
            Some(id),
            "server.cabinet.name_exists",
        )
        .await?;
    }

    if let Some(capacity) = req.capacity {
        let max_end_u: Option<i32> =
            sqlx::query_scalar("SELECT MAX(end_u) FROM positions WHERE cabinet_id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if max_end_u.is_some_and(|end_u| end_u > capacity) {
            return Err(AppError::Validation(
                msg("server.cabinet.capacity_below_positions")
                    .with("capacity", capacity)
                    .with("max_end_u", max_end_u.unwrap_or_default()),
            ));
        }
    }

    if let Some(Some(limit)) = req.total_power_watts {
        crate::helpers::ensure_power_limit_covers_allocated(
            &mut tx,
            crate::helpers::PowerScope::Cabinet(id),
            limit,
            "server.cabinet.power_exceeded",
        )
        .await?;
    }

    let now = Utc::now();

    sqlx::query(
        "UPDATE cabinets SET
         name = COALESCE($1, name),
         room_id = COALESCE($2, room_id),
         capacity = COALESCE($3, capacity),
         total_power_watts = CASE WHEN $4::boolean THEN $5 ELSE total_power_watts END,
         description = CASE WHEN $6::boolean THEN $7::text ELSE description END,
         updated_at = $8
         WHERE id = $9",
    )
    .bind(&req.name)
    .bind(req.room_id)
    .bind(req.capacity)
    .bind(req.total_power_watts.is_some())
    .bind(req.total_power_watts.flatten())
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_cabinets_room_name 冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.cabinet.name_exists"));
        }
        AppError::from(e)
    })?;

    // 仅 room_id 实际变化时同步设备；名称/容量等更新不做无效设备扫描。
    if effective_room_id != current_room_id {
        // 父侧 cabinets 先落库，再改 devices.room_id——设备行 BEFORE
        // 触发器会回查新房间，顺序颠倒会拿旧房间报错。
        crate::helpers::sync_devices_room(
            &mut tx,
            crate::helpers::DeviceScope::Cabinet(id),
            effective_room_id,
        )
        .await?;
    }

    tx.commit().await?;

    let cabinet = sqlx::query_as::<_, Cabinet>(
        "SELECT id, name, room_id, capacity, total_power_watts, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM cabinets WHERE id = $1"
    ).bind(id)
    .fetch_one(&state.pool()?.get_conn()).await?;

    let details = serde_json::json!({
        "name": cabinet.name,
        "room_id": cabinet.room_id,
        "capacity": cabinet.capacity,
        "total_power_watts": cabinet.total_power_watts,
        "description": cabinet.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "cabinet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(cabinet, "server.cabinet.updated"))
}

/// DELETE /api/resources/cabinets/{id}：删除机柜（存在机位、机位被设备占用或配线架被线路引用时 400，
/// 检查与删除同事务；不存在 404）。
pub async fn delete_cabinet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    // 计数检查与 DELETE 放同一事务，避免检查后被并发写入绕过、
    // 触发 CASCADE 静默清空设备关联
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 先锁房间/机柜父行，再做机位与设备计数；设备挂靠同一机柜时必经
    // lock_position_for_device，因而无法在 COUNT 后并发提交。
    crate::position::lock_cabinets_in_order(&mut tx, &[Some(id)], &[]).await?;

    // 配线架会随机柜级联删除：先锁全部端点，再检查链路引用，避免与
    // 并发链路创建交叉。父机柜锁已由 lock_cabinets_in_order 获取。
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM patch_panels WHERE cabinet_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;

    let position_count =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if position_count > 0 {
        return Err(AppError::Validation(msg("server.cabinet.has_positions")));
    }

    // 双保险：机位上仍挂着设备时拒绝删除（positions 级联删除会把
    // devices.position_id 置空，静默清空设备归属）
    let device_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM devices d \
         JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if device_count > 0 {
        return Err(AppError::Validation(msg("server.cabinet.position_in_use")));
    }

    // 配线架被线路引用时禁止删除（未引用的配线架随外键级联删除）
    let linked_pp_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM patch_panels pp \
         WHERE pp.cabinet_id = $1 \
         AND EXISTS ( \
             SELECT 1 FROM cable_links cl \
             WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
         )",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if linked_pp_count > 0 {
        return Err(AppError::Validation(msg(
            "server.cabinet.patch_panel_linked",
        )));
    }

    sqlx::query("DELETE FROM cabinets WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    tx.commit()
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    let details = serde_json::json!({
        "cabinet_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "cabinet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.cabinet.deleted"))
}

/// GET /api/resources/cabinets/{id}/dependencies：删除机柜前的关联资源预检
/// （机柜不存在 404；返回空数组表示无关联资源，可直接删除）。
/// 拦截口径与 delete_cabinet 一致：机位（明细附占用设备数）与被线路引用的配线架。
pub async fn get_cabinet_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let cabinet_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM cabinets WHERE id = $1)")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    if !cabinet_exists {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }

    // 机位：总数 + 名称抽样，明细附占用设备数（与 delete_cabinet 双保险口径一致）
    let position_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let positions: Vec<DependencyItem> = sqlx::query(
        "SELECT p.name, \
         (SELECT COUNT(*) FROM devices d WHERE d.position_id = p.id) AS device_count \
         FROM positions p WHERE p.cabinet_id = $1 ORDER BY p.start_u LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![DependencyNode {
            kind: "device".to_string(),
            count: row.get("device_count"),
            items: Vec::new(),
        }],
    })
    .collect();

    // 被线路引用的配线架（未引用的配线架随外键级联删除，不拦截）
    let patch_panel_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM patch_panels pp \
         WHERE pp.cabinet_id = $1 \
         AND EXISTS ( \
             SELECT 1 FROM cable_links cl \
             WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
         )",
    )
    .bind(id)
    .fetch_one(&conn)
    .await?;
    let patch_panels: Vec<DependencyItem> = sqlx::query(
        "SELECT pp.name, \
         (SELECT COUNT(*) FROM cable_links cl \
          WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
             OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id)) AS link_count \
         FROM patch_panels pp \
         WHERE pp.cabinet_id = $1 \
         AND EXISTS ( \
             SELECT 1 FROM cable_links cl \
             WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
         ) ORDER BY pp.name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![DependencyNode {
            kind: "cable_link".to_string(),
            count: row.get("link_count"),
            items: Vec::new(),
        }],
    })
    .collect();

    let nodes: Vec<DependencyNode> = [
        DependencyNode {
            kind: "cabinet_position".to_string(),
            count: position_count,
            items: positions,
        },
        DependencyNode {
            kind: "patch_panel".to_string(),
            count: patch_panel_count,
            items: patch_panels,
        },
    ]
    .into_iter()
    .filter(|node| node.count > 0)
    .collect();

    Ok(foims_common::ok_json(
        nodes,
        "server.dependencies.retrieved",
    ))
}

/// GET /api/resources/cabinets/{id}/networks：获取机柜所属房间绑定的网段列表（不分页；
/// 机柜不存在返回 404）。
pub async fn get_cabinet_networks<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing_cabinet = sqlx::query_scalar::<_, Uuid>("SELECT id FROM cabinets WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;

    if existing_cabinet.is_none() {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }

    let cabinet_networks = sqlx::query_as::<_, NetworkInfo>(
        r"SELECT n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text as ipv4_cidr, n.ipv6_cidr::text as ipv6_cidr 
           FROM rooms r 
           JOIN room_networks rn ON r.id = rn.room_id
           JOIN network_cidrs n ON rn.subnet_id = n.id 
           JOIN network_regions nr ON n.network_region_id = nr.id 
           WHERE r.id = (SELECT room_id FROM cabinets WHERE id = $1) 
           -- 房型口径与 sync_room_children 对齐：OTHER 房型的机柜同样参与机柜子网（R7）
           AND r.room_type IN ('DATA_CENTER', 'TELECOM_CLOSET', 'OTHER')",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        cabinet_networks,
        "server.cabinet.networks_fetched",
    ))
}

/// PUT /api/resources/cabinets/{id}/positions：差量同步机柜机位（请求缺失项删除，被设备占用时 400；
/// 逐项重名与 U 位重叠预检后新增或更新，整批同事务）。
pub async fn sync_cabinet_positions<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetPositionsSync>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 机柜存在性检查放进同步事务内，避免事务外的快照读与后续写入
    // 之间出现 TOCTOU（与 sync_room_children 同口径）
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 全量同步开始即锁房间/机柜；新增、更新、删除及设备挂靠均串行化，
    // 删除项的 COUNT 与 DELETE 不会被并发机位/设备写入穿过。
    crate::position::lock_cabinets_in_order(&mut tx, &[Some(id)], &[]).await?;

    let now = Utc::now();

    let items: &Vec<PositionSyncItem> = &req.positions;
    let existing_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM positions WHERE cabinet_id = $1")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;

    let request_ids: Vec<Uuid> = items.iter().filter_map(|i| i.id).collect();

    for existing_id in &existing_ids {
        if !request_ids.contains(existing_id) {
            let device_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE position_id = $1")
                    .bind(existing_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if device_count > 0 {
                return Err(AppError::Validation(msg("server.cabinet.position_in_use")));
            }
            sqlx::query("DELETE FROM positions WHERE id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await
                .map_err(crate::position::map_parent_fk_error)?;
        }
    }

    for item in items {
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "positions",
            Some("cabinet_id"),
            Some(id),
            &item.name,
            item.id,
            "server.cabinet.position_name_exists",
        )
        .await?;

        crate::position::ensure_no_u_overlap(&mut tx, Some(id), item.start_u, item.end_u, item.id)
            .await?;

        if let Some(item_id) = item.id {
            // 归属校验：仅允许更新当前机柜下的机位，
            // 携带其他机柜的 id 时按未找到处理，避免跨父资源静默搬移
            let updated = sqlx::query(
                "UPDATE positions SET name = $1, start_u = $2, end_u = $3, description = $4, cabinet_id = $5, updated_at = $6 WHERE id = $7 AND cabinet_id = $8",
            )
            .bind(&item.name)
            .bind(item.start_u)
            .bind(item.end_u)
            .bind(&item.description)
            .bind(id)
            .bind(now)
            .bind(item_id)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                // 重叠预检的并发窗口由 trg_check_position_overlap 兜底
                // （自定义 SQLSTATE P0401 → 400）
                if let sqlx::Error::Database(ref db_err) = e
                    && db_err.code().as_deref() == Some("P0401")
                {
                    return AppError::Validation(msg("server.position.u_range_overlap"));
                }
                AppError::from(e)
            })?;
            if updated.rows_affected() == 0 {
                return Err(AppError::NotFound(msg("server.cabinet.not_found")));
            }
        } else {
            let new_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO positions (id, name, cabinet_id, start_u, end_u, description, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(new_id)
            .bind(&item.name)
            .bind(id)
            .bind(item.start_u)
            .bind(item.end_u)
            .bind(&item.description)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                if let sqlx::Error::Database(ref db_err) = e
                    && db_err.code().as_deref() == Some("P0001")
                    && db_err.message().contains("U位范围重叠")
                {
                    return AppError::Validation(msg("server.position.u_range_overlap"));
                }
                AppError::from(e)
            })?;
        }
    }

    // 整批写入后按最终 U 区间复核，避免逐行检查被请求内的顺序影响。
    crate::position::validate_cabinets_positions_capacity(&mut tx, &[id]).await?;

    tx.commit()
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    let details = serde_json::json!({
        "cabinet_id": id.to_string(),
        "position_count": items.len()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "sync_positions",
        "cabinet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.cabinet.positions_synced"))
}
