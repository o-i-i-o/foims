//! IPv4 ARP 与 IPv6 NDP 邻居条目采集及 ipNetToPhysical 索引解析。

use std::collections::HashSet;

use async_snmp::oid;
use tracing::debug;

use foims_models::{NeighborCollectResult, NeighborEntry};

use super::fdb::{fdb_vlan_for_mac, walk_fdb_map};
use super::oid::{parse_vlan_from_interface, walk_if_name_map};
use crate::collect::walk::{WalkError, walk_varbinds};
use crate::core::{SnmpError, SnmpParams};

/// 解析 ipNetToPhysicalPhysAddress（1.3.6.1.2.1.4.35.1.4）行 OID 的索引部分。
///
/// 该表索引为 (ifIndex, addrType, addr)（RFC 4293）：addr 是变长
/// OCTET STRING，SNMP 实例标识按「类型弧 + 长度弧 + 地址字节」编码，
/// 故完整布局为 `[base_len]=ifIndex`、`[base_len+1]=addrType`、
/// `[base_len+2]=addr_len`、`[base_len+3..]` 为地址字节。
///
/// 除标准 IPv4(4)/IPv6(16) 外，部分设备（实测华为 VRP）使用带 zone 的
/// ipv4z(addr_len=8)/ipv6z(addr_len=20)：前 4/16 字节为地址，末尾 4 字节
/// 为 zone（通常是 ifIndex）。zone 不入 IP 文本（PostgreSQL inet 不接受
/// `%zone`），接口归属已由索引中的 ifIndex 单独保留。
pub(super) fn parse_ipnet_to_physical_index(oid_parts: &[u32]) -> Option<(u32, String)> {
    let base_len = 10;
    if oid_parts.len() < base_len + 3 {
        return None;
    }
    let if_index = oid_parts[base_len];
    let addr_len = oid_parts[base_len + 2] as usize;
    let addr_start = base_len + 3;
    if oid_parts.len() < addr_start + addr_len {
        return None;
    }
    let addr_bytes: Vec<u8> = oid_parts[addr_start..addr_start + addr_len]
        .iter()
        .map(|&b| b as u8)
        .collect();
    // 长度决定地址族：4/8 取前 4 字节为 IPv4，16/20 取前 16 字节为 IPv6
    let ip_addr = match addr_len {
        4 | 8 => format!(
            "{}.{}.{}.{}",
            addr_bytes[0], addr_bytes[1], addr_bytes[2], addr_bytes[3]
        ),
        16 | 20 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&addr_bytes[..16]);
            std::net::Ipv6Addr::from(octets).to_string()
        }
        _ => return None,
    };
    Some((if_index, ip_addr))
}

/// 采集邻居表：IPv4 经 ARP（arpEntries）+ IPv6 经 NDP（ipNetToPhysical）
/// 双表 walk 后按 (ip, mac) 去重合并；接口名取 ifName，VLAN 优先取接口名
/// 中的 VLAN 信息（Vlanif10 等），否则由 FDB 观测推导。
///
/// 邻居任一 walk 迭代出错即整体失败（区别于 [`walk_if_name_map`] 等辅助表
/// 的缺失降级），避免半张邻居表被当成完整快照参与差异比对；FDB walk 失败
/// 不影响邻居条目返回（`fdb_failed=true`，归属降级 ARP/NDP）。
pub async fn get_neighbor_table_via_snmp(
    params: &SnmpParams,
) -> Result<NeighborCollectResult, SnmpError> {
    let client = crate::core::open_session(params).await?;

    let if_name_map = walk_if_name_map(&client).await;
    let fdb = walk_fdb_map(&client).await;

    let mut entries = Vec::new();
    // 去重键为 (ip, mac)：IPv4 arpEntries 与 ipNetToPhysical 双表存在重叠，
    // 按 IP 去重会把「同 IP 多 MAC」在采集层丢弃，使冲突检测永不成真（A1）
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();

    debug!("尝试获取IPv4 ARP表");
    let arp_oid = oid!(1, 3, 6, 1, 2, 1, 4, 22, 1, 2);
    let arp_base_len = arp_oid.arcs().len();
    let arp_varbinds = walk_varbinds(&client, &arp_oid)
        .await
        .map_err(WalkError::into_snmp_error)?;

    for vb in arp_varbinds {
        let oid_parts = vb.oid.arcs();
        // 标准实例 = base(10) + ifIndex(1) + IPv4(4) = 15 弧；
        // 非标准编码跳过，避免按末位弧误取 ifIndex
        if oid_parts.len() == arp_base_len + 5 {
            let if_index = oid_parts[arp_base_len];
            let ip_addr = format!(
                "{}.{}.{}.{}",
                oid_parts[arp_base_len + 1],
                oid_parts[arp_base_len + 2],
                oid_parts[arp_base_len + 3],
                oid_parts[arp_base_len + 4]
            );

            if let Some(bytes) = vb.value.as_bytes()
                && bytes.len() >= 6
            {
                let mac_addr = format!(
                    "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
                );

                if mac_addr != "00:00:00:00:00:00"
                    && seen_pairs.insert((ip_addr.clone(), mac_addr.clone()))
                {
                    let interface = if_name_map.get(&if_index).cloned();
                    // 接口名中的 VLAN 信息（Vlanif10 等）比 FDB 表归属更可靠，优先采用
                    let vlan_id = interface
                        .as_ref()
                        .and_then(|i| parse_vlan_from_interface(i))
                        .or_else(|| fdb_vlan_for_mac(&fdb.map, &mac_addr));
                    entries.push(NeighborEntry {
                        ip_address: ip_addr,
                        mac_address: mac_addr,
                        interface,
                        if_index: i32::try_from(if_index).ok(),
                        vlan_id,
                    });
                }
            }
        }
    }

    debug!("尝试获取IPv6 MAC表");
    let ip_mib_oid = oid!(1, 3, 6, 1, 2, 1, 4, 35, 1, 4);
    let ip_varbinds = walk_varbinds(&client, &ip_mib_oid)
        .await
        .map_err(WalkError::into_snmp_error)?;

    for vb in ip_varbinds {
        let oid_parts = vb.oid.arcs();
        if let Some((if_index, ip_addr)) = parse_ipnet_to_physical_index(oid_parts)
            && let Some(bytes) = vb.value.as_bytes()
            && bytes.len() >= 6
        {
            let mac_addr = format!(
                "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
            );

            if mac_addr != "00:00:00:00:00:00"
                && seen_pairs.insert((ip_addr.clone(), mac_addr.clone()))
            {
                let interface = if_name_map.get(&if_index).cloned();
                let vlan_id = interface
                    .as_ref()
                    .and_then(|i| parse_vlan_from_interface(i))
                    .or_else(|| fdb_vlan_for_mac(&fdb.map, &mac_addr));
                entries.push(NeighborEntry {
                    ip_address: ip_addr,
                    mac_address: mac_addr,
                    interface,
                    if_index: i32::try_from(if_index).ok(),
                    vlan_id,
                });
            }
        }
    }

    debug!("获取MAC表完成: {} 条记录 (IPv4 + IPv6)", entries.len());
    Ok(NeighborCollectResult {
        fdb_truncated: fdb.truncated,
        entries,
        fdb_entries: fdb.map.into_values().flatten().collect(),
        fdb_failed: fdb.failed,
    })
}
