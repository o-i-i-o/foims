use super::arp::parse_ipnet_to_physical_index;
use super::diff::NeighborDiffMode;
use super::fdb::fdb_vlan_for_mac;
use super::oid::{
    is_l3_virtual_interface, parse_bridge_fdb_instance, parse_fdb_status,
    parse_qbridge_fdb_instance,
};
use super::*;
use crate::events::ObsEvent;
use foims_models::{FdbObservation, NeighborEntry};
use std::collections::{HashMap, HashSet};

/// 构造 Q-BRIDGE dot1qTpFdbPort 行 OID：13 基弧 + FdbId + 6 MAC 弧。
/// `extra_vlan` 为 true 时在 FdbId 后额外插入一个 VLAN 弧，用于验证
/// 少数厂商的非标准实例形态兼容。
fn qbridge_fdb_oid(fdb_id: u32, vlan: Option<u32>, mac: &[u8; 6]) -> Vec<u32> {
    let mut oid: Vec<u32> = vec![1, 3, 6, 1, 2, 1, 17, 7, 1, 2, 2, 1, 2];
    oid.push(fdb_id);
    if let Some(vlan) = vlan {
        oid.push(vlan);
    }
    oid.extend(mac.iter().map(|&b| b as u32));
    oid
}

#[test]
fn test_parse_qbridge_fdb_instance() {
    // RFC 4363 标准形态：FdbId + MAC（20 弧），此前误要求额外 VLAN 弧
    let oid = qbridge_fdb_oid(9, None, &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01]);
    assert_eq!(oid.len(), 20);
    let (fdb_id, mac) = parse_qbridge_fdb_instance(&oid)
        .unwrap_or_else(|| panic!("标准 Q-BRIDGE FDB OID 应解析成功"));
    assert_eq!(fdb_id, 9);
    assert_eq!(mac, "AA:BB:CC:DD:EE:01");

    // 兼容带额外 VLAN 弧的 21 弧形态
    let extended = qbridge_fdb_oid(9, Some(10), &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01]);
    let (fdb_id, mac) = parse_qbridge_fdb_instance(&extended)
        .unwrap_or_else(|| panic!("扩展 Q-BRIDGE FDB OID 应解析成功"));
    assert_eq!(fdb_id, 9);
    assert_eq!(mac, "AA:BB:CC:DD:EE:01");

    // 实例被截断（无 MAC 弧）不解析
    let mut truncated = oid.clone();
    truncated.pop();
    assert!(parse_qbridge_fdb_instance(&truncated).is_none());
    // 非本表 OID 不解析
    assert!(parse_qbridge_fdb_instance(&[1, 3, 6]).is_none());
}

#[test]
fn test_parse_bridge_fdb_instance() {
    // BRIDGE dot1dTpFdbPort：实例索引为 MAC 6 弧
    let oid: Vec<u32> = vec![1, 3, 6, 1, 2, 1, 17, 4, 3, 1, 2, 10, 11, 12, 13, 14, 15];
    let mac =
        parse_bridge_fdb_instance(&oid).unwrap_or_else(|| panic!("BRIDGE FDB OID 应解析成功"));
    assert_eq!(mac, "0A:0B:0C:0D:0E:0F");
    assert!(parse_bridge_fdb_instance(&[1, 2, 3]).is_none());
}

#[test]
fn test_parse_fdb_status_codes() {
    assert_eq!(parse_fdb_status(1), "unknown");
    assert_eq!(parse_fdb_status(2), "invalid");
    assert_eq!(parse_fdb_status(3), "learned");
    assert_eq!(parse_fdb_status(4), "self");
    assert_eq!(parse_fdb_status(5), "mgmt");
    assert_eq!(parse_fdb_status(99), "unknown");
}

#[test]
fn test_is_l3_virtual_interface() {
    assert!(is_l3_virtual_interface("Vlanif10"));
    assert!(is_l3_virtual_interface("vlan100"));
    assert!(is_l3_virtual_interface("bvi10"));
    assert!(!is_l3_virtual_interface("irb.0"));
    assert!(!is_l3_virtual_interface("GigabitEthernet1/0/1"));
}

#[test]
fn test_fdb_vlan_for_mac_prefers_nonzero() {
    let mut map = HashMap::new();
    map.insert(
        "AA:01".to_string(),
        vec![
            FdbObservation {
                mac_address: "AA:01".to_string(),
                vlan_id: 0,
                bridge_port: Some(3),
                if_index: 0,
                fdb_status: "learned".to_string(),
            },
            FdbObservation {
                mac_address: "AA:01".to_string(),
                vlan_id: 20,
                bridge_port: Some(3),
                if_index: 3,
                fdb_status: "learned".to_string(),
            },
        ],
    );
    assert_eq!(fdb_vlan_for_mac(&map, "AA:01"), Some(20));
    assert_eq!(fdb_vlan_for_mac(&map, "BB:02"), None);
}

