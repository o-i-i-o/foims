//! IP-MIB 自身接口地址采集（IPv4 ipAdEnt / IPv6 ipAddressTable）。
//!
//! 仅返回设备自身接口上配置的地址；邻居观测（ARP/NDP）由 neighbor_table 负责。

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use tracing::debug;

use foims_common::msg;
use foims_models::SnmpIpEntry;

use crate::collect::walk::{WalkError, walk_varbinds};
use crate::core::{SnmpError, SnmpParams};

/// 自身接口地址采集结果：地址条目 + 各地址族 walk 是否成功。
///
/// 单地址族表不可用（老设备不支持）时对应族条目为空且 `*_collected`
/// 为 false；清理侧只对 walk 成功的地址族执行快照删除，避免用不完整
/// 快照误删另一族的存量地址。
#[derive(Debug, Default)]
pub struct DeviceIps {
    pub entries: Vec<SnmpIpEntry>,
    /// IPv4 ipAdEntIfIndex 本轮 walk 是否成功
    pub v4_collected: bool,
    /// IPv6 ipAddressIfIndex 本轮 walk 是否成功
    pub v6_collected: bool,
}

/// 采集设备自身接口地址：IPv4 走 ipAdEntIfIndex，IPv6 走 ipAddressIfIndex。
///
/// 任一表不可用（老设备不支持/单族 walk 失败）时对应地址族为空且未标记
/// 采集成功（降级）；两表都失败时整体失败。
pub async fn get_device_ips_via_snmp(params: &SnmpParams) -> Result<DeviceIps, SnmpError> {
    let client = crate::core::open_session(params).await?;
    let mut entries = Vec::new();
    let mut last_error = None;
    let mut v4_collected = false;
    let mut v6_collected = false;

    // IPv4：ipAdEntIfIndex 实例尾 4 弧为地址
    let v4_oid = crate::core::oids::ip_ad_ent_if_index();
    let v4_base = v4_oid.arcs().len();
    match walk_varbinds(&client, &v4_oid).await {
        Ok(varbinds) => {
            for vb in varbinds {
                let parts = vb.oid.arcs();
                if parts.len() != v4_base + 4 {
                    continue;
                }
                let Some(if_index) = super::ports::value_as_i32(Some(&vb.value)) else {
                    continue;
                };
                let octets = [
                    parts[v4_base],
                    parts[v4_base + 1],
                    parts[v4_base + 2],
                    parts[v4_base + 3],
                ];
                let Ok(bytes) = octets
                    .iter()
                    .map(|arc| u8::try_from(*arc))
                    .collect::<Result<Vec<u8>, _>>()
                else {
                    continue;
                };
                let ip = IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]));
                if let Some(entry) = to_entry(if_index, ip) {
                    entries.push(entry);
                }
            }
            v4_collected = true;
        }
        Err(error) => {
            debug!("IPv4 自身地址采集失败: {error:?}");
            last_error = Some(WalkError::into_snmp_error(error));
        }
    }

    // IPv6：ipAddressIfIndex 实例 = addrType + addrLen + addr...
    let v6_oid = crate::core::oids::ip_address_if_index();
    let v6_base = v6_oid.arcs().len();
    match walk_varbinds(&client, &v6_oid).await {
        Ok(varbinds) => {
            for vb in varbinds {
                let parts = vb.oid.arcs();
                if parts.len() <= v6_base {
                    continue;
                }
                let Some(if_index) = super::ports::value_as_i32(Some(&vb.value)) else {
                    continue;
                };
                let Some(ip) = parse_inet_address_index(&parts[v6_base..]) else {
                    continue;
                };
                if ip.is_ipv6()
                    && let Some(entry) = to_entry(if_index, ip)
                {
                    entries.push(entry);
                }
            }
            v6_collected = true;
        }
        Err(error) => {
            debug!("IPv6 自身地址采集失败: {error:?}");
            last_error = Some(WalkError::into_snmp_error(error));
        }
    }

    if !v4_collected && !v6_collected {
        return Err(last_error
            .unwrap_or_else(|| SnmpError::Message(msg("server.device.snmp.ips_fetch_failed"))));
    }

    // 两族地址表理论上不重叠；仍按 (if_index, ip) 去重，避免同址多行
    let mut seen = HashSet::new();
    entries.retain(|entry| seen.insert((entry.if_index, entry.ip_address.clone())));
    debug!("获取自身接口地址完成: {} 条", entries.len());
    Ok(DeviceIps {
        entries,
        v4_collected,
        v6_collected,
    })
}

/// 解析 InetAddress 实例：addrType(1 弧) + addrLen(1 弧) + 地址字节。
fn parse_inet_address_index(rest: &[u32]) -> Option<IpAddr> {
    let (&addr_type, tail) = rest.split_first()?;
    let (&len, bytes) = tail.split_first()?;
    if bytes.len() != usize::try_from(len).ok()? {
        return None;
    }
    let octets = bytes
        .iter()
        .map(|arc| u8::try_from(*arc).ok())
        .collect::<Option<Vec<u8>>>()?;
    match addr_type {
        1 if octets.len() == 4 => Some(IpAddr::V4(Ipv4Addr::new(
            octets[0], octets[1], octets[2], octets[3],
        ))),
        2 if octets.len() == 16 => {
            let bytes: [u8; 16] = octets.as_slice().try_into().ok()?;
            Some(IpAddr::V6(Ipv6Addr::from(bytes)))
        }
        _ => None,
    }
}

/// 过滤不可作为设备接口台账的地址（回环/未指定/组播/广播/IPv6 链路本地）。
fn to_entry(if_index: i32, ip: IpAddr) -> Option<SnmpIpEntry> {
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
    usable.then(|| SnmpIpEntry {
        if_index,
        ip_address: ip.to_string(),
        ip_version: if ip.is_ipv4() { 4 } else { 6 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ipv4_instance() {
        assert_eq!(
            parse_inet_address_index(&[1, 4, 10, 0, 0, 1]),
            Some("10.0.0.1".parse().unwrap())
        );
    }

    #[test]
    fn parse_ipv6_instance() {
        let bytes = "fe80::1".parse::<Ipv6Addr>().unwrap().octets();
        let mut arcs = vec![2, 16];
        arcs.extend(bytes.iter().map(|b| u32::from(*b)));
        assert_eq!(
            parse_inet_address_index(&arcs),
            Some("fe80::1".parse().unwrap())
        );
    }

    #[test]
    fn parse_rejects_wrong_length_or_type() {
        assert_eq!(parse_inet_address_index(&[1, 3, 10, 0, 0]), None);
        assert_eq!(parse_inet_address_index(&[3, 4, 10, 0, 0, 1]), None);
    }

    #[test]
    fn to_entry_filters_special_addresses() {
        assert!(to_entry(1, "127.0.0.1".parse().unwrap()).is_none());
        assert!(to_entry(1, "0.0.0.0".parse().unwrap()).is_none());
        assert!(to_entry(1, "224.0.0.1".parse().unwrap()).is_none());
        assert!(to_entry(1, "fe80::1".parse().unwrap()).is_none());
        assert!(to_entry(1, "10.0.0.1".parse().unwrap()).is_some());
        assert!(to_entry(1, "2001:db8::1".parse().unwrap()).is_some());
    }
}
