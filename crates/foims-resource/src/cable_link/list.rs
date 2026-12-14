use super::*;

/// 分页获取物理链路列表，支持端点（A/B 双向）、链路类型过滤与白名单排序。
pub async fn get_cable_links<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let endpoint_type = query.get("endpoint_type").map(String::as_str);
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let endpoint_id = match query.get("endpoint_id") {
        Some(v) if !v.is_empty() => Some(Uuid::parse_str(v).map_err(|_| {
            AppError::Validation(msg("server.common.invalid_param").with("param", "endpoint_id"))
        })?),
        _ => None,
    };
    let link_type = query.get("link_type").map(String::as_str);
    let sort_by = query.get("sort_by").map(String::as_str).unwrap_or_default();
    let sort_order = query
        .get("sort_order")
        .map(String::as_str)
        .unwrap_or_default();

    // 端点过滤需要类型与 id 同时提供才生效（与既有行为一致）
    let endpoint_filter = match (endpoint_type, endpoint_id) {
        (Some(endpoint_type), Some(endpoint_id)) => Some((endpoint_type, endpoint_id)),
        _ => None,
    };

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by, sort_order) {
        ("link_type", "desc") => " ORDER BY cl.link_type DESC, cl.updated_at DESC, cl.id DESC",
        ("link_type", _) => " ORDER BY cl.link_type ASC, cl.updated_at DESC, cl.id ASC",
        ("cable_label", "desc") => {
            " ORDER BY cl.cable_label DESC NULLS LAST, cl.updated_at DESC, cl.id DESC"
        }
        ("cable_label", _) => {
            " ORDER BY cl.cable_label ASC NULLS LAST, cl.updated_at DESC, cl.id ASC"
        }
        ("length_m", "desc") => {
            " ORDER BY cl.length_m DESC NULLS LAST, cl.updated_at DESC, cl.id DESC"
        }
        ("length_m", _) => " ORDER BY cl.length_m ASC NULLS LAST, cl.updated_at DESC, cl.id ASC",
        ("tested", "desc") => " ORDER BY cl.tested DESC, cl.updated_at DESC, cl.id DESC",
        ("tested", _) => " ORDER BY cl.tested ASC, cl.updated_at DESC, cl.id ASC",
        ("updated_at", "asc") => " ORDER BY cl.updated_at ASC, cl.id ASC",
        _ => " ORDER BY cl.updated_at DESC, cl.id DESC",
    };

    let mut count_builder = QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM cable_links cl");
    push_link_filters(&mut count_builder, endpoint_filter, link_type);
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut data_builder = QueryBuilder::<Postgres>::new(format!(
        "SELECT {CABLE_LINK_COLUMNS} FROM cable_links_with_details cl"
    ));
    push_link_filters(&mut data_builder, endpoint_filter, link_type);
    data_builder
        .push(order_clause)
        .push(" LIMIT ")
        .push_bind(pagination.page_size as i32)
        .push(" OFFSET ")
        // offset 直接绑定 i64：`as i32` 会在超大页码时截断为负值
        .push_bind(pagination.offset);
    let links = data_builder
        .build_query_as::<CableLinkWithDetails>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(links, total, &pagination),
        "server.cable_link.fetched",
    ))
}
