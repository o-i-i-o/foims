use super::*;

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
