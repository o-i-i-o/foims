use super::*;

/// ifType → 物理类型映射（纯函数）：虚拟类 ifType（软件环路/propVirtual/
/// tunnel/L3VLAN）→ virtual，无线（ieee802dot11）→ wifi；以太网类
///（6/62/117）按 ifDescr 关键词区分铜口/光口（SFP/XFP/QSFP/光纤词命中
/// → sfp，否则 rj45），其余 ifType → other。
pub(super) fn map_physical_type(if_type: Option<i32>, descr: &str) -> &'static str {
    match if_type {
        Some(24 | 53 | 131 | 136) => "virtual",
        Some(71) => "wifi",
        Some(6 | 62 | 117) => {
            let lower = descr.to_lowercase();
            let fiber = [
                "sfp", "xfp", "qsfp", "fiber", "fibre", "光", "basex", "base-x",
            ]
            .iter()
            .any(|kw| lower.contains(kw));
            if fiber { "sfp" } else { "rj45" }
        }
        _ => "other",
    }
}

/// device_interfaces.name 列宽（VARCHAR(50)，与建表契约一致）
const INTERFACE_NAME_MAX_CHARS: usize = 50;
/// device_interfaces.if_name 列宽
const INTERFACE_IF_NAME_MAX_CHARS: usize = 64;
/// device_interfaces.if_alias 列宽
const INTERFACE_IF_ALIAS_MAX_CHARS: usize = 255;

/// SNMP 端口同步的中间行：已完成列宽截断与 MAC 归一。
pub(super) struct SyncPortRow {
    pub(super) name: String,
    pub(super) if_index: Option<i32>,
    pub(super) if_name: Option<String>,
    pub(super) if_alias: Option<String>,
    pub(super) if_type: Option<i32>,
    pub(super) mac: Option<String>,
    pub(super) vlan_id: Option<i32>,
    pub(super) port_type: Option<String>,
    pub(super) status: Option<String>,
    pub(super) speed: Option<String>,
    pub(super) description: Option<String>,
    /// 最近一次链路状态变化时刻（采集侧已换算，缺测保留原值）
    pub(super) last_change_at: Option<chrono::DateTime<Utc>>,
}

/// 清洗 SNMP 文本字段：trim、去控制字符、按列宽截断；空串归为 None。
fn clean_snmp_field(value: Option<&str>, max_chars: usize) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_to_column_width(cleaned, max_chars))
    }
}

/// 仅保留数据库 CHECK 白名单内的枚举值，异常值按未采集处理。
fn sanitize_enum(value: Option<&str>, allowed: &[&str]) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| allowed.contains(value))
        .map(str::to_string)
}

pub(super) fn build_sync_port(port: &SnmpPort) -> SyncPortRow {
    let mac = port
        .if_phys_address
        .as_deref()
        .filter(|m| foims_common::net::valid_mac(m))
        .map(foims_common::net::canonical_mac);
    SyncPortRow {
        name: truncate_to_column_width(&port.name, INTERFACE_NAME_MAX_CHARS),
        if_index: port.if_index,
        if_name: clean_snmp_field(port.if_name.as_deref(), INTERFACE_IF_NAME_MAX_CHARS),
        if_alias: clean_snmp_field(port.if_alias.as_deref(), INTERFACE_IF_ALIAS_MAX_CHARS),
        if_type: port.if_type,
        mac,
        vlan_id: port.vlan_id,
        port_type: sanitize_enum(
            port.port_type.as_deref(),
            &["access", "trunk", "hybrid", "uplink", "stack", "console"],
        ),
        status: sanitize_enum(port.status.as_deref(), &["up", "down", "admin-down"]),
        speed: port.speed.clone(),
        description: clean_snmp_field(port.description.as_deref(), 4096),
        last_change_at: port.last_change_at,
    }
}

/// 管理口规范名：优先 ifName，其次 ifDescr（已截断），最后 if{ifIndex}。
pub(super) fn canonical_management_name(port: &SnmpPort) -> Option<String> {
    if let Some(name) = clean_snmp_field(port.if_name.as_deref(), INTERFACE_NAME_MAX_CHARS) {
        return Some(name);
    }
    if let Some(name) = clean_snmp_field(Some(&port.name), INTERFACE_NAME_MAX_CHARS) {
        return Some(name);
    }
    port.if_index.map(|idx| format!("if{idx}"))
}

