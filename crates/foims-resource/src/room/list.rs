//! 房间分页列表：关键字、组织子树、房型过滤与白名单排序。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use foims_common::AppError;
use foims_common::DbProvider;
use foims_common::msg;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{NetworkInfo, RoomWithNetworks};
use uuid::Uuid;

use super::record::{ROOM_RECORD_SELECT, RoomRecord};

/// GET /api/resources/rooms：分页获取房间列表（关键字、组织子树、逗号分隔房型过滤与白名单排序，
/// 响应含网段/工位数/已分配功率摘要）。
pub async fn get_rooms<P: DbProvider>(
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

    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => " ORDER BY r.name DESC, r.id DESC",
        ("created_at", "desc") => " ORDER BY r.created_at DESC, r.id DESC",
        ("created_at", _) => " ORDER BY r.created_at ASC, r.id ASC",
        ("room_type", "desc") => " ORDER BY r.room_type DESC, r.name ASC, r.id ASC",
        ("room_type", _) => " ORDER BY r.room_type ASC, r.name ASC, r.id ASC",
        ("org_name", "desc") => " ORDER BY org_name DESC, r.name ASC, r.id ASC",
        ("org_name", _) => " ORDER BY org_name ASC, r.name ASC, r.id ASC",
        _ => " ORDER BY r.name ASC, r.id ASC",
    };

    let org_filter: Option<Uuid> = match query.get("org_id") {
        Some(v) if !v.is_empty() => Some(Uuid::parse_str(v).map_err(|_| {
            AppError::Validation(msg("server.common.invalid_param").with("param", "org_id"))
        })?),
        _ => None,
    };
    let room_types: Vec<String> = query
        .get("room_type")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_uppercase())
                .collect()
        })
        .unwrap_or_default();

    // 动态拼接过滤条件（count 与列表两侧保持一致）
    let mut count_builder: sqlx::QueryBuilder<sqlx::Postgres> =
        sqlx::QueryBuilder::new("SELECT COUNT(*) FROM rooms r");
    let mut list_builder: sqlx::QueryBuilder<sqlx::Postgres> =
        sqlx::QueryBuilder::new(ROOM_RECORD_SELECT);

    let mut has_where = false;
    if !search.is_empty() {
        // 搜索条件的 OR 组必须用括号包裹（对齐 workstation.rs/ip.rs 的写法），
        // 否则 AND 优先级更高，与 org_id/room_type 组合时命名称/房型的
        // 房间会绕过组织过滤
        // 同一模式绑定 6 次（两个构建器 × 3 列），循环外克隆一次复用
        for builder in [&mut count_builder, &mut list_builder] {
            let pattern = search_pattern.clone();
            builder.push(" WHERE (r.name ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR r.room_type ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR r.description ILIKE ");
            builder.push_bind(pattern);
            builder.push(")");
        }
        has_where = true;
    }
    // 各过滤分支独立判断首条件（WHERE）与后续条件（AND），
    // 避免 org_id 与 room_type 组合时拼出双 WHERE；
    // org_id 按组织子树过滤（含全部下级组织的房间）
    if let Some(org_id) = org_filter {
        let conjunction = if has_where { " AND" } else { " WHERE" };
        for builder in [&mut count_builder, &mut list_builder] {
            builder.push(conjunction);
            builder.push(
                " r.org_id IN (WITH RECURSIVE org_tree AS (\
                 SELECT id FROM organizations WHERE id = ",
            );
            builder.push_bind(org_id);
            builder.push(
                " UNION ALL SELECT o.id FROM organizations o \
                 JOIN org_tree t ON o.parent_id = t.id) SELECT id FROM org_tree)",
            );
        }
        has_where = true;
    }
    if !room_types.is_empty() {
        let conjunction = if has_where { " AND" } else { " WHERE" };
        for builder in [&mut count_builder, &mut list_builder] {
            builder.push(conjunction);
            builder.push(" r.room_type = ANY(");
            builder.push_bind(room_types.clone());
            builder.push(")");
        }
    }

    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    list_builder.push(order_clause);
    list_builder.push(" LIMIT ");
    list_builder.push_bind(page_size);
    list_builder.push(" OFFSET ");
    list_builder.push_bind(offset);

    let rooms = list_builder
        .build_query_as::<RoomRecord>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    // 批量查询（避免逐房间 N+1）：一次取全部房间的子网、工位数、已分配功率
    let conn = state.pool()?.get_conn();
    let room_ids: Vec<Uuid> = rooms.iter().map(|r| r.id).collect();

    let mut networks_map: HashMap<Uuid, Vec<NetworkInfo>> = HashMap::new();
    let network_rows = sqlx::query_as::<_, (Uuid, Uuid, String, String, Uuid, Option<String>, Option<String>)>(
        r"SELECT rn.room_id, n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text, n.ipv6_cidr::text
           FROM room_networks rn
           JOIN network_cidrs n ON rn.subnet_id = n.id
           JOIN network_regions nr ON n.network_region_id = nr.id
           WHERE rn.room_id = ANY($1)",
    )
    .bind(&room_ids)
    .fetch_all(&conn)
    .await?;
    for (room_id, id, name, network_region, network_region_id, ipv4_cidr, ipv6_cidr) in network_rows
    {
        networks_map.entry(room_id).or_default().push(NetworkInfo {
            id,
            name,
            network_region,
            network_region_id,
            ipv4_cidr,
            ipv6_cidr,
        });
    }

    let ws_count_map: HashMap<Uuid, i64> = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT room_id, COUNT(*) FROM workstations WHERE room_id = ANY($1) GROUP BY room_id",
    )
    .bind(&room_ids)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .collect();

    // 已分配功率批量查询（房间归属设备的功耗求和），与工位数同口径
    let allocated_power_map: HashMap<Uuid, i64> = sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT room_id, COALESCE(SUM(power_watts), 0) FROM devices \
         WHERE room_id = ANY($1) GROUP BY room_id",
    )
    .bind(&room_ids)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .collect();

    let mut rooms_with_networks = Vec::new();
    for room in rooms {
        let room_networks = networks_map.remove(&room.id).unwrap_or_default();
        let workstation_count = ws_count_map.get(&room.id).copied().unwrap_or(0);

        let room_with_networks = RoomWithNetworks {
            id: room.id,
            name: room.name,
            room_type: room.room_type,
            org_id: room.org_id,
            org_name: room.org_name,
            total_power_watts: room.total_power_watts,
            allocated_power_watts: allocated_power_map.get(&room.id).copied().unwrap_or(0),
            description: room.description,
            networks: room_networks,
            workstation_count,
            workstations: None,
            cabinets: None,
            net_outlets: Vec::new(),
            created_at: room.created_at,
            updated_at: room.updated_at,
        };

        rooms_with_networks.push(room_with_networks);
    }

    Ok(foims_common::ok_json(
        paged_response(rooms_with_networks, total, &pagination),
        "server.room.list_retrieved",
    ))
}
