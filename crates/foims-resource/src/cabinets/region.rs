use super::*;

/// GET /api/resources/network-regions/{id}/cabinets：获取网络区域下的机柜（可按网段收敛，
/// 网段不属于该区域时 400；不分页，按名称排序）。
pub async fn get_cabinets_by_network_region<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(region_id_str): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    let Ok(region_id) = Uuid::parse_str(&region_id_str) else {
        return Err(AppError::Validation(msg(
            "server.network.region_id_invalid",
        )));
    };

    // 显式拒绝非法 UUID 而非静默退化为全量列表（与 room_id 过滤同口径）
    let subnet_id_filter = match query.get("subnet_id") {
        Some(s) => Some(Uuid::parse_str(s).map_err(|e| {
            AppError::Validation(
                msg("server.common.invalid_param")
                    .with("param", "subnet_id")
                    .with("error", e),
            )
        })?),
        None => None,
    };

    let cabinets = if let Some(subnet_id) = subnet_id_filter {
        // 归属校验：提供的网段必须属于路径中的区域，防止跨区域越权枚举
        let network_in_region: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1 AND network_region_id = $2)",
        )
        .bind(subnet_id)
        .bind(region_id)
        .fetch_one(&state.pool()?.get_conn())
        .await?;
        if !network_in_region {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "subnet_id"),
            ));
        }
        sqlx::query_as::<_, Cabinet>(
            r"SELECT DISTINCT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at, c.updated_at
               FROM cabinets c
               LEFT JOIN rooms r ON c.room_id = r.id
               LEFT JOIN room_networks rn ON r.id = rn.room_id
               WHERE rn.subnet_id = $1
               ORDER BY c.name"
        )
        .bind(subnet_id)
        .fetch_all(&state.pool()?.get_conn())
        .await?
    } else {
        sqlx::query_as::<_, Cabinet>(
            r"SELECT DISTINCT c.id, c.name, c.room_id, c.capacity, c.total_power_watts, c.description, c.created_at, c.updated_at
               FROM cabinets c
               LEFT JOIN rooms r ON c.room_id = r.id
               LEFT JOIN room_networks rn ON r.id = rn.room_id
               LEFT JOIN network_cidrs nc ON rn.subnet_id = nc.id
               WHERE nc.network_region_id = $1
               ORDER BY c.name"
        )
        .bind(region_id)
        .fetch_all(&state.pool()?.get_conn())
        .await?
    };

    Ok(foims_common::ok_json(cabinets, "server.cabinet.fetched"))
}
