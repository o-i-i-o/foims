//! 业务键规范化、凭据保留与引用错误分类测试。

use super::write::{updatable_values, writable_values};
use super::*;

fn values(pairs: &[(&str, Option<&str>)]) -> ResolvedValues {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.map(str::to_string)))
        .collect()
}

#[test]
fn 邻居业务键规范化_mac与ipv6() {
    let mut row = values(&[
        ("mac_address", Some("aabb.ccdd.ee01")),
        ("ip_address", Some("2001:0db8:0:0:0:0:0:1")),
    ]);
    normalize_row_key("snmp_neighbor_entries", &mut row);
    assert_eq!(
        row.get("mac_address").and_then(|v| v.as_deref()),
        Some("AA:BB:CC:DD:EE:01")
    );
    assert_eq!(
        row.get("ip_address").and_then(|v| v.as_deref()),
        Some("2001:db8::1")
    );
}

#[test]
fn 线缆反向端点规范化为同一业务键() {
    let spec = crate::spec::find_spec("cable_links");
    let Some(spec) = spec else {
        panic!("cable_links 规格应存在");
    };
    let mut forward = values(&[
        ("a_endpoint_type", Some("device_interface")),
        ("a_endpoint_id", Some("0002")),
        ("b_endpoint_type", Some("net_outlet")),
        ("b_endpoint_id", Some("0001")),
    ]);
    let mut reverse = values(&[
        ("a_endpoint_type", Some("net_outlet")),
        ("a_endpoint_id", Some("0001")),
        ("b_endpoint_type", Some("device_interface")),
        ("b_endpoint_id", Some("0002")),
    ]);
    normalize_row_key("cable_links", &mut forward);
    normalize_row_key("cable_links", &mut reverse);
    assert_eq!(forward, reverse);
    assert_eq!(key_tuple(spec, &forward), key_tuple(spec, &reverse));
    assert_eq!(
        forward.get("a_endpoint_type").and_then(|v| v.as_deref()),
        Some("device_interface")
    );
}

#[test]
fn 拓扑逻辑键忽略方向端口和标签() {
    let spec = crate::spec::find_spec("topology_connections");
    let Some(spec) = spec else {
        panic!("topology_connections 规格应存在");
    };
    let forward = values(&[
        ("source_device_id", Some("dev-a")),
        ("target_device_id", Some("dev-b")),
        ("connection_type", Some("logical")),
        ("source_device_port_id", Some("p1")),
        ("target_device_port_id", Some("p2")),
        ("label", Some("聚合一")),
    ]);
    let reverse = values(&[
        ("source_device_id", Some("dev-b")),
        ("target_device_id", Some("dev-a")),
        ("connection_type", Some("logical")),
        ("source_device_port_id", None),
        ("target_device_port_id", None),
        ("label", Some("另一个名称")),
    ]);
    assert_eq!(key_tuple(spec, &forward), key_tuple(spec, &reverse));
}

#[test]
fn 拓扑物理键区分端口且反向设备对一致() {
    let spec = crate::spec::find_spec("topology_connections");
    let Some(spec) = spec else {
        panic!("topology_connections 规格应存在");
    };
    let first = values(&[
        ("source_device_id", Some("dev-a")),
        ("target_device_id", Some("dev-b")),
        ("connection_type", Some("physical")),
        ("source_device_port_id", Some("p1")),
        ("target_device_port_id", Some("p2")),
        ("label", Some("l1")),
    ]);
    let reversed_devices_same_port_positions = values(&[
        ("source_device_id", Some("dev-b")),
        ("target_device_id", Some("dev-a")),
        ("connection_type", Some("physical")),
        ("source_device_port_id", Some("p1")),
        ("target_device_port_id", Some("p2")),
    ]);
    let reversed_ports = values(&[
        ("source_device_id", Some("dev-b")),
        ("target_device_id", Some("dev-a")),
        ("connection_type", Some("physical")),
        ("source_device_port_id", Some("p2")),
        ("target_device_port_id", Some("p1")),
    ]);
    // 只交换设备、不交换端口是另一条物理连接；设备与端口整体反转才是同一键。
    assert_ne!(
        key_tuple(spec, &first),
        key_tuple(spec, &reversed_devices_same_port_positions)
    );
    assert_eq!(key_tuple(spec, &first), key_tuple(spec, &reversed_ports));
}

#[test]
fn lldp业务键包含邻居索引() {
    let spec = crate::spec::find_spec("device_lldps");
    let Some(spec) = spec else {
        panic!("device_lldps 规格应存在");
    };
    let first = values(&[
        ("device_id", Some("dev-a")),
        ("local_port", Some("Gi1/0/1")),
        ("rem_index", Some("1")),
    ]);
    let second = values(&[
        ("device_id", Some("dev-a")),
        ("local_port", Some("Gi1/0/1")),
        ("rem_index", Some("2")),
    ]);
    assert_eq!(spec.key, &["device_id", "local_port", "rem_index"]);
    assert_ne!(key_tuple(spec, &first), key_tuple(spec, &second));
}

#[test]
fn 空设备凭据在写入值中被省略但非空值保留() {
    let spec = crate::spec::find_spec("devices");
    let Some(spec) = spec else {
        panic!("devices 规格应存在");
    };
    let mut row = values(&[
        ("room_id", Some("room-a")),
        ("name", Some("switch")),
        ("snmp_community", None),
        ("snmp_auth_password", None),
        ("snmp_priv_password", Some("encrypted")),
    ]);
    let writable = writable_values(spec, &row);
    assert!(!writable.contains_key("snmp_community"));
    assert!(!writable.contains_key("snmp_auth_password"));
    assert_eq!(
        writable
            .get("snmp_priv_password")
            .and_then(|value| value.as_deref()),
        Some("encrypted")
    );
    row.remove("snmp_priv_password");
    assert!(!writable_values(spec, &row).contains_key("snmp_priv_password"));
}

#[test]
fn ip来源仅新增写入而更新保持现态() {
    let spec = crate::spec::find_spec("interface_ips");
    let Some(spec) = spec else {
        panic!("interface_ips 规格应存在");
    };
    let row = values(&[
        ("ip_address", Some("192.0.2.10")),
        ("source", Some("manual")),
        ("status", Some("active")),
    ]);

    let inserted = writable_values(spec, &row);
    assert_eq!(
        inserted.get("source").and_then(|value| value.as_deref()),
        Some("manual")
    );
    let updated = updatable_values(spec, &row);
    assert!(!updated.contains_key("source"));
    assert_eq!(
        updated.get("status").and_then(|value| value.as_deref()),
        Some("active")
    );
}

#[test]
fn 数据库错误只有未找到会转为引用错误() {
    let missing = DataError::NotFound(msg("server.common.not_found"));
    let converted = contextual_lookup_error(missing, "devices", 7, "device", "机房/不存在");
    let DataError::Validation(message) = converted else {
        panic!("未找到应转成引用校验错误");
    };
    assert_eq!(message.key(), "server.import_export.ref_not_found");

    let database = DataError::Database(msg("server.db.operation_failed"));
    let kept = contextual_lookup_error(database, "devices", 7, "device", "x");
    assert!(matches!(kept, DataError::Database(_)));
}
