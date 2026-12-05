//! 房间删除：计数检查与删除同事务，存在子资源或直接挂载设备时拒绝。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::DbProvider;
use foims_common::msg;
use uuid::Uuid;

/// DELETE /api/resources/rooms/{id}：删除房间（存在机柜、工位、信息点或直接挂载设备时 400，
/// 计数检查与删除同事务；不存在 404）。
pub async fn delete_room<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    // 计数检查与 DELETE 放同一事务，避免检查后被并发写入绕过触发级联
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 开始即锁房间父行：设备/工位/机柜挂靠均先锁同一房间，后续 COUNT
    // 与 DELETE 不会被并发新引用穿过。
    let existing_room =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_room.is_none() {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    }

    let cabinet_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM cabinets WHERE room_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if cabinet_count > 0 {
        return Err(AppError::Validation(msg("server.room.has_cabinets")));
    }

    let workstation_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM workstations WHERE room_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if workstation_count > 0 {
        return Err(AppError::Validation(msg("server.room.has_workstations")));
    }

    let net_outlet_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM net_outlets WHERE room_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if net_outlet_count > 0 {
        return Err(AppError::Validation(msg("server.room.has_net_outlets")));
    }

    // 设备可直接挂在房间下（不经工位/机位），同样拦截：
    // devices.room_id 为 ON DELETE RESTRICT，漏检会以 FK 500 收场
    let device_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM devices WHERE room_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if device_count > 0 {
        return Err(AppError::Validation(msg("server.room.has_devices")));
    }

    sqlx::query("DELETE FROM rooms WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    tx.commit()
        .await
        .map_err(crate::position::map_parent_fk_error)?;

    let details = serde_json::json!({
        "room_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "room",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.room.deleted"))
}
