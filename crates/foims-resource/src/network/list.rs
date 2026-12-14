use super::*;

/// GET /api/resources/networks：分页获取网段（`search` 同时命中名称/描述/双栈
/// CIDR，`region_id` 非法值显式 400 而非静默忽略，排序白名单未命中回落
/// created_at DESC）。
pub async fn get_networks<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    // 过滤参数非法 UUID 显式 400（与 options.rs/patch_panel.rs 口径一致），
    // 不再静默忽略退化为全量列表；空串视为未提供
    let region_id = match query.get("region_id") {
        Some(v) if !v.is_empty() => Some(Uuid::parse_str(v).map_err(|_| {
            AppError::Validation(msg("server.common.invalid_param").with("param", "region_id"))
        })?),
        _ => None,
    };

    let name_filter = query.get("name").cloned().unwrap_or_default();
    let network_region_filter = query.get("network_region").cloned().unwrap_or_default();
    let ipv4_filter = query.get("ipv4_cidr").cloned().unwrap_or_default();
    let ipv6_filter = query.get("ipv6_cidr").cloned().unwrap_or_default();

    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY n.name DESC, n.id DESC",
        ("name", _) => "ORDER BY n.name ASC, n.id ASC",
        ("network_region", "desc") => "ORDER BY nt.name DESC, n.name ASC, n.id ASC",
        ("network_region", _) => "ORDER BY nt.name ASC, n.name ASC, n.id ASC",
        ("ipv4_cidr", "desc") => "ORDER BY n.ipv4_cidr DESC, n.id DESC",
        ("ipv4_cidr", _) => "ORDER BY n.ipv4_cidr ASC, n.id ASC",
        ("ipv6_cidr", "desc") => "ORDER BY n.ipv6_cidr DESC, n.id DESC",
        ("ipv6_cidr", _) => "ORDER BY n.ipv6_cidr ASC, n.id ASC",
        ("created_at", "asc") => "ORDER BY n.created_at ASC, n.id ASC",
        _ => "ORDER BY n.created_at DESC, n.id DESC",
    };

    let has_filters = !search.is_empty()
        || region_id.is_some()
        || !name_filter.is_empty()
        || !network_region_filter.is_empty()
        || !ipv4_filter.is_empty()
        || !ipv6_filter.is_empty();

    /// 列表与计数查询共用同一套过滤条件：全部值经 push_bind 参数化，
    /// 不拼接用户输入原文
    fn push_network_filters(
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
        search: &str,
        region_id: Option<Uuid>,
        name_filter: &str,
        network_region_filter: &str,
        ipv4_filter: &str,
        ipv6_filter: &str,
    ) {
        if !search.is_empty() {
            let pattern = foims_common::net::escape_like(search);
            qb.push(" AND (n.name ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.description ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.ipv4_cidr::TEXT ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.ipv6_cidr::TEXT ILIKE ")
                .push_bind(pattern)
                .push(")");
        }
        if let Some(rid) = region_id {
            qb.push(" AND n.network_region_id = ").push_bind(rid);
        }
        if !name_filter.is_empty() {
            qb.push(" AND n.name ILIKE ")
                .push_bind(foims_common::net::escape_like(name_filter));
        }
        if !network_region_filter.is_empty() {
            qb.push(" AND nt.name ILIKE ")
                .push_bind(foims_common::net::escape_like(network_region_filter));
        }
        if !ipv4_filter.is_empty() {
            qb.push(" AND n.ipv4_cidr::TEXT ILIKE ")
                .push_bind(foims_common::net::escape_like(ipv4_filter));
        }
        if !ipv6_filter.is_empty() {
            qb.push(" AND n.ipv6_cidr::TEXT ILIKE ")
                .push_bind(foims_common::net::escape_like(ipv6_filter));
        }
    }

    let total: i64 = if has_filters {
        let mut count_qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT COUNT(*) FROM network_cidrs n JOIN network_regions nt ON n.network_region_id = nt.id WHERE 1=1",
        );
        push_network_filters(
            &mut count_qb,
            &search,
            region_id,
            &name_filter,
            &network_region_filter,
            &ipv4_filter,
            &ipv6_filter,
        );
        count_qb
            .build_query_scalar::<i64>()
            .persistent(false)
            .fetch_one(&state.pool()?.get_conn())
            .await?
    } else {
        sqlx::query_scalar("SELECT COUNT(*) FROM network_cidrs")
            .fetch_one(&state.pool()?.get_conn())
            .await?
    };

    let networks: Vec<Network> = if has_filters {
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
               (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
               (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
               n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
               FROM network_cidrs n
               JOIN network_regions nt ON n.network_region_id = nt.id
               WHERE 1=1",
        );
        push_network_filters(
            &mut qb,
            &search,
            region_id,
            &name_filter,
            &network_region_filter,
            &ipv4_filter,
            &ipv6_filter,
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        qb.build()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?
            .into_iter()
            .map(|row| parse_network_from_row(&row))
            .collect::<Result<_, _>>()?
    } else {
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
               (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
               (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
               n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
               FROM network_cidrs n
               JOIN network_regions nt ON n.network_region_id = nt.id",
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        qb.build()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?
            .into_iter()
            .map(|row| parse_network_from_row(&row))
            .collect::<Result<_, _>>()?
    };

    Ok(foims_common::ok_json(
        paged_response(networks, total, &pagination),
        "server.network.fetched",
    ))
}
