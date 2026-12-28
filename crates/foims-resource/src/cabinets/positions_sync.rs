use super::*;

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
