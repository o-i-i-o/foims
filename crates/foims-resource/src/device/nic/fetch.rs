use super::*;

/// 拉取设备的网卡配置（含嵌套网口、IP）作为 JSON Value。
///
/// 三层各一条批量查询（网卡 / 网口 / IP）后内存组装，
/// 替代原先「每网卡一查、每网口再查 IP」的 N+1 形态。
pub async fn fetch_device_network_config(
    pool: &PgPool,
    device_id: Uuid,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (cards, ports, ip_rows) = tokio::join!(
        sqlx::query_as::<_, NetworkCard>(
            "SELECT * FROM device_nics WHERE device_id = $1 ORDER BY sort_order, name"
        )
        .bind(device_id)
        .fetch_all(pool),
        sqlx::query_as::<_, DeviceInterface>(
            // 24h link_flip 事件数按 (device, 端口名) 联出；仅本查询
            // 携带 flap_count_24h，其余查询缺列由 #[sqlx(default)] 兜底
            r"SELECT di.*, flap.flap_count_24h
                FROM device_interfaces di
                LEFT JOIN LATERAL (
                    SELECT COUNT(*) AS flap_count_24h
                      FROM snmp_events e
                     WHERE e.device_id = di.device_id
                       AND e.event_type = 'link_flip'
                       AND e.interface = di.name
                       AND e.occurred_at > NOW() - INTERVAL '24 hours'
                ) flap ON true
               WHERE di.device_id = $1
               ORDER BY di.sort_order, di.name",
        )
        .bind(device_id)
        .fetch_all(pool),
        sqlx::query_as::<_, IpDetail>(
            r"SELECT
                m.id, m.device_interface_id, di.device_id, m.subnet_id,
                nc.network_region_id AS network_region_id,
                nc.name AS network_name,
                nr.name AS network_region,
                host(m.ip_address) as ip_address,
                m.ip_version, di.mac_address AS mac_address,
                m.status, m.last_seen, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
              FROM interface_ips m
              JOIN device_interfaces di ON m.device_interface_id = di.id
              LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
              LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
              WHERE di.device_id = $1
              ORDER BY m.ip_address",
        )
        .bind(device_id)
        .fetch_all(pool)
    );

    let cards = cards?;
    let ports = ports?;

    let mut ips_by_port: HashMap<Uuid, Vec<IpDetail>> = HashMap::new();
    for ip in ip_rows? {
        ips_by_port
            .entry(ip.device_interface_id)
            .or_default()
            .push(ip);
    }

    let mut ports_by_card: HashMap<Uuid, Vec<DeviceInterface>> = HashMap::new();
    for port in ports {
        if let Some(nic_id) = port.nic_id {
            ports_by_card.entry(nic_id).or_default().push(port);
        }
    }

    let mut result = Vec::new();
    for card in cards {
        let ports_json: Vec<serde_json::Value> = ports_by_card
            .remove(&card.id)
            .unwrap_or_default()
            .into_iter()
            .map(|port| {
                let ips = ips_by_port.remove(&port.id).unwrap_or_default();
                let mut port_json = serde_json::to_value(&port).map_err(|e| {
                    AppError::Internal(msg("server.common.serialize_failed").with("error", e))
                })?;
                port_json["ips"] = serde_json::to_value(&ips).map_err(|e| {
                    AppError::Internal(msg("server.common.serialize_failed").with("error", e))
                })?;
                Ok(port_json)
            })
            .collect::<Result<Vec<_>, AppError>>()?;

        let mut card_json = serde_json::to_value(&card).map_err(|e| {
            AppError::Internal(msg("server.common.serialize_failed").with("error", e))
        })?;
        card_json["ports"] = serde_json::to_value(ports_json).map_err(|e| {
            AppError::Internal(msg("server.common.serialize_failed").with("error", e))
        })?;
        result.push(card_json);
    }

    Ok(result)
}
