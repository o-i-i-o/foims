use super::*;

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
