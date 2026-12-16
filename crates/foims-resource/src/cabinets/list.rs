use super::*;

/// GET /api/resources/cabinets：分页获取机柜列表（关键字与房间过滤、白名单排序，批量补齐房间名/机位数/已分配功率）。
pub async fn get_cabinets<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    let search_pattern = foims_common::net::escape_like(&search);
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let parsed_room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;

    // ORDER BY 白名单，未匹配时回落默认序，避免注入；各查询分支 push 的排序段
    // 只取此处的常量
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY c.name DESC, c.id DESC",
        ("room_name", "desc") => "ORDER BY rm.name DESC NULLS LAST, c.name ASC, c.id ASC",
        ("room_name", _) => "ORDER BY rm.name ASC NULLS LAST, c.name ASC, c.id ASC",
        ("capacity", "desc") => "ORDER BY c.capacity DESC, c.name ASC, c.id ASC",
        ("capacity", _) => "ORDER BY c.capacity ASC, c.name ASC, c.id ASC",
        ("created_at", "desc") => "ORDER BY c.created_at DESC, c.id DESC",
        ("created_at", _) => "ORDER BY c.created_at ASC, c.id ASC",
        _ => "ORDER BY c.name ASC, c.id ASC",
    };

    let (total, cabinets) = if search.is_empty() && parsed_room_id.is_none() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets c")
            .fetch_one(&state.pool()?.get_conn())
            .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id",
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else if parsed_room_id.is_some() && search.is_empty() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets c WHERE c.room_id = $1")
            .bind(parsed_room_id)
            .fetch_one(&state.pool()?.get_conn())
            .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.room_id = ",
        );
        qb.push_bind(parsed_room_id);
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else if parsed_room_id.is_some() {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cabinets c WHERE c.room_id = $1 AND (c.name ILIKE $2 OR c.description ILIKE $2)"
        )
        .bind(parsed_room_id)
        .bind(&search_pattern)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.room_id = ",
        );
        qb.push_bind(parsed_room_id)
            .push(" AND (c.name ILIKE ")
            .push_bind(&search_pattern)
            .push(" OR c.description ILIKE ")
            .push_bind(&search_pattern)
            .push(")");
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    } else {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cabinets c WHERE c.name ILIKE $1 OR c.description ILIKE $1",
        )
        .bind(&search_pattern)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at::TIMESTAMPTZ, c.updated_at::TIMESTAMPTZ FROM cabinets c LEFT JOIN rooms rm ON c.room_id = rm.id WHERE c.name ILIKE ",
        );
        qb.push_bind(&search_pattern)
            .push(" OR c.description ILIKE ")
            .push_bind(&search_pattern);
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let cabinets = qb
            .build_query_as::<Cabinet>()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

        (total, cabinets)
    };

    // 机位数与房间名批量查询（ANY($1)）后内存组装，
    // 替代逐行 2 次查询的 N+1 模式（room.rs 批量写法同口径）
    let cabinet_ids: Vec<Uuid> = cabinets.iter().map(|c| c.id).collect();
    let position_counts: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT cabinet_id, COUNT(*) FROM positions WHERE cabinet_id = ANY($1) GROUP BY cabinet_id",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let position_count_map: std::collections::HashMap<Uuid, i64> =
        position_counts.into_iter().collect();
    // 已分配功率批量查询（经机位关联的设备功耗求和），与机位数同口径
    let allocated_powers: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1) GROUP BY p.cabinet_id",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let allocated_power_map: std::collections::HashMap<Uuid, i64> =
        allocated_powers.into_iter().collect();
    let room_names: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT r.id, r.name FROM rooms r JOIN cabinets c ON c.room_id = r.id WHERE c.id = ANY($1)",
    )
    .bind(&cabinet_ids)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let room_name_map: std::collections::HashMap<Uuid, String> = room_names.into_iter().collect();

    let cabinets_with_networks = cabinets
        .into_iter()
        .map(|cabinet| {
            let cabinet_id = cabinet.id;
            CabinetWithNetworks {
                room_name: room_name_map.get(&cabinet.room_id).cloned(),
                position_count: position_count_map.get(&cabinet_id).copied().unwrap_or(0),
                id: cabinet.id,
                name: cabinet.name,
                room_id: cabinet.room_id,
                capacity: cabinet.capacity,
                total_power_watts: cabinet.total_power_watts,
                allocated_power_watts: allocated_power_map.get(&cabinet_id).copied().unwrap_or(0),
                positions: None,
                patch_panels: None,
                description: cabinet.description,
                created_at: cabinet.created_at,
                updated_at: cabinet.updated_at,
            }
        })
        .collect();

    Ok(foims_common::ok_json(
        paged_response(cabinets_with_networks, total, &pagination),
        "server.cabinet.fetched",
    ))
}
