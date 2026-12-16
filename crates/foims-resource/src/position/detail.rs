use super::*;

/// 查询机位基础信息（含机柜/机房名称联表）。
pub(crate) async fn fetch_position_base(
    executor: impl PgExecutor<'_>,
    id: Uuid,
) -> Result<Option<CabinetPositionWithDetails>, sqlx::Error> {
    sqlx::query_as::<_, CabinetPositionWithDetails>(
        r"SELECT p.id, p.name, p.cabinet_id,
                  c.name as cabinet_name, c.room_id, r.name as room_name,
                  p.start_u, p.end_u, p.description,
                  p.created_at::TIMESTAMPTZ, p.updated_at::TIMESTAMPTZ
           FROM positions p
           LEFT JOIN cabinets c ON p.cabinet_id = c.id
           LEFT JOIN rooms r ON c.room_id = r.id
           WHERE p.id = $1",
    )
    .bind(id)
    .fetch_optional(executor)
    .await
}

/// 查询占用机位的设备所绑定的 IP 明细。
pub(crate) async fn fetch_position_ips(
    executor: impl PgExecutor<'_>,
    id: Uuid,
) -> Result<Vec<IpDetail>, sqlx::Error> {
    sqlx::query_as(
        r"SELECT m.id, m.device_interface_id, di.device_id, m.subnet_id,
           nc.network_region_id AS network_region_id,
           nc.name AS network_name, nr.name AS network_region,
           host(m.ip_address) as ip_address, m.ip_version, di.mac_address AS mac_address,
           m.status, m.last_seen, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
           FROM interface_ips m
           JOIN device_interfaces di ON m.device_interface_id = di.id
           JOIN devices d ON di.device_id = d.id
           LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
           LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
           WHERE d.position_id = $1
           ORDER BY m.ip_address",
    )
    .bind(id)
    .fetch_all(executor)
    .await
}

/// GET /api/resources/positions/{id}：获取机位详情（含占用设备的 IP 明细；
/// 机位不存在 404）。
pub async fn get_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut position = fetch_position_base(&conn, id)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.position.not_found")))?;
    position.ips = fetch_position_ips(&conn, id).await?;

    Ok(foims_common::ok_json(position, "server.position.fetched"))
}
