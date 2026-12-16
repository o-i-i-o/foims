//! 邻居/FDB 实例 OID 解析、接口 VLAN 识别与 ifName 映射。

use std::collections::HashMap;

use async_snmp::Client;
use tracing::debug;

use crate::collect::walk::walk_index_value_map;
use crate::core::clean_snmp_text;

/// dot1qTpFdbStatus/dot1dTpFdbStatus 枚举值 → 状态文本（两表枚举一致）。
pub(super) fn parse_fdb_status(code: u32) -> &'static str {
    match code {
        1 => "unknown",
        2 => "invalid",
        3 => "learned",
        4 => "self",
        5 => "mgmt",
        _ => "unknown",
    }
}

/// 接口名是否为三层虚拟接口（Vlanif/SVI/BVI 等）。
///
/// FDB 学习口是二层桥端口，归属决策中候选端口若映射到三层虚拟接口
/// 说明映射不可信，应排除。
pub fn is_l3_virtual_interface(iface: &str) -> bool {
    parse_vlan_from_interface(iface).is_some()
}

/// 解析 Q-BRIDGE dot1qTpFdbPort/Status 行 OID 实例：返回 (FdbId, MAC)。
///
/// RFC 4363 的标准实例索引为 `(dot1qFdbId, dot1qTpFdbAddress)`，即
/// 13 个表前缀弧 + 1 个 FdbId 弧 + 6 个 MAC 弧（共 20 弧）。
/// 早期审计注释提到部分实现会在 FdbId 后多带一个 VLAN 弧，这里额外
/// 兼容该 21 弧形态；两种形态的 MAC 都取末 6 弧，FdbId 位置不变。
pub(super) fn parse_qbridge_fdb_instance(oid_parts: &[u32]) -> Option<(u32, String)> {
    const BASE_LEN: usize = 13;
    let n = oid_parts.len();
    if n != BASE_LEN + 7 && n != BASE_LEN + 8 {
        return None;
    }
    Some((oid_parts[BASE_LEN], mac_from_arcs(&oid_parts[n - 6..])))
}

/// 解析 BRIDGE dot1dTpFdbPort/Status 行 OID 实例：返回 MAC。
///
/// 实例索引为 MAC 的 6 个子弧，无 VLAN/FdbId 维度。
pub(super) fn parse_bridge_fdb_instance(oid_parts: &[u32]) -> Option<String> {
    if oid_parts.len() < 6 {
        return None;
    }
    let n = oid_parts.len();
    Some(mac_from_arcs(&oid_parts[n - 6..]))
}

/// 末 6 弧格式化为冒号分隔大写 MAC。
fn mac_from_arcs(arcs: &[u32]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        arcs[0], arcs[1], arcs[2], arcs[3], arcs[4], arcs[5]
    )
}

pub(super) fn parse_vlan_from_interface(iface: &str) -> Option<i32> {
    let iface_lower = iface.to_lowercase();
    let prefixes = [
        "vlan-interface",
        "vlanif",
        "vlan",
        "ve",
        "bvi",
        "irb",
        "svi",
    ];
    for prefix in prefixes {
        if let Some(rest) = iface_lower.strip_prefix(prefix)
            && let Ok(vlan) = rest.parse::<i32>()
        {
            return Some(vlan);
        }
    }
    None
}

pub(super) async fn walk_if_name_map(client: &Client) -> HashMap<u32, String> {
    let map: HashMap<u32, String> = walk_index_value_map(
        client,
        crate::core::oids::if_name(),
        "log.device.snmp.if_name_walk_failed",
    )
    .await
    .into_iter()
    .filter_map(|(if_index, value)| clean_snmp_text(value.as_str()).map(|name| (if_index, name)))
    .collect();

    debug!("获取接口名称映射: {} 条", map.len());
    map
}

/// Q-BRIDGE dot1qVlanFdbId（1.3.6.1.2.1.17.7.1.4.2.1.3）：
/// 返回 FdbId → VLAN id。dot1qTpFdbPort 的首索引是 FdbId 而非 VLAN id，
/// 多数实现两者恰好相等但无规范保证，须经本表映射。
pub(super) async fn walk_vlan_fdb_map(client: &Client) -> HashMap<u32, i32> {
    // 该表实例尾弧为 VLAN id，值为 FdbId：walk 后反转成 FdbId → VLAN
    walk_index_value_map(
        client,
        crate::core::oids::dot1q_vlan_fdb_id(),
        "log.device.snmp.vlan_walk_failed",
    )
    .await
    .into_iter()
    .filter_map(|(vlan_id, value)| {
        if !(super::super::vlan::VLAN_ID_MIN..=super::super::vlan::VLAN_ID_MAX).contains(&vlan_id) {
            return None;
        }
        let vlan_id = i32::try_from(vlan_id).ok()?;
        value.as_u32().map(|fdb_id| (fdb_id, vlan_id))
    })
    .collect()
}
