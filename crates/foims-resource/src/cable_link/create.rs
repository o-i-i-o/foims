use super::*;

/// 创建物理链路（端点校验后按规范序写入）。
pub async fn create_cable_link<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<CableLinkCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    validate_endpoint_type(&req.a_endpoint_type)?;
    validate_endpoint_type(&req.b_endpoint_type)?;

    if req.a_endpoint_type == req.b_endpoint_type && req.a_endpoint_id == req.b_endpoint_id {
        return Err(AppError::Validation(msg(
            "server.cable_link.self_connection_forbidden",
        )));
    }

    // 线缆长度非负校验（DB 列无 CHECK，handler 兜底）
    if let Some(length) = req.length_m
        && length < 0.0
    {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "length_m"),
        ));
    }

    let link_type = req.link_type.as_deref().unwrap_or("ethernet");
    validate_link_type(link_type)?;

    let (a_type, a_id, b_type, b_id) = sort_endpoints(
        &req.a_endpoint_type,
        req.a_endpoint_id,
        &req.b_endpoint_type,
        req.b_endpoint_id,
    );

    let id = Uuid::new_v4();
    let now = Utc::now();
    let tested = req.tested.unwrap_or(false);

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 锁序 1：按规范化 (类型, id) 锁定两端点，与删除路径互斥。
    lock_link_endpoints(&mut tx, &a_type, a_id, &b_type, b_id).await?;

    // 锁序 2：端点已锁定后复核两台设备的端口不得自连。
    if a_type == "device_interface" && b_type == "device_interface" {
        ensure_interfaces_on_different_devices(&mut tx, a_id, b_id).await?;
    }

    // 重复端点对预检（uq_cable_links_endpoint_pair），并发兜底见 INSERT 的
    // 唯一冲突映射：正常业务冲突返回 409 而非 500
    let duplicate: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM cable_links \
         WHERE a_endpoint_type = $1 AND a_endpoint_id = $2 \
           AND b_endpoint_type = $3 AND b_endpoint_id = $4)",
    )
    .bind(&a_type)
    .bind(a_id)
    .bind(&b_type)
    .bind(b_id)
    .fetch_one(&mut *tx)
    .await?;
    if duplicate {
        return Err(duplicate_link_error());
    }

    sqlx::query(
        "INSERT INTO cable_links (id, a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id, link_type, cable_label, length_m, tested, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(&a_type)
    .bind(a_id)
    .bind(&b_type)
    .bind(b_id)
    .bind(link_type)
    .bind(&req.cable_label)
    .bind(req.length_m)
    .bind(tested)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(map_cable_link_unique_violation)?;

    let link = fetch_link_by_id(&mut *tx, id)
        .await?
        .ok_or_else(|| AppError::Internal(msg("server.cable_link.fetch_after_create_failed")))?;

    tx.commit().await?;

    let details = serde_json::json!({
        "a_endpoint_type": a_type,
        "a_endpoint_id": a_id,
        "b_endpoint_type": b_type,
        "b_endpoint_id": b_id,
        "link_type": link_type
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "cable_link",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(link, "server.cable_link.created"))
}
