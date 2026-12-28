//! 房间创建：事务内校验重名与组织/网段引用并绑定网段。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::msg;
use foims_models::{Room, RoomCreate};
use uuid::Uuid;
use validator::Validate;

/// POST /api/resources/rooms：创建房间（事务内校验全局重名与组织/网段引用：重名 409，引用非法 400，
/// subnet_ids 随房间一并绑定）。
pub async fn create_room<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<RoomCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    let id = Uuid::new_v4();
    let now = Utc::now();

    // 预检与写入同事务（与 update_room 同口径），避免预检-写入窗口
    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing_room = sqlx::query_scalar::<_, Uuid>("SELECT id FROM rooms WHERE name = $1")
        .bind(&req.name)
        .fetch_optional(&mut *tx)
        .await?;

    if existing_room.is_some() {
        return Err(AppError::Conflict(msg("server.room.name_exists")));
    }

    // 引用存在性校验：organizations / network_cidrs 非法引用返回校验错误，
    // 而非依赖 FK 约束的 500 兜底
    // 与 organization::delete_organization 使用同一组织行锁：锁存在即
    // 与删除事务串行化；删除已提交时此处读不到行并返回不存在。
    let org_locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM organizations WHERE id = $1 FOR UPDATE")
            .bind(req.org_id)
            .fetch_optional(&mut *tx)
            .await?;
    if org_locked.is_none() {
        return Err(AppError::Validation(msg("server.organization.not_found")));
    }
    let unique_subnets: std::collections::HashSet<_> = req.subnet_ids.iter().collect();
    if unique_subnets.len() != req.subnet_ids.len() {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "subnet_ids"),
        ));
    }
    for subnet_id in &req.subnet_ids {
        let network_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1)")
                .bind(subnet_id)
                .fetch_one(&mut *tx)
                .await?;
        if !network_exists {
            return Err(AppError::Validation(msg("server.network.not_found")));
        }
    }

    // 入库值与返回值统一为大写房型（库内 CHECK/查询口径均为大写）
    let room_type_upper = req.room_type.to_uppercase();

    sqlx::query(
        "INSERT INTO rooms (id, name, room_type, org_id, total_power_watts, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(&room_type_upper)
    .bind(req.org_id)
    .bind(req.total_power_watts)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_rooms_name 冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.room.name_exists"));
        }
        AppError::from(e)
    })?;

    for subnet_id in &req.subnet_ids {
        sqlx::query(
            "INSERT INTO room_networks (id, room_id, subnet_id, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(subnet_id)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }

    crate::room::validate_room_final_state(&mut tx, id).await?;

    tx.commit().await?;

    let room = Room {
        id,
        name: req.name.clone(),
        room_type: room_type_upper,
        org_id: req.org_id,
        total_power_watts: req.total_power_watts,
        description: req.description.clone(),
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": room.name,
        "room_type": room.room_type,
        "org_id": room.org_id.to_string(),
        "total_power_watts": room.total_power_watts,
        "description": room.description,
        "network_count": req.subnet_ids.len()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "room",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(room, "server.room.created"))
}