/// 选取管理口：IP-MIB 中拥有探测 IP 的端口；多命中时物理口优先、ifIndex 最小。
pub(super) fn select_management_port(
    ports: &[SnmpPort],
    ips: &[SnmpIpEntry],
    probe_ip: &str,
) -> Option<usize> {
    let probe = probe_ip.parse::<IpAddr>().ok()?;
    let mut best: Option<(u8, i32, usize)> = None;
    for (idx, port) in ports.iter().enumerate() {
        let Some(if_index) = port.if_index else {
            continue;
        };
        let owns_probe = ips.iter().any(|entry| {
            entry.if_index == if_index
                && entry
                    .ip_address
                    .parse::<IpAddr>()
                    .ok()
                    .is_some_and(|ip| ip == probe)
        });
        if !owns_probe {
            continue;
        }
        let priority = if matches!(port.if_type, Some(6 | 62 | 117)) {
            0
        } else {
            1
        };
        if best.is_none_or(|(p, i, _)| (priority, if_index) < (p, i)) {
            best = Some((priority, if_index, idx));
        }
    }
    best.map(|(_, _, idx)| idx)
}

/// 同一批 ifPhysAddress 去重：物理以太网口且 ifIndex 最小者保留 MAC，
/// 其余置空（LAG/子接口/堆叠共享 MAC 时不违反全局唯一索引）。
pub(super) fn dedupe_batch_macs(rows: &mut [SyncPortRow]) {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&idx| {
        let physical = matches!(rows[idx].if_type, Some(6 | 62 | 117));
        (
            if physical { 0 } else { 1 },
            rows[idx].if_index.unwrap_or(i32::MAX),
            idx,
        )
    });
    let mut seen = HashSet::new();
    for idx in order {
        if let Some(mac) = rows[idx].mac.as_deref()
            && !seen.insert(foims_common::net::normalize_mac(mac))
        {
            rows[idx].mac = None;
        }
    }
}

/// 设备自身地址可用性过滤（与 SNMP 采集侧同口径）。
pub(super) fn usable_self_ip(raw: &str) -> Option<(String, i16)> {
    let ip = raw.parse::<IpAddr>().ok()?;
    let usable = match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback() && !v4.is_unspecified() && !v4.is_multicast() && !v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
        }
    };
    usable.then(|| (ip.to_string(), if ip.is_ipv4() { 4 } else { 6 }))
}

