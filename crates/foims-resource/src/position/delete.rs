use super::*;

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
