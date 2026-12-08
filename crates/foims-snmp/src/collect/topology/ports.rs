//! 设备端口表采集（IF-MIB ifTable/ifXTable + BRIDGE/Q-BRIDGE VLAN 判定）。

use std::collections::{HashMap, HashSet};

use async_snmp::Value;
use tracing::debug;

use foims_models::SnmpPort;

use super::vlan::{VLAN_ID_MAX, VLAN_ID_MIN};
use crate::collect::walk::walk_index_value_map;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// SNMP Integer/Gauge32 值统一取 i32（其余类型返回 None）
pub(crate) fn value_as_i32(value: Option<&Value>) -> Option<i32> {
    match value {
        Some(Value::Integer(i)) => Some(*i),
        Some(Value::Gauge32(g)) => i32::try_from(*g).ok(),
        _ => None,
    }
}

/// 由 ifAdminStatus/ifOperStatus 推导端口状态。
///
/// 管理态 down 优先（admin-down）；运营态 up(1) → up，其余
///（down/testing/unknown/dormant/notPresent 2..=6）一律视为 down；
/// 数据缺失返回 None（同步时保留原值）。
fn derive_port_status(admin: Option<i32>, oper: Option<i32>) -> Option<String> {
    match admin {
        Some(2) => Some("admin-down".to_string()),
        Some(1) => match oper {
            Some(1) => Some("up".to_string()),
            Some(2..=6) => Some("down".to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// 速率格式化：整千进入 Gbps（1000 → 1Gbps、10000 → 10Gbps），
/// 其余 Mbps（2500 → 2500Mbps）；0 视为未知。
fn format_speed(mbps: u64) -> Option<String> {
    match mbps {
        0 => None,
        n if n >= 1000 && n % 1000 == 0 => Some(format!("{}Gbps", n / 1000)),
        n => Some(format!("{}Mbps", n)),
    }
}

/// IF-MIB ifPhysAddress → 大写冒号分隔；仅接受 6 字节单播、非全 0/全 F。
fn format_phys_address(value: Option<&Value>) -> Option<String> {
    let bytes = value?.as_bytes()?;
    if bytes.len() != 6 || bytes[0] & 1 != 0 {
        return None;
    }
    if bytes.iter().all(|b| *b == 0) || bytes.iter().all(|b| *b == 0xFF) {
        return None;
    }
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    ))
}

/// 由 ifHighSpeed（Mbps）推导速率，0 或缺失时回退
/// ifSpeed（bps，仅实现 MIB-2 的老设备；Gauge32 上限约 4.29G，
/// 更高速率端口以 ifHighSpeed 为准）。
fn derive_port_speed(high: Option<&Value>, speed: Option<&Value>) -> Option<String> {
    if let Some(Value::Gauge32(mbps)) = high
        && *mbps > 0
    {
        return format_speed(u64::from(*mbps));
    }
    if let Some(Value::Gauge32(bps)) = speed {
        return format_speed(u64::from(*bps) / 1_000_000);
    }
    None
}

/// 解析 PortList 位图（dot1qVlanStaticEgressPorts 值）：
/// 第 p 位（高位在前）代表 dot1dBasePort p，返回置位的桥端口列表。
pub(crate) fn port_list_members(bytes: &[u8]) -> Vec<u32> {
    bytes
        .iter()
        .enumerate()
        .flat_map(|(byte_idx, &b)| {
            (0..8u32)
                .filter(move |&bit| b & (0x80u8 >> bit) != 0)
                .map(move |bit| (byte_idx as u32) * 8 + bit + 1)
        })
        .collect()
}

/// 汇总 VLAN 成员位图：dot1qVlanStaticEgressPorts 按 VLAN 展开位图，
/// 借助 桥端口→ifIndex 映射 聚合出各 ifIndex 所属 VLAN 集合。
fn aggregate_vlan_members(
    egress: HashMap<u32, Value>,
    bp_to_if: &HashMap<u32, u32>,
) -> HashMap<u32, HashSet<i32>> {
    let mut members: HashMap<u32, HashSet<i32>> = HashMap::new();
    for (vlan, value) in egress {
        // dot1qVlanStaticTable 以 dot1qVlanIndex（即 VLAN ID）为实例索引
        if !(VLAN_ID_MIN..=VLAN_ID_MAX).contains(&vlan) {
            continue;
        }
        if let Value::OctetString(bytes) = value {
            for bp in port_list_members(&bytes) {
                if let Some(&if_index) = bp_to_if.get(&bp) {
                    members.entry(if_index).or_default().insert(vlan as i32);
                }
            }
        }
    }
    members
}

/// 采集设备端口表：ifDescr/ifAdminStatus/ifOperStatus/ifHighSpeed/ifSpeed
/// 与 BRIDGE/Q-BRIDGE 各列并发 walk 后按 ifIndex 组装，补 VLAN 与端口类型。
///
/// 错误仅来自鉴权构造与会话建立；MIB 缺失的字段一律降级为 NULL
///（walk 失败在 [`walk_index_value_map`] 内降级为空映射，不阻断同步）。
pub async fn get_device_ports_via_snmp(params: &SnmpParams) -> Result<Vec<SnmpPort>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    // IF-MIB 基础表：名称/管理态/运营态/高速率/速率 + BRIDGE/Q-BRIDGE
    // VLAN 判定各列，同会话并发下发（列间互不依赖）
    let if_descr_oid = crate::core::oids::if_descr();
    let if_name_oid = crate::core::oids::if_name();
    let if_alias_oid = crate::core::oids::if_alias();
    let if_type_oid = crate::core::oids::if_type();
    let if_phys_oid = crate::core::oids::if_phys_address();
    let if_admin_oid = crate::core::oids::if_admin_status();
    let if_oper_oid = crate::core::oids::if_oper_status();
    let if_high_speed_oid = crate::core::oids::if_high_speed();
    let if_speed_oid = crate::core::oids::if_speed();
    let bp_if_oid = crate::core::oids::dot1d_base_port_if_index();
    let pvid_oid = crate::core::oids::dot1q_pvid();
    let vlan_egress_oid = crate::core::oids::dot1q_vlan_static_egress_ports();
    // 基础 IF-MIB 列并发 walk（名称/别名/类型/MAC/状态/速率）
    let (if_descr, if_name, if_alias, if_type, if_phys, if_admin, if_oper, if_high_speed, if_speed) = tokio::join!(
        walk_index_value_map(&client, if_descr_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_name_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_alias_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_type_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_phys_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_admin_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_oper_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(
            &client,
            if_high_speed_oid,
            "log.device.snmp.ports_walk_failed"
        ),
        walk_index_value_map(&client, if_speed_oid, "log.device.snmp.ports_walk_failed")
    );
    // VLAN 相关列单独并发（依赖桥端口映射，不参与端口基础字段组装）
    let (bp_if_raw, pvid, vlan_egress) = tokio::join!(
        walk_index_value_map(&client, bp_if_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, pvid_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(
            &client,
            vlan_egress_oid,
            "log.device.snmp.ports_walk_failed"
        )
    );

    // BRIDGE-MIB 桥端口 → ifIndex（VLAN 采集的映射前提，
    // 非交换设备无桥 MIB，相关字段保持 NULL）
    let bp_to_if: HashMap<u32, u32> = bp_if_raw
        .into_iter()
        .filter_map(|(bp, value)| {
            let if_index = value_as_i32(Some(&value))?;
            u32::try_from(if_index).ok().map(|idx| (bp, idx))
        })
        .collect();

    // Q-BRIDGE-MIB dot1qPvid：桥端口 → 接入 VLAN（PVID）
    let mut pvid_by_if: HashMap<u32, i32> = HashMap::new();
    for (bp, value) in pvid {
        if let (Some(&if_index), Some(vlan)) = (bp_to_if.get(&bp), value_as_i32(Some(&value)))
            && (VLAN_ID_MIN as i32..=VLAN_ID_MAX as i32).contains(&vlan)
        {
            pvid_by_if.insert(if_index, vlan);
        }
    }

    let vlan_members = aggregate_vlan_members(vlan_egress, &bp_to_if);

    let mut ports = Vec::new();
    for (if_index, value) in if_descr {
        // 名称归一（B3）：trim/空串/异常字面量均回落为 ifIndex 字符串
        let name = clean_snmp_text(value.as_str()).unwrap_or_else(|| if_index.to_string());

        let status = derive_port_status(
            value_as_i32(if_admin.get(&if_index)),
            value_as_i32(if_oper.get(&if_index)),
        );
        let speed = derive_port_speed(if_high_speed.get(&if_index), if_speed.get(&if_index));
        // VLAN 成员数 >1 判 trunk，=1 判 access；无 VLAN 表（非交换设备）保持 None
        let port_type = match vlan_members.get(&if_index).map(HashSet::len) {
            Some(count) if count > 1 => Some("trunk".to_string()),
            Some(1) => Some("access".to_string()),
            _ => None,
        };

        ports.push(SnmpPort {
            description: Some(name.clone()),
            name,
            if_index: i32::try_from(if_index).ok(),
            if_name: if_name
                .get(&if_index)
                .and_then(|v| clean_snmp_text(v.as_str())),
            if_alias: if_alias
                .get(&if_index)
                .and_then(|v| clean_snmp_text(v.as_str())),
            if_type: value_as_i32(if_type.get(&if_index)),
            if_phys_address: format_phys_address(if_phys.get(&if_index)),
            port_type,
            vlan_id: pvid_by_if.get(&if_index).copied(),
            status,
            speed,
        });
    }

    debug!("获取接口列表完成: {} 条记录", ports.len());
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_port_status_管理态优先运营态次之() {
        assert_eq!(
            derive_port_status(Some(2), Some(1)).as_deref(),
            Some("admin-down")
        );
        assert_eq!(derive_port_status(Some(1), Some(1)).as_deref(), Some("up"));
        assert_eq!(
            derive_port_status(Some(1), Some(2)).as_deref(),
            Some("down")
        );
        assert_eq!(
            derive_port_status(Some(1), Some(6)).as_deref(),
            Some("down")
        );
        assert_eq!(derive_port_status(Some(1), None), None);
        assert_eq!(derive_port_status(None, Some(1)), None);
    }

    #[test]
    fn format_speed_整千进位为吉比特否则兆比特() {
        assert_eq!(format_speed(0), None);
        assert_eq!(format_speed(1000).as_deref(), Some("1Gbps"));
        assert_eq!(format_speed(10000).as_deref(), Some("10Gbps"));
        assert_eq!(format_speed(2500).as_deref(), Some("2500Mbps"));
    }

    #[test]
    fn derive_port_speed_优先高速表回退速率表() {
        assert_eq!(
            derive_port_speed(Some(&Value::Gauge32(10000)), None).as_deref(),
            Some("10Gbps")
        );
        // ifHighSpeed=0 视为缺失，回退 ifSpeed（bps）
        assert_eq!(
            derive_port_speed(
                Some(&Value::Gauge32(0)),
                Some(&Value::Gauge32(1_000_000_000))
            )
            .as_deref(),
            Some("1Gbps")
        );
        assert_eq!(derive_port_speed(None, None), None);
    }

    #[test]
    fn port_list_members_解析高位在前位图() {
        // 0b1000_0000 → 第 1 位（dot1dBasePort 1）；0b0000_0001 → 第 8 位
        assert_eq!(port_list_members(&[0x80]), vec![1]);
        assert_eq!(port_list_members(&[0x01]), vec![8]);
        assert_eq!(port_list_members(&[0x00]), Vec::<u32>::new());
        // 两字节：第1字节 bit0=port1，第2字节 bit7=port16
        assert_eq!(port_list_members(&[0x80, 0x01]), vec![1, 16]);
    }
}
