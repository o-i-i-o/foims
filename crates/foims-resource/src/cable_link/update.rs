use super::*;

/// 更新物理链路。
///
/// 端点四字段（A/B 类型与 id）必须同时提供才会更新；可空字段
/// （标签/长度）以 `Some(None)` 表示清除、字段缺失表示不修改。
pub async fn update_cable_link<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<CableLinkUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    if let Some(link_type) = req.link_type.as_deref() {
        validate_link_type(link_type)?;
    }

    // 线缆长度非负校验（双层 Option：Some(Some(v)) 为设置新值）
    if let Some(Some(length)) = req.length_m
        && length < 0.0
    {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "length_m"),
        ));
    }

    // 端点更新：四字段必须同时提供，参照 create 校验并按规范序排序
    let new_endpoints = match (
        req.a_endpoint_type.as_deref(),
        req.a_endpoint_id,
        req.b_endpoint_type.as_deref(),
        req.b_endpoint_id,
    ) {
        (Some(a_type), Some(a_id), Some(b_type), Some(b_id)) => {
            validate_endpoint_type(a_type)?;
            validate_endpoint_type(b_type)?;
            if a_type == b_type && a_id == b_id {
                return Err(AppError::Validation(msg(
                    "server.cable_link.self_connection_forbidden",
                )));
            }
            Some(sort_endpoints(a_type, a_id, b_type, b_id))
        }
        (None, None, None, None) => None,
        _ => {
            return Err(AppError::Validation(msg(
                "server.cable_link.endpoints_partial_update",
            )));
        }
    };

    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing: Option<(String, Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id \
         FROM cable_links WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((old_a_type, old_a_id, old_b_type, old_b_id)) = existing else {
        return Err(AppError::NotFound(msg("server.cable_link.not_found")));
    };

    // 端点变更时，新旧四个端点合并后按全局顺序加锁。只锁新端点会与
    // “删除旧端点→清理旧链路”形成反向等待；锁端点而非链路行可避免
    // 与删除方“先端点、后链路”的顺序形成循环。
    if let Some((a_type, a_id, b_type, b_id)) = &new_endpoints {
        let mut endpoints = vec![
            (old_a_type.as_str(), old_a_id),
            (old_b_type.as_str(), old_b_id),
            (a_type.as_str(), *a_id),
            (b_type.as_str(), *b_id),
        ];
        lock_endpoints_in_order(&mut tx, &mut endpoints).await?;

        let duplicate: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM cable_links \
             WHERE a_endpoint_type = $1 AND a_endpoint_id = $2 \
               AND b_endpoint_type = $3 AND b_endpoint_id = $4 AND id != $5)",
        )
        .bind(a_type)
        .bind(a_id)
        .bind(b_type)
        .bind(b_id)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            return Err(duplicate_link_error());
        }

        // 全部端点锁定后再读设备归属，顺序与 create 的“端点→设备”一致。
        if a_type == "device_interface" && b_type == "device_interface" {
            ensure_interfaces_on_different_devices(&mut tx, *a_id, *b_id).await?;
        }
    }

    let has_field_update = req.link_type.is_some()
        || req.cable_label.is_some()
        || req.length_m.is_some()
        || req.tested.is_some()
        || new_endpoints.is_some();
    if !has_field_update {
        return Err(AppError::Validation(msg(
            "server.cable_link.no_fields_to_update",
        )));
    }

    let mut builder = QueryBuilder::<Postgres>::new("UPDATE cable_links SET ");
    {
        // separated 会在非首个 push 前自动插入分隔符，因此列名片段用 push、
        // 绑定值紧随其后用 push_bind_unseparated，避免生成 "col = , $1"
        let mut sep = builder.separated(", ");
        if let Some(link_type) = &req.link_type {
            sep.push("link_type = ").push_bind_unseparated(link_type);
        }
        // Option<Option<T>>：Some(Some(v)) 设新值；Some(None) 置空
        //（bind 对 Option 直接编码为 NULL，无需 CASE WHEN 区分）
        if let Some(label) = &req.cable_label {
            sep.push("cable_label = ").push_bind_unseparated(label);
        }
        if let Some(length) = req.length_m {
            sep.push("length_m = ").push_bind_unseparated(length);
        }
        if let Some(tested) = req.tested {
            sep.push("tested = ").push_bind_unseparated(tested);
        }
        if let Some((a_type, a_id, b_type, b_id)) = &new_endpoints {
            sep.push("a_endpoint_type = ").push_bind_unseparated(a_type);
            sep.push("a_endpoint_id = ").push_bind_unseparated(*a_id);
            sep.push("b_endpoint_type = ").push_bind_unseparated(b_type);
            sep.push("b_endpoint_id = ").push_bind_unseparated(*b_id);
        }
        sep.push("updated_at = ").push_bind_unseparated(Utc::now());
    }
    builder.push(" WHERE id = ").push_bind(id);
    builder
        .build()
        .persistent(false)
        .execute(&mut *tx)
        .await
        .map_err(map_cable_link_unique_violation)?;

    let link = fetch_link_by_id(&mut *tx, id)
        .await?
        .ok_or_else(|| AppError::Internal(msg("server.cable_link.fetch_after_update_failed")))?;

    tx.commit().await?;

    let details = serde_json::json!({ "cable_link_id": id.to_string() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "cable_link",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(link, "server.cable_link.updated"))
}
