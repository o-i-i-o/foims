//! CSV 行方向规范化、拓扑匹配与批内去重业务键。

use super::ResolvedValues;
use crate::spec::TableSpec;
use crate::types::{DataError, DataResult};
use foims_common::msg;

/// 规范化一行的方向与业务键。
///
/// 线缆按 `(endpoint_type, endpoint_id)` 的稳定字典序交换 A/B；物理拓扑
/// 将“设备+端口”作为整体按设备 ID 规范化，逻辑连接只排序设备对。
/// 规范化同时用于批内去重、ON CONFLICT 仲裁和已有行匹配。
pub fn normalize_row_key(table: &str, values: &mut ResolvedValues) {
    if table == "snmp_neighbor_entries" {
        // 这里的结果不仅用于比较，还会直接 INSERT 和等值查找，因此 MAC
        // 必须与采集落库一样写成冒号分隔的规范形式；无分隔符形式只适合
        // 事件 diff。IP 统一标准文本，避免展开/压缩写法绕过批内去重。
        if let Some(Some(mac)) = values.get_mut("mac_address") {
            *mac = foims_common::net::canonical_mac(mac);
        }
        if let Some(Some(ip)) = values.get_mut("ip_address")
            && let Ok(parsed) = ip.trim().parse::<std::net::IpAddr>()
        {
            *ip = parsed.to_string();
        }
    }
    if table == "topology_connections"
        && values.get("connection_type").and_then(|v| v.as_deref()) == Some("physical")
    {
        // 与 uq_topology_connections_physical 的表达式顺序一致：
        // 设备 ID 较小的一端固定为 source，同时交换对应端口。
        let source = values.get("source_device_id").cloned().flatten();
        let target = values.get("target_device_id").cloned().flatten();
        if let (Some(source), Some(target)) = (source, target)
            && source > target
        {
            for (left, right) in [
                ("source_device_id", "target_device_id"),
                ("source_device_port_id", "target_device_port_id"),
            ] {
                let a = values.get(left).cloned();
                let b = values.get(right).cloned();
                if let (Some(a), Some(b)) = (a, b) {
                    values.insert(left.to_string(), b);
                    values.insert(right.to_string(), a);
                }
            }
        }
    }
    if table == "cable_links" {
        let ord = |prefix: &str| {
            let kind = values
                .get(&format!("{prefix}_endpoint_type"))
                .cloned()
                .flatten()
                .unwrap_or_default();
            let id = values
                .get(&format!("{prefix}_endpoint_id"))
                .cloned()
                .flatten()
                .unwrap_or_default();
            (kind, id)
        };
        if ord("a") > ord("b") {
            for suffix in ["endpoint_type", "endpoint_id"] {
                let a = values.get(&format!("a_{suffix}")).cloned();
                let b = values.get(&format!("b_{suffix}")).cloned();
                if let (Some(a), Some(b)) = (a, b) {
                    values.insert(format!("a_{suffix}"), b);
                    values.insert(format!("b_{suffix}"), a);
                }
            }
        }
    }
}

/// 拓扑匹配片段及其按位置绑定的值。
pub(super) type TopologyBinds = Vec<Option<String>>;

pub(super) fn topology_match(values: &ResolvedValues) -> DataResult<(String, TopologyBinds)> {
    let read = |col: &str| values.get(col).cloned().flatten();
    let source = read("source_device_id");
    let target = read("target_device_id");
    let conn_type = read("connection_type").unwrap_or_else(|| "physical".to_string());
    if source.is_none() || target.is_none() {
        return Err(DataError::Validation(msg(
            "server.import_export.required_field_missing",
        )));
    }
    let pair = r"(LEAST(source_device_id, target_device_id) = LEAST($1::uuid, $2::uuid)
                  AND GREATEST(source_device_id, target_device_id) = GREATEST($1::uuid, $2::uuid))";
    let mut sql = format!("connection_type = $3 AND {pair}");
    let mut binds = vec![source, target, Some(conn_type.clone())];
    if conn_type == "physical" {
        // 物理方向可能在 CSV 中反转：必须把“设备+端口”作为整体交换，
        // 不能只排序设备 ID。两个方向任一匹配均视为同一条连接。
        sql.push_str(
            " AND ((source_device_id = $1::uuid \
                   AND source_device_port_id IS NOT DISTINCT FROM $4::uuid \
                   AND target_device_id = $2::uuid \
                   AND target_device_port_id IS NOT DISTINCT FROM $5::uuid) \
               OR (source_device_id = $2::uuid \
                   AND source_device_port_id IS NOT DISTINCT FROM $5::uuid \
                   AND target_device_id = $1::uuid \
                   AND target_device_port_id IS NOT DISTINCT FROM $4::uuid))",
        );
        binds.push(read("source_device_port_id"));
        binds.push(read("target_device_port_id"));
    } else if conn_type != "logical" {
        return Err(DataError::Validation(
            msg("server.import_export.field_not_allowed")
                .with("column", "connection_type")
                .with("value", conn_type),
        ));
    }
    Ok((sql, binds))
}

/// 业务键的元组表示（用于批内去重）。拓扑连接将无序设备对放在前面，
/// 逻辑/物理再分别加入类型或端口，保证反向行也判为重复。
pub fn key_tuple(spec: &TableSpec, values: &ResolvedValues) -> Vec<Option<String>> {
    if spec.table == "topology_connections" {
        let read = |col: &str| values.get(col).cloned().flatten();
        let conn_type = read("connection_type").or_else(|| Some("physical".to_string()));
        let source = read("source_device_id");
        let target = read("target_device_id");
        if conn_type.as_deref() == Some("physical") {
            let source_port = read("source_device_port_id");
            let target_port = read("target_device_port_id");
            let mut endpoints = [(source, source_port), (target, target_port)];
            endpoints.sort_by(|a, b| a.0.cmp(&b.0));
            return vec![
                endpoints[0].0.clone(),
                endpoints[1].0.clone(),
                conn_type,
                endpoints[0].1.clone(),
                endpoints[1].1.clone(),
            ];
        }
        let mut devices = [source, target];
        devices.sort();
        return vec![devices[0].clone(), devices[1].clone(), conn_type];
    }
    spec.key
        .iter()
        .map(|k| values.get(*k).cloned().flatten())
        .collect()
}
