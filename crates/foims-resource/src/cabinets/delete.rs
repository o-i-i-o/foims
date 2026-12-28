use super::*;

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
