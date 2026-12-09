//! STP 运行态采集（BRIDGE-MIB dot1dStp 组，修复方案 §9/F1）。
//!
//! 采集返回结构化快照（桥标量 + 端口表），落库 SQL 留在资源域调用方。
//! 非网桥设备（标量读取失败且端口表为空）返回空快照，调用方据此跳过
//! 落库且不记失败。
//!
//! OID 修正说明：审计报告 §5.1 曾将 dot1dStpPriority 标注为
//! `1.3.6.1.2.1.17.2.1.2.0`，RFC 4188 中 dot1dStp 子树下标量为
//! `17.2.{2..7}.0`（Priority=2/TimeSinceTopologyChange=3/TopChanges=4/
//! DesignatedRoot=5/RootCost=6/RootPort=7），本模块按 RFC 口径实现。

use std::collections::HashMap;

use async_snmp::Client;
use tracing::debug;

use crate::collect::walk::{WalkError, walk_varbinds};
use crate::core::{SnmpError, SnmpParams};

/// dot1dStpPortTable 各列号（RFC 4188）：Port(1)/Priority(2)/State(3)/
/// Enable(4)/PathCost(5)/DesignatedRoot(6)/DesignatedCost(7)/
/// DesignatedBridge(8)/DesignatedPort(9)/ForwardTransitions(10)
const STP_PORT_COL_STATE: u32 = 3;
const STP_PORT_COL_ENABLE: u32 = 4;
const STP_PORT_COL_PATH_COST: u32 = 5;
const STP_PORT_COL_DESIGNATED_ROOT: u32 = 6;
const STP_PORT_COL_DESIGNATED_BRIDGE: u32 = 8;
const STP_PORT_COL_DESIGNATED_PORT: u32 = 9;
const STP_PORT_COL_FORWARD_TRANSITIONS: u32 = 10;

/// dot1dStpPortState 枚举文本（RFC 4188 StpPortState）
fn stp_port_state_text(code: u32) -> &'static str {
    match code {
        1 => "disabled",
        2 => "listening",
        3 => "learning",
        4 => "forwarding",
        5 => "blocking",
        6 => "broken",
        _ => "unknown",
    }
}

/// dot1dStpPortEnable 枚举文本（1 enabled / 2 disabled）
fn stp_port_enable_text(code: u32) -> &'static str {
    match code {
        1 => "enabled",
        2 => "disabled",
        _ => "unknown",
    }
}

