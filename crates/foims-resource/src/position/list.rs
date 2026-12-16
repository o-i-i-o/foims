use super::*;

/// 追加机位列表过滤条件（关键字 + 机柜 + 机房），供 COUNT 与数据查询共用。
fn push_position_filters(
    builder: &mut QueryBuilder<Postgres>,
    search_pattern: Option<&str>,
    cabinet_id: Option<Uuid>,
    room_id: Option<Uuid>,
) {
    let mut first = true;
    if let Some(pattern) = search_pattern {
        builder
            .push(" WHERE (p.name ILIKE ")
            .push_bind(pattern)
            .push(" OR p.description ILIKE ")
            .push_bind(pattern)
            .push(")");
        first = false;
    }
    if let Some(cabinet_id) = cabinet_id {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("p.cabinet_id = ")
            .push_bind(cabinet_id);
        first = false;
    }
    if let Some(room_id) = room_id {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("c.room_id = ")
            .push_bind(room_id);
    }
}

/// GET /api/resources/positions：分页获取机位列表（支持关键字、机柜、机房过滤与白名单排序）。
pub async fn get_positions<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let search = query.get("search").cloned().unwrap_or_default();
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let cabinet_id = crate::helpers::parse_optional_uuid(&query, "cabinet_id")?;
    let room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY name DESC, p.id DESC",
        ("cabinet_name", "desc") => "ORDER BY cabinet_name DESC, name ASC, p.id ASC",
        ("cabinet_name", _) => "ORDER BY cabinet_name ASC, name ASC, p.id ASC",
        ("start_u", "desc") => "ORDER BY start_u DESC, name ASC, p.id ASC",
        ("start_u", _) => "ORDER BY start_u ASC, name ASC, p.id ASC",
        ("created_at", "desc") => "ORDER BY created_at DESC, p.id DESC",
        ("created_at", _) => "ORDER BY created_at ASC, p.id ASC",
        _ => "ORDER BY name ASC, p.id ASC",
    };

    let search_pattern = (!search.is_empty()).then(|| foims_common::net::escape_like(&search));

    let mut count_builder = QueryBuilder::<Postgres>::new(
        "SELECT COUNT(*) FROM positions p LEFT JOIN cabinets c ON p.cabinet_id = c.id",
    );
    push_position_filters(
        &mut count_builder,
        search_pattern.as_deref(),
        cabinet_id,
        room_id,
    );
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut data_builder = QueryBuilder::<Postgres>::new(
        r"SELECT p.id, p.name, p.cabinet_id,
                  c.name as cabinet_name, c.room_id, r.name as room_name,
                  p.start_u, p.end_u, p.description,
                  p.created_at::TIMESTAMPTZ as created_at, p.updated_at::TIMESTAMPTZ as updated_at
           FROM positions p
           LEFT JOIN cabinets c ON p.cabinet_id = c.id
           LEFT JOIN rooms r ON c.room_id = r.id",
    );
    push_position_filters(
        &mut data_builder,
        search_pattern.as_deref(),
        cabinet_id,
        room_id,
    );
    data_builder
        .push(" ")
        .push(order_clause)
        .push(" LIMIT ")
        .push_bind(pagination.page_size)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let items = data_builder
        .build_query_as::<CabinetPositionWithDetails>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(items, total, &pagination),
        "server.position.list_retrieved",
    ))
}
