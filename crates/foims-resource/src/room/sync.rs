//! 房间子资源差量同步：工位/机柜按房型性质同步，信息点独立同步。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::msg;
use foims_models::{RoomChildrenSync, RoomNetOutletsSync};
use uuid::Uuid;
use validator::Validate;

/// PUT /api/resources/rooms/{id}/children：差量同步房间子资源（按房型性质取工位或机柜集合，
/// 缺对应集合时 400；请求缺失项删除、被引用时 400，逐项重名与责任人预检后新增或更新，整批同事务）。
pub async fn sync_room_children<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<RoomChildrenSync>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 房间存在性与空间属性读取放进同步事务内，避免事务外的
    // 快照读与后续写入之间出现 TOCTOU
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 全量同步先锁房间父行；设备挂靠工位/机位也先锁房间，因此删除项
    // 的占用 COUNT、布局清理和 DELETE 与设备写入互斥。
    let (room_type, room_org_id): (String, Uuid) =
        sqlx::query_as("SELECT room_type, org_id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.room.not_found")))?;

    let now = Utc::now();

    // 按房型性质同步子项：办公类（办公室/大厅/前台）同步工位；
    // 机房类（机房/弱电井）同步机柜；"其他"无固定性质，两类均同步。
    // 判定统一走 helpers，与独立 CRUD 的房型允许性校验同源
    let sync_workstations = crate::helpers::room_allows_workstation(&room_type);
    let sync_cabinets = crate::helpers::room_allows_cabinet(&room_type);

    if sync_workstations {
        let items = req
            .workstations
            .as_ref()
            .ok_or_else(|| AppError::Validation(msg("server.room.office_requires_workstations")))?;
        sync_workstation_children(&mut tx, id, room_org_id, items, now).await?;
    }

    if sync_cabinets {
        let items = req
            .cabinets
            .as_ref()
            .ok_or_else(|| AppError::Validation(msg("server.room.datacenter_requires_cabinets")))?;
        sync_cabinet_children(&mut tx, id, items, now).await?;
    }

    tx.commit()
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    let details = serde_json::json!({
        "room_id": id.to_string(),
        "room_type": room_type,
        "workstation_count": req.workstations.as_ref().map(|v| v.len()).unwrap_or(0),
        "cabinet_count": req.cabinets.as_ref().map(|v| v.len()).unwrap_or(0)
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "sync_children",
        "room",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.room.children_synced"))
}

/// PUT /api/resources/rooms/{id}/net-outlets：差量同步房间信息点（请求缺失项删除，被线路引用时 400；
/// 逐项名称唯一预检后新增或更新，整批同事务）。
pub async fn sync_room_net_outlets<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<RoomNetOutletsSync>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 房间存在性检查放进同步事务内，避免事务外的快照读与后续写入
    // 之间出现 TOCTOU（与 sync_room_children 同口径）
    let mut tx = state.pool()?.get_conn().begin().await?;

    let room_exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if room_exists.is_none() {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    }

    let items = &req.net_outlets;
    let now = Utc::now();

    // 父房间锁之后按 UUID 顺序锁定全部信息点，与链路端点锁及其他批量删除共序。
    let existing_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM net_outlets WHERE room_id = $1 ORDER BY id FOR UPDATE")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;

    let request_ids: Vec<Uuid> = items.iter().filter_map(|i| i.id).collect();

    // 删除请求中不存在的信息点（cable_links 的删除保护触发器会阻止被引用的删除）
    for existing_id in &existing_ids {
        if !request_ids.contains(existing_id) {
            sqlx::query("DELETE FROM net_outlets WHERE id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    if let sqlx::Error::Database(db_err) = &e {
                        let msg_text = db_err.message();
                        if msg_text.contains("ERR_CABLE_LINK_REFERENCE") {
                            return AppError::Validation(msg("server.net_outlet.in_use"));
                        }
                    }
                    AppError::from(e)
                })?;
        }
    }

    for item in items {
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "net_outlets",
            None,
            None,
            &item.name,
            item.id,
            "server.net_outlet.name_exists",
        )
        .await?;
        if let Some(item_id) = item.id {
            // 归属校验：仅允许更新当前房间下的信息点，
            // 携带其他房间的 id 时按未找到处理，避免跨父资源静默搬移
            let updated = sqlx::query(
                "UPDATE net_outlets SET name = $1, room_id = $2, updated_at = $3 WHERE id = $4 AND room_id = $5",
            )
            .bind(&item.name)
            .bind(id)
            .bind(now)
            .bind(item_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(AppError::NotFound(msg("server.net_outlet.not_found")));
            }
        } else {
            let new_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO net_outlets (id, name, room_id, created_at, updated_at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(new_id)
            .bind(&item.name)
            .bind(id)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }

    tx.commit().await?;

    let details = serde_json::json!({
        "room_id": id.to_string(),
        "net_outlet_count": items.len()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "sync_net_outlets",
        "room",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.room.net_outlets_synced"))
}

/// 同步房间工位：删除请求中缺失的（被设备引用的拒绝），再新增/更新。
/// 管理人必须属于房间所属组织（与独立工位 CRUD 与触发器同口径）。
async fn sync_workstation_children(
    tx: &mut sqlx::PgConnection,
    room_id: Uuid,
    room_org_id: Uuid,
    items: &[foims_models::WorkstationSyncItem],
    now: chrono::DateTime<Utc>,
) -> Result<(), AppError> {
    let existing_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM workstations WHERE room_id = $1")
            .bind(room_id)
            .fetch_all(&mut *tx)
            .await?;

    let request_ids: Vec<Uuid> = items.iter().filter_map(|i| i.id).collect();

    for existing_id in &existing_ids {
        if !request_ids.contains(existing_id) {
            let device_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE workstation_id = $1")
                    .bind(existing_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if device_count > 0 {
                return Err(AppError::Validation(msg(
                    "server.workstation.in_use_by_device",
                )));
            }
            sqlx::query("DELETE FROM workstation_layouts WHERE workstation_id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM workstations WHERE id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await
                .map_err(crate::position::map_parent_fk_error)?;
        }
    }

    for item in items {
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "workstations",
            Some("room_id"),
            Some(room_id),
            &item.name,
            item.id,
            "server.workstation.name_exists",
        )
        .await?;
        // 管理人（可空：未指定的不校验）必须属于房间组织：非法引用/跨组织
        // 引用以 400 返回，而不是等触发器抛出自定义异常映射成 500
        crate::helpers::ensure_employee_in_org(
            &mut *tx,
            item.manager_employee_id,
            room_org_id,
            "server.workstation.manager_employee_not_found",
            "server.workstation.manager_org_mismatch",
        )
        .await?;
        if let Some(item_id) = item.id {
            // 归属校验：仅允许更新当前房间下的工位，
            // 携带其他房间的 id 时按未找到处理，避免跨父资源静默搬移
            let updated = sqlx::query(
                "UPDATE workstations SET name = $1,
                    manager_employee_id = $2,
                    room_id = $3, updated_at = $4
                 WHERE id = $5 AND room_id = $6",
            )
            .bind(&item.name)
            .bind(item.manager_employee_id)
            .bind(room_id)
            .bind(now)
            .bind(item_id)
            .bind(room_id)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(AppError::NotFound(msg("server.workstation.not_found")));
            }
        } else {
            let new_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO workstations (id, name, room_id, manager_employee_id, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(new_id)
            .bind(&item.name)
            .bind(room_id)
            .bind(item.manager_employee_id)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(())
}

/// 同步房间机柜：删除请求中缺失的（含机位的拒绝），再新增/更新。
async fn sync_cabinet_children(
    tx: &mut sqlx::PgConnection,
    room_id: Uuid,
    items: &[foims_models::CabinetSyncItem],
    now: chrono::DateTime<Utc>,
) -> Result<(), AppError> {
    let existing_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM cabinets WHERE room_id = $1")
        .bind(room_id)
        .fetch_all(&mut *tx)
        .await?;

    // 机柜删除会级联删除配线架；统一锁住本房间全部配线架端点，
    // 与链路创建/改挂的端点行锁互斥（调用方已持有房间父锁）。
    sqlx::query_scalar::<_, Uuid>(
        "SELECT pp.id FROM patch_panels pp JOIN cabinets c ON c.id = pp.cabinet_id \
         WHERE c.room_id = $1 ORDER BY pp.id FOR UPDATE OF pp",
    )
    .bind(room_id)
    .fetch_all(&mut *tx)
    .await?;

    let request_ids: Vec<Uuid> = items.iter().filter_map(|i| i.id).collect();

    for existing_id in &existing_ids {
        if !request_ids.contains(existing_id) {
            let position_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
                    .bind(existing_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if position_count > 0 {
                return Err(AppError::Validation(msg(
                    "server.cabinet.in_use_by_positions",
                )));
            }
            // 机柜下配线架被线路引用时禁止删除：否则 DELETE 级联删除配线架
            // 会触发 cable_links 防删触发器（自定义异常 → 500），
            // 与独立删除路径（delete_cabinet）的预检口径一致
            let linked_pp_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM patch_panels pp \
                 WHERE pp.cabinet_id = $1 \
                 AND EXISTS ( \
                     SELECT 1 FROM cable_links cl \
                     WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                        OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
                 )",
            )
            .bind(existing_id)
            .fetch_one(&mut *tx)
            .await?;
            if linked_pp_count > 0 {
                return Err(AppError::Validation(msg(
                    "server.cabinet.patch_panel_linked",
                )));
            }
            sqlx::query("DELETE FROM cabinet_layouts WHERE cabinet_id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM cabinets WHERE id = $1")
                .bind(existing_id)
                .execute(&mut *tx)
                .await
                .map_err(crate::position::map_parent_fk_error)?;
        }
    }

    for item in items {
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "cabinets",
            Some("room_id"),
            Some(room_id),
            &item.name,
            item.id,
            "server.cabinet.name_exists",
        )
        .await?;
        if let Some(item_id) = item.id {
            // 归属校验：仅允许更新当前房间下的机柜，
            // 携带其他房间的 id 时按未找到处理，避免跨父资源静默搬移
            let updated = sqlx::query(
                "UPDATE cabinets SET name = $1, capacity = $2, room_id = $3, updated_at = $4 WHERE id = $5 AND room_id = $6",
            )
            .bind(&item.name)
            .bind(item.capacity)
            .bind(room_id)
            .bind(now)
            .bind(item_id)
            .bind(room_id)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(AppError::NotFound(msg("server.cabinet.not_found")));
            }
            let max_end_u: Option<i32> =
                sqlx::query_scalar("SELECT MAX(end_u) FROM positions WHERE cabinet_id = $1")
                    .bind(item_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if let Some(max_end_u) = max_end_u.filter(|end_u| *end_u > item.capacity) {
                return Err(AppError::Validation(
                    msg("server.cabinet.capacity_below_positions")
                        .with("capacity", item.capacity)
                        .with("max_end_u", max_end_u),
                ));
            }
        } else {
            let new_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO cabinets (id, name, room_id, capacity, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(new_id)
            .bind(&item.name)
            .bind(room_id)
            .bind(item.capacity)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(())
}