fn neighbor_oid(if_index: u32, addr_type: u32, addr: &[u8]) -> Vec<u32> {
    let mut oid: Vec<u32> = vec![1, 3, 6, 1, 2, 1, 4, 35, 1, 4];
    oid.push(if_index);
    oid.push(addr_type);
    oid.push(addr.len() as u32);
    oid.extend(addr.iter().map(|&b| b as u32));
    oid
}

#[test]
fn test_parse_neighbor_index_ipv6() {
    // 29 弧长的真实 IPv6 邻居行：fe80::1（ifIndex=3, addrType=2, addrLen=16）
    let addr = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    let oid = neighbor_oid(3, 2, &addr);
    assert_eq!(oid.len(), 29, "IPv6 邻居行应为 29 弧长");
    let (if_index, ip) =
        parse_ipnet_to_physical_index(&oid).unwrap_or_else(|| panic!("IPv6 邻居 OID 应解析成功"));
    assert_eq!(if_index, 3);
    assert_eq!(ip, "fe80::1");
}

#[test]
fn test_parse_neighbor_index_ipv6z_with_zone() {
    // 实测华为 VRP 的 IPv6 邻居行：addrType=4（ipv6z）、addrLen=20，
    // 前 16 字节 fe80::a:1，末尾 4 字节 zone（此处等于 ifIndex=18）
    let oid: Vec<u32> = vec![
        1, 3, 6, 1, 2, 1, 4, 35, 1, 4, 18, 4, 20, 254, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10, 0,
        1, 0, 0, 0, 18,
    ];
    let (if_index, ip) =
        parse_ipnet_to_physical_index(&oid).unwrap_or_else(|| panic!("IPv6z 邻居 OID 应解析成功"));
    assert_eq!(if_index, 18);
    assert_eq!(ip, "fe80::a:1");
}

#[test]
fn test_parse_neighbor_index_ipv4z_with_zone() {
    // ipv4z：前 4 字节 10.0.0.6，末尾 4 字节 zone
    let oid = neighbor_oid(2, 3, &[10, 0, 0, 6, 0, 0, 0, 2]);
    let (if_index, ip) =
        parse_ipnet_to_physical_index(&oid).unwrap_or_else(|| panic!("IPv4z 邻居 OID 应解析成功"));
    assert_eq!(if_index, 2);
    assert_eq!(ip, "10.0.0.6");
}

#[test]
fn test_parse_neighbor_index_ipv4() {
    // 同表也携带 IPv4 行（ifIndex=2, addrType=1, addrLen=4）
    let oid = neighbor_oid(2, 1, &[10, 0, 0, 6]);
    let (if_index, ip) =
        parse_ipnet_to_physical_index(&oid).unwrap_or_else(|| panic!("IPv4 邻居 OID 应解析成功"));
    assert_eq!(if_index, 2);
    assert_eq!(ip, "10.0.0.6");
}

#[test]
fn test_parse_neighbor_index_rejects_bad_shapes() {
    // 不足基弧 + ifIndex + addrType + addrLen
    assert!(parse_ipnet_to_physical_index(&[1, 3, 6, 1, 2, 1, 4, 35, 1, 4, 2, 2]).is_none());
    // 地址字节被截断：声明 16 字节仅给 2 字节
    let truncated: Vec<u32> = vec![1, 3, 6, 1, 2, 1, 4, 35, 1, 4, 2, 2, 16, 0xfe, 0x80];
    assert!(parse_ipnet_to_physical_index(&truncated).is_none());
    // 非法地址长度（如 6 字节）不解析
    let odd = neighbor_oid(2, 2, &[1, 2, 3, 4, 5, 6]);
    assert!(parse_ipnet_to_physical_index(&odd).is_none());
}

fn neighbor_entry(ip: &str, mac: &str) -> NeighborEntry {
    NeighborEntry {
        ip_address: ip.to_string(),
        mac_address: mac.to_string(),
        interface: Some("ge0/0/1".to_string()),
        if_index: Some(1),
        vlan_id: Some(10),
    }
}

#[test]
fn diff_baseline_only_records_added() {
    let new = vec![neighbor_entry("10.0.0.5", "AA:BB:CC:DD:EE:01")];
    let known = HashSet::new();
    let events = diff_neighbor_entries(&[], &new, &known, NeighborDiffMode::InitialBaseline);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "neighbor_added");
    assert_eq!(events[0].severity, "info");
}

