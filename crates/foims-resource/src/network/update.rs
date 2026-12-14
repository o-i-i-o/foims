use super::*;

/// PUT /api/resources/networks/{id}：更新网段（与创建共用最终状态校验；
/// CIDR/网关/DNS 等字段采用双层 Option——缺省不修改、null 清空、值设置新值。
/// 不存在或区域不存在 404、重名与精确 CIDR 冲突 409、越出区域 CIDR、
/// 重叠或存量 IP 越界 400）。
pub async fn update_network<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<NetworkUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 存在性/区域/重名/重复 CIDR/重叠/越界校验与写入包进同一事务：
    // 各项校验与 UPDATE 原子生效，缩小并发创建重叠网段的窗口
    let mut tx = state.pool()?.get_conn().begin().await?;
    acquire_network_cidr_write_lock(&mut tx).await?;

    let existing_network =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_cidrs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_network.is_none() {
        return Err(AppError::NotFound(msg("server.network.not_found")));
    }

    let now = Utc::now();

    let row = sqlx::query(
        r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
           (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
           (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
           n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
           FROM network_cidrs n
           JOIN network_regions nt ON n.network_region_id = nt.id
           WHERE n.id = $1"
    ).bind(id)
    .fetch_one(&mut *tx).await?;
    let current_network = parse_network_from_row(&row)?;

    let full_network_name = match &req.name {
        Some(new_name) => new_name.clone(),
        None => current_network.name.clone(),
    };

    // 最终生效的区域：请求指定时为目标区域，否则沿用现值
    let network_region_id: Uuid = req
        .network_region_id
        .unwrap_or(current_network.network_region_id);

    // 即使只改区域名称以外的字段，也先确认目标区域存在；最终归属由更新后的
    // 共享状态校验复核。
    require_network_region(&mut tx, network_region_id).await?;

    let existing_network = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM network_cidrs WHERE name = $1 AND network_region_id = $2 AND id != $3",
    )
    .bind(&full_network_name)
    .bind(network_region_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;

    if existing_network.is_some() {
        return Err(AppError::Conflict(msg("server.network.name_exists")));
    }

    // 双层 Option 解引用：Some(Some(v)) 提交新值；Some(None) 表示清空；
    // 外层 None 表示不修改（ipv4/ipv6 同口径）
    let req_ipv4_cidr: Option<&str> = req.ipv4_cidr.as_ref().and_then(|o| o.as_deref());
    let req_ipv6_cidr: Option<&str> = req.ipv6_cidr.as_ref().and_then(|o| o.as_deref());

    // 精确 CIDR 冲突保留更新路径原有的 409 文案；格式、区域归属、网关、
    // 重叠与存量 IP 统一在 UPDATE 后按最终行校验。
    if let Some(ipv4) = req_ipv4_cidr {
        let existing_ipv4: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs WHERE ipv4_cidr = CAST($1 AS CIDR) AND id != $2",
        )
        .bind(ipv4)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            log_error!("log.network.check_ipv4_duplicate_failed", error = e);
            AppError::Database(msg("server.network.check_ipv4_duplicate_failed"))
        })?;

        if existing_ipv4.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv4_cidr_in_use")));
        }
    }

    if let Some(ipv6) = req_ipv6_cidr {
        let existing_ipv6: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs WHERE ipv6_cidr = CAST($1 AS CIDR) AND id != $2",
        )
        .bind(ipv6)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            log_error!("log.network.check_ipv6_duplicate_failed", error = e);
            AppError::Database(msg("server.network.check_ipv6_duplicate_failed"))
        })?;

        if existing_ipv6.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv6_cidr_in_use")));
        }
    }

    // 三态写入：ipv4_cidr/ipv4_gateway 为双层 Option——外层 Some 进 SET
    //（Some(None) 置 NULL，Some(Some(v)) 设新值），None 保留旧值
    sqlx::query(
        "UPDATE network_cidrs SET
         name = $1,
         network_region_id = COALESCE($2, network_region_id),
         ipv4_cidr = CASE WHEN $3::boolean THEN CAST($4 AS CIDR) ELSE ipv4_cidr END,
         ipv6_cidr = CASE WHEN $5::boolean THEN CAST($6 AS CIDR) ELSE ipv6_cidr END,
         ipv4_gateway = CASE WHEN $7::boolean THEN CAST($8 AS INET) ELSE ipv4_gateway END,
         ipv6_gateway = CASE WHEN $9::boolean THEN CAST($10 AS INET) ELSE ipv6_gateway END,
         ipv4_dns = CASE WHEN $11::boolean THEN $12::INET[] ELSE ipv4_dns END,
         ipv6_dns = CASE WHEN $13::boolean THEN $14::INET[] ELSE ipv6_dns END,
         description = CASE WHEN $15::boolean THEN $16::text ELSE description END,
         updated_at = $17
         WHERE id = $18",
    )
    .bind(&full_network_name)
    .bind(req.network_region_id)
    .bind(req.ipv4_cidr.is_some())
    .bind(req.ipv4_cidr.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv6_cidr.is_some())
    .bind(req.ipv6_cidr.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv4_gateway.is_some())
    .bind(req.ipv4_gateway.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv6_gateway.is_some())
    .bind(req.ipv6_gateway.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv4_dns.is_some())
    .bind(req.ipv4_dns.as_ref().and_then(|dns| dns.as_ref()))
    .bind(req.ipv6_dns.is_some())
    .bind(req.ipv6_dns.as_ref().and_then(|dns| dns.as_ref()))
    .bind(req.description.is_some())
    .bind(
        req.description
            .as_ref()
            .and_then(|description| description.as_deref()),
    )
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| map_network_unique_violation(e, &full_network_name))?;

    validate_network_cidr_state(&mut tx, id).await?;

    let row = sqlx::query(
        r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
           (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
           (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
           n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
           FROM network_cidrs n
           JOIN network_regions nt ON n.network_region_id = nt.id
           WHERE n.id = $1"
    ).bind(id)
    .fetch_one(&mut *tx).await?;

    let network = parse_network_from_row(&row)?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": network.name,
        "network_region": network.network_region,
        "ipv4_cidr": network.ipv4_cidr,
        "ipv6_cidr": network.ipv6_cidr
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "network",
        Some(&id),
        &details,
    )
    .await;
    log_info!("log.network.updated", name = network.name, id = id);

    Ok(foims_common::ok_json(network, "server.network.updated"))
}