/// 解析 SNMP 发现地址所属网段：只接受设备所在房间已绑定的网段。
///
/// 不再使用全局最长前缀兜底，否则会把地址挂到设备房间之外，绕过
/// 人工 IP 的同一业务不变量。房间行锁与房间整体替换绑定互斥；无匹配
/// 网段由调用方计数跳过，不影响本轮端口台账保存。
pub(super) async fn resolve_interface_subnet(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    device_id: Uuid,
    ip_address: &str,
) -> Result<Option<Uuid>, AppError> {
    let room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
        .bind(device_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;
    crate::helpers::lock_device_room_for_ip_write(tx, device_id, room_id).await?;
    let subnet = sqlx::query_scalar(
        r"SELECT nc.id
            FROM room_networks rn
            JOIN network_cidrs nc ON rn.subnet_id = nc.id
           WHERE rn.room_id = $1
             AND ((nc.ipv4_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv4_cidr::inet)
               OR (nc.ipv6_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv6_cidr::inet))
           ORDER BY CASE WHEN family(CAST($2 AS INET)) = 4
                    THEN COALESCE(masklen(nc.ipv4_cidr), 0)
                    ELSE COALESCE(masklen(nc.ipv6_cidr), 0) END DESC
           LIMIT 1",
    )
    .bind(room_id)
    .bind(ip_address)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(subnet)
}

/// 端口同步计数（手动路由响应组装与系统任务 `snmp_inventory_sync` 摘要共用）。
/// `port_failures` 为逐行隔离后仍失败的行数；`ports_collected` 为本轮
/// SNMP walk 到的端口数（为 0 时路由消息提示设备无端口产出）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PortSyncOutcome {
    pub saved: usize,
    pub updated: usize,
    pub removed: usize,
    pub ips_saved: usize,
    pub ips_conflict: usize,
    pub ips_skipped_no_subnet: usize,
    pub port_failures: usize,
    pub ports_collected: usize,
    pub mgmt_renamed: bool,
    pub mgmt_rename_skipped: bool,
    pub mgmt_ip_not_found: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(
        name: &str,
        if_index: i32,
        if_name: Option<&str>,
        if_type: i32,
        mac: Option<&str>,
    ) -> SnmpPort {
        SnmpPort {
            name: name.to_string(),
            if_index: Some(if_index),
            if_name: if_name.map(str::to_string),
            if_alias: None,
            if_type: Some(if_type),
            if_phys_address: mac.map(str::to_string),
            port_type: None,
            vlan_id: None,
            status: Some("up".to_string()),
            speed: None,
            description: Some(name.to_string()),
            last_change_at: None,
        }
    }

    #[test]
    fn map_physical_type_按iftype与描述词映射() {
        // 以太网类默认铜口 rj45；光口关键词命中 → sfp
        assert_eq!(map_physical_type(Some(6), "GigabitEthernet0/0/1"), "rj45");
        assert_eq!(
            map_physical_type(Some(117), "TenGigabitEthernet1/0/1"),
            "rj45"
        );
        assert_eq!(
            map_physical_type(Some(6), "XGigabitEthernet0/0/1 (SFP+)"),
            "sfp"
        );
        assert_eq!(map_physical_type(Some(62), "GE1/0/2 光口"), "sfp");
        assert_eq!(map_physical_type(Some(6), "Ethernet0 Fiber"), "sfp");
        // 无线与虚拟类 ifType
        assert_eq!(map_physical_type(Some(71), "Dot11Radio0"), "wifi");
        assert_eq!(map_physical_type(Some(24), "lo"), "virtual");
        assert_eq!(map_physical_type(Some(53), "Vlanif10"), "virtual");
        assert_eq!(map_physical_type(Some(136), "Vlan20"), "virtual");
        // 未知 ifType / 缺失 → other
        assert_eq!(map_physical_type(Some(1), "unknown0"), "other");
        assert_eq!(map_physical_type(None, "eth0"), "other");
    }

    #[test]
    fn canonical_name_prefers_if_name_then_descr() {
        let with_if_name = port("eth0", 1, Some("GE0/1"), 6, None);
        assert_eq!(
            canonical_management_name(&with_if_name).as_deref(),
            Some("GE0/1")
        );

        let without_if_name = port("eth0", 1, None, 6, None);
        assert_eq!(
            canonical_management_name(&without_if_name).as_deref(),
            Some("eth0")
        );
    }

    #[test]
    fn management_port_prefers_physical_and_lowest_index() {
        let ports = vec![
            port("Vlanif10", 20, Some("Vlanif10"), 53, None),
            port("GE0/2", 9, Some("GE0/2"), 6, None),
            port("GE0/1", 8, Some("GE0/1"), 6, None),
        ];
        let ips = vec![
            SnmpIpEntry {
                if_index: 20,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
            SnmpIpEntry {
                if_index: 9,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
            SnmpIpEntry {
                if_index: 8,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
        ];
        let selected = select_management_port(&ports, &ips, "10.0.0.1");
        assert_eq!(selected, Some(2));
    }

    #[test]
    fn batch_mac_dedupe_keeps_physical_lowest_port() {
        let mut rows = vec![
            build_sync_port(&port("GE0/2", 9, None, 6, Some("AA:BB:CC:DD:EE:FF"))),
            build_sync_port(&port("Vlanif10", 20, None, 53, Some("AA:BB:CC:DD:EE:FF"))),
            build_sync_port(&port("GE0/1", 8, None, 6, Some("AA:BB:CC:DD:EE:FF"))),
        ];
        dedupe_batch_macs(&mut rows);
        assert_eq!(rows[2].mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert!(rows[0].mac.is_none());
        assert!(rows[1].mac.is_none());
    }

    #[test]
    fn self_ip_filter_rejects_special_addresses() {
        assert!(usable_self_ip("127.0.0.1").is_none());
        assert!(usable_self_ip("fe80::1").is_none());
        assert!(usable_self_ip("224.0.0.1").is_none());
        assert_eq!(
            usable_self_ip("10.0.0.1"),
            Some(("10.0.0.1".to_string(), 4))
        );
    }

    #[test]
    fn clean_field_trims_and_rejects_empty() {
        assert_eq!(
            clean_snmp_field(Some("  eth0  "), 50).as_deref(),
            Some("eth0")
        );
        assert!(clean_snmp_field(Some("   "), 50).is_none());
        assert!(clean_snmp_field(None, 50).is_none());
    }
}