#[test]
fn diff_added_removed_and_unknown() {
    // 旧表：10.0.0.1（MAC 已知）、10.0.0.9（本轮消失）
    let old = vec![
        ("10.0.0.1".to_string(), "AA:01".to_string()),
        ("10.0.0.9".to_string(), "AA:09".to_string()),
    ];
    // 本轮：10.0.0.1（未变）、新增已知 MAC 10.0.0.2、新增未知 MAC 10.0.0.3
    let new = vec![
        neighbor_entry("10.0.0.1", "AA:01"),
        neighbor_entry("10.0.0.2", "AA:02"),
        neighbor_entry("10.0.0.3", "AA:03"),
    ];
    let known: HashSet<String> = ["AA:01", "AA:02"]
        .iter()
        .map(|s| foims_common::net::normalize_mac(s))
        .collect();
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    let types: Vec<&str> = events.iter().map(|e| e.event_type).collect();
    assert!(types.contains(&"neighbor_added"), "应有已知 MAC 新增");
    assert!(types.contains(&"unknown_device"), "应有未知 MAC 新增");
    assert!(types.contains(&"neighbor_removed"), "应有移除");
    assert_eq!(
        events
            .iter()
            .filter(|e| e.detail["ip"] == "10.0.0.1")
            .count(),
        0,
        "未变 IP 不应产生事件"
    );
}

#[test]
fn diff_known_mac_at_new_ip_is_not_unknown_device() {
    let old = vec![("10.0.0.1".to_string(), "AA:01".to_string())];
    let new = vec![
        neighbor_entry("10.0.0.1", "AA:01"),
        neighbor_entry("10.0.0.2", "AA:01"),
    ];
    let known: HashSet<String> = [foims_common::net::normalize_mac("AA:01")]
        .into_iter()
        .collect();
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    assert!(
        events.iter().all(|e| e.event_type != "unknown_device"),
        "已知 MAC 不应报未知设备"
    );
    let added: Vec<&ObsEvent> = events
        .iter()
        .filter(|e| e.event_type == "neighbor_added")
        .collect();
    assert_eq!(added.len(), 1);
}

#[test]
fn diff_same_ip_multiple_macs_tracks_each_pair() {
    // 旧表同 IP 两个 MAC，本轮只剩第一个：必须按对产出 removed，
    // 不能因为 IP 仍存在就认为两行都未变化。
    let old = vec![
        ("10.0.0.1".to_string(), "AA:01".to_string()),
        ("10.0.0.1".to_string(), "BB:02".to_string()),
    ];
    let new = vec![neighbor_entry("10.0.0.1", "AA:01")];
    let known: HashSet<String> = ["AA:01", "BB:02"]
        .iter()
        .map(|mac| foims_common::net::normalize_mac(mac))
        .collect();
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    let removed: Vec<&ObsEvent> = events
        .iter()
        .filter(|event| event.event_type == "neighbor_removed")
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].detail["mac"], "BB:02");
    assert!(
        events
            .iter()
            .all(|event| event.event_type != "neighbor_added"),
        "保留的 (IP,MAC) 对不应重复新增"
    );

    // 反过来新增第二个 MAC：旧实现的 old_by_ip 只保留一个旧 MAC，
    // 可能把它误判为 IP 接管；按对比较应准确产出一次 added。
    let old = vec![("10.0.0.1".to_string(), "AA:01".to_string())];
    let new = vec![
        neighbor_entry("10.0.0.1", "AA:01"),
        neighbor_entry("10.0.0.1", "BB:02"),
    ];
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    let added: Vec<&ObsEvent> = events
        .iter()
        .filter(|event| event.event_type == "neighbor_added")
        .collect();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].detail["mac"], "BB:02");
}

#[test]
fn diff_normalizes_ipv6_and_mac_forms() {
    let old = vec![(
        "2001:db8:0:0:0:0:0:1".to_string(),
        "aabb.ccdd.ee01".to_string(),
    )];
    let new = vec![neighbor_entry("2001:db8::1", "AA:BB:CC:DD:EE:01")];
    let known: HashSet<String> = HashSet::new();
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    assert!(events.is_empty(), "等价 IP/MAC 书写不应产生增删事件");
}

#[test]
fn diff_detects_conflict() {
    // 同一 IP 本轮学到两个不同 MAC → 冲突（其中未知 MAC 另报未知设备）
    let old = vec![("10.0.0.1".to_string(), "AA:01".to_string())];
    let new = vec![
        neighbor_entry("10.0.0.1", "AA:01"),
        neighbor_entry("10.0.0.1", "BB:02"),
    ];
    let known: HashSet<String> = [foims_common::net::normalize_mac("AA:01")]
        .into_iter()
        .collect();
    let events = diff_neighbor_entries(&old, &new, &known, NeighborDiffMode::Incremental);
    assert!(
        events
            .iter()
            .any(|e| e.event_type == "neighbor_conflict" && e.severity == "warning"),
        "应检出同 IP 多 MAC 冲突"
    );
}