/// 8 字节桥 ID（优先级 2 字节 + MAC 6 字节）→ `优先级.MAC` 文本；
/// 长度不符时返回十六进制原文（厂商异常实现兜底，不丢证据）。
fn format_bridge_id(bytes: &[u8]) -> String {
    if bytes.len() == 8 {
        let priority = u16::from_be_bytes([bytes[0], bytes[1]]);
        let mac = bytes[2..8]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        format!("{priority}.{mac}")
    } else {
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// 2 字节端口 ID 八位串 → 十六进制文本（如 `8001`）。
fn format_port_id(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join("")
}

/// 采集设备 STP 运行态：walk dot1dStpPortTable + GET 桥级标量 +
/// walk dot1dBasePortIfIndex（桥端口 → ifIndex 映射，与 FDB 归属同源）。
///
/// 标量全部缺失且端口表为空 = 非网桥设备，返回空快照（Ok）；
/// 端口表 walk 失败属于采集异常，整体返回错误。
pub async fn get_stp_snapshot_via_snmp(
    params: &SnmpParams,
) -> Result<foims_models::StpSnapshot, SnmpError> {
    let client = crate::core::open_session(params).await?;

    debug!("开始获取STP运行状态");

    let port_table_oid = crate::core::oids::dot1d_stp_port_table();
    let port_vbs = walk_varbinds(&client, &port_table_oid)
        .await
        .map_err(WalkError::into_snmp_error)?;

    // 端口表按 (列号, 桥端口号) 拆列（表基 4 弧 + entry + 列 + 端口）
    let base_len = port_table_oid.len();
    let mut states: HashMap<u32, u32> = HashMap::new();
    let mut enables: HashMap<u32, u32> = HashMap::new();
    let mut path_costs: HashMap<u32, u64> = HashMap::new();
    let mut designated_roots: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut designated_bridges: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut designated_ports: HashMap<u32, Vec<u8>> = HashMap::new();
    let mut forward_transitions: HashMap<u32, u64> = HashMap::new();
    for vb in &port_vbs {
        let arcs = vb.oid.arcs();
        if arcs.len() != base_len + 2 {
            continue;
        }
        let port = arcs[arcs.len() - 1];
        match arcs[arcs.len() - 2] {
            STP_PORT_COL_STATE => {
                if let Some(v) = vb.value.as_u32() {
                    states.insert(port, v);
                }
            }
            STP_PORT_COL_ENABLE => {
                if let Some(v) = vb.value.as_u32() {
                    enables.insert(port, v);
                }
            }
            STP_PORT_COL_PATH_COST => {
                if let Some(v) = vb.value.as_u64() {
                    path_costs.insert(port, v);
                }
            }
            STP_PORT_COL_DESIGNATED_ROOT => octet_map(&vb.value, &mut designated_roots, port),
            STP_PORT_COL_DESIGNATED_BRIDGE => octet_map(&vb.value, &mut designated_bridges, port),
            STP_PORT_COL_DESIGNATED_PORT => octet_map(&vb.value, &mut designated_ports, port),
            STP_PORT_COL_FORWARD_TRANSITIONS => {
                if let Some(v) = vb.value.as_u64() {
                    forward_transitions.insert(port, v);
                }
            }
            _ => {}
        }
    }

    // 标量读取：全部容忍缺失（缺失列由落库侧留空）
    let priority = read_scalar_u32(&client, crate::core::oids::dot1d_stp_priority()).await;
    let time_since = read_scalar_u64(
        &client,
        crate::core::oids::dot1d_stp_time_since_top_change(),
    )
    .await;
    let top_changes = read_scalar_u64(&client, crate::core::oids::dot1d_stp_top_changes()).await;
    let designated_root =
        read_scalar_octets(&client, crate::core::oids::dot1d_stp_designated_root()).await;
    let root_cost = read_scalar_u64(&client, crate::core::oids::dot1d_stp_root_cost()).await;
    let root_port = read_scalar_u32(&client, crate::core::oids::dot1d_stp_root_port()).await;

    // 非网桥设备：无任何标量响应且端口表为空 → 空快照（正常，不算失败）
    let has_scalars = priority.is_some()
        || time_since.is_some()
        || top_changes.is_some()
        || designated_root.is_some();
    if !has_scalars && states.is_empty() {
        debug!("设备未运行 STP，返回空快照");
        return Ok(foims_models::StpSnapshot::default());
    }

    let bridge = priority.map(|p| foims_models::StpBridgeObservation {
        priority: p,
        designated_root: designated_root
            .as_deref()
            .map(format_bridge_id)
            .unwrap_or_default(),
        root_cost: root_cost.unwrap_or(0),
        root_port: root_port.unwrap_or(0),
        top_changes: top_changes.unwrap_or(0),
        time_since_top_change_secs: time_since.map(|t| t / 100).unwrap_or(0),
    });

    // 桥端口 → ifIndex 映射失败降级为 0（未映射），与 FDB 归属口径一致
    let base_port_if_index = crate::collect::walk::walk_index_value_map(
        &client,
        crate::core::oids::dot1d_base_port_if_index(),
        "log.device.snmp.bridge_port_walk_failed",
    )
    .await;

    let map_if_index = |bridge_port: u32| -> i32 {
        base_port_if_index
            .get(&bridge_port)
            .and_then(|v| v.as_u32())
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0)
    };

    // 以状态列驱动端口行（无状态列的桥端口号视为缺失行，不上报）
    let mut ports: Vec<foims_models::StpPortObservation> = Vec::with_capacity(states.len());
    for (port, state) in states {
        ports.push(foims_models::StpPortObservation {
            if_index: map_if_index(port),
            bridge_port: port,
            state: stp_port_state_text(state).to_string(),
            enable: enables
                .get(&port)
                .map(|v| stp_port_enable_text(*v).to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            path_cost: path_costs.get(&port).copied().unwrap_or(0),
            designated_root: designated_roots
                .get(&port)
                .map(|b| format_bridge_id(b))
                .unwrap_or_default(),
            designated_bridge: designated_bridges
                .get(&port)
                .map(|b| format_bridge_id(b))
                .unwrap_or_default(),
            designated_port: designated_ports
                .get(&port)
                .map(|b| format_port_id(b))
                .unwrap_or_default(),
            forward_transitions: forward_transitions.get(&port).copied().unwrap_or(0),
        });
    }
    ports.sort_by_key(|p| p.bridge_port);

    debug!(
        "STP 快照: 桥标量={}, 端口={} 行",
        bridge.is_some(),
        ports.len()
    );
    Ok(foims_models::StpSnapshot { bridge, ports })
}

/// 单标量 GET（u32，读取/类型不符容忍缺失）。
async fn read_scalar_u32(client: &Client, oid_val: async_snmp::Oid) -> Option<u32> {
    read_scalar(client, oid_val).await?.as_u32()
}

/// 单标量 GET（u64，TimeTicks/Counter/Gauge 通用）。
async fn read_scalar_u64(client: &Client, oid_val: async_snmp::Oid) -> Option<u64> {
    read_scalar(client, oid_val).await?.as_u64()
}

/// 单标量 GET（八位串字节）。
async fn read_scalar_octets(client: &Client, oid_val: async_snmp::Oid) -> Option<Vec<u8>> {
    read_scalar(client, oid_val)
        .await?
        .as_bytes()
        .map(<[u8]>::to_vec)
}

async fn read_scalar(
    client: &Client,
    oid_val: async_snmp::Oid,
) -> Option<async_snmp::value::Value> {
    match client.get(&oid_val).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .map(|vb| vb.value.clone()),
        Err(e) => {
            debug!("STP 标量读取失败（容忍缺失）: {e}");
            None
        }
    }
}

/// 八位串值入表（空串不入）。
fn octet_map(value: &async_snmp::value::Value, map: &mut HashMap<u32, Vec<u8>>, port: u32) {
    if let Some(bytes) = value.as_bytes()
        && !bytes.is_empty()
    {
        map.insert(port, bytes.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 桥_id_格式化() {
        let mut bytes = [0u8; 8];
        bytes[0] = 0x80;
        bytes[1] = 0x00;
        bytes[2] = 0x00;
        bytes[7] = 0x55;
        assert_eq!(format_bridge_id(&bytes), "32768.00:00:00:00:00:55");
        // 异常长度回退十六进制原文
        assert_eq!(format_bridge_id(&[1, 2]), "01:02");
    }

    #[test]
    fn 端口_id_与状态文本() {
        assert_eq!(format_port_id(&[0x80, 0x01]), "8001");
        assert_eq!(stp_port_state_text(4), "forwarding");
        assert_eq!(stp_port_state_text(5), "blocking");
        assert_eq!(stp_port_state_text(99), "unknown");
        assert_eq!(stp_port_enable_text(1), "enabled");
        assert_eq!(stp_port_enable_text(2), "disabled");
    }
}
