use super::*;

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
