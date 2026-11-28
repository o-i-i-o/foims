//! Q-BRIDGE-MIB VLAN 台账采集（dot1qVlanStaticTable）。
//!
//! VLAN 名 / 成员（egress）/ 非标记（untagged）端口位图均以 dot1dBasePort
//! 编码，需经 BRIDGE-MIB `dot1dBasePortIfIndex`（1.3.6.1.2.1.17.1.4.1.2）
//! 映射为 ifIndex 后落库。非交换设备无该表，返回空集不报错。

use std::collections::HashMap;
use std::time::Duration;

use async_snmp::{Client, Value, oid};
use tracing::debug;

use foims_models::VlanRecord;

use super::ports::{port_list_members, value_as_i32};
use crate::collect::walk::{walk_index_value_map, walk_index_value_map_checked};
use crate::core::{
    SnmpError, SnmpParamsLegacy, build_auth, clean_snmp_text, snmp_target, wrap_snmp_error,
};

/// 采集 VLAN 台账（VLAN id / 名称 / 成员与 untagged 端口 ifIndex 列表）。
///
/// 错误仅来自鉴权构造与会话建立、以及 Q-BRIDGE 三列 walk 最终失败；
/// 无 Q-BRIDGE-MIB 的设备三列 walk 以 EndOfMibView 正常终止，返回空集。
/// VLAN id 只保留 1..=4094。
pub async fn get_vlans_via_snmp(params: &SnmpParamsLegacy) -> Result<Vec<VlanRecord>, SnmpError> {
    let addr = snmp_target(&params.ip, params.port);
    let timeout = Duration::from_secs(params.timeout_secs);
    let auth = build_auth(params).map_err(SnmpError::Message)?;
    let client = Client::builder(&addr, auth)
        .construction_timeout(timeout)
        .request_timeout(timeout)
        .retry(params.retry())
        .connect()
        .await
        .map_err(|e| wrap_snmp_error("server.snmp.error.session_create_failed", e))?;

    // BRIDGE-MIB 桥端口 → ifIndex：非交换设备无此表，容错降级为空映射；
    // 交换设备该列为成员位图解析的前提，缺失时成员/untagged 为空集
    let bp_if_raw = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 17, 1, 4, 1, 2),
        "log.device.snmp.vlan_walk_failed",
    )
    .await;
    let bp_to_if: HashMap<u32, u32> = bp_if_raw
        .into_iter()
        .filter_map(|(bp, value)| {
            let if_index = value_as_i32(Some(&value))?;
            u32::try_from(if_index).ok().map(|idx| (bp, idx))
        })
        .collect();

    // 名称/成员/非标记三列为台账主体：walk 最终失败显式报错（400），
    // 避免"采集失败"被静默落库成空台账（与"设备无此表"区分）
    let names_oid = oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 1);
    let egress_oid = oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 2);
    let untagged_oid = oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 4);
    let (names, egress, untagged) = tokio::join!(
        walk_index_value_map_checked(&client, names_oid),
        walk_index_value_map_checked(&client, egress_oid),
        walk_index_value_map_checked(&client, untagged_oid)
    );
    let names = names?;
    let egress = egress?;
    let untagged = untagged?;

    let to_ifindexes = |value: Option<&Value>| -> Vec<u32> {
        value
            .and_then(|v| v.as_bytes())
            .map(|bytes| {
                port_list_members(bytes)
                    .into_iter()
                    .filter_map(|bp| bp_to_if.get(&bp).copied())
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut vlans = Vec::new();
    // 驱动集合取三列索引并集：部分 VLAN 行存在却不返回名称列，只按
    // names 驱动会连它的成员位图一起丢失
    let mut vlan_ids: Vec<u32> = names
        .keys()
        .chain(egress.keys())
        .chain(untagged.keys())
        .copied()
        .collect();
    vlan_ids.sort_unstable();
    vlan_ids.dedup();
    for vlan in vlan_ids {
        let vlan = &vlan;
        if !(1u32..=4094).contains(vlan) {
            continue;
        }
        let name = clean_snmp_text(names.get(vlan).and_then(|v| v.as_str()));
        vlans.push(VlanRecord {
            vlan_id: i32::try_from(*vlan).unwrap_or(0),
            name,
            member_ports: to_ifindexes(egress.get(vlan)),
            untagged_ports: to_ifindexes(untagged.get(vlan)),
        });
    }

    debug!("获取 VLAN 台账完成: {} 条记录", vlans.len());
    // Q-BRIDGE 无数据时回退厂商私有表（华为 L2VLAN → Cisco VTP）：
    // 部分设备不实现 Q-BRIDGE 静态表，只暴露私有 VLAN 表
    if vlans.is_empty() {
        let fallback = vendor_vlans(&client).await;
        if !fallback.is_empty() {
            debug!("VLAN 台账走厂商私有表回退: {} 条记录", fallback.len());
            return Ok(fallback);
        }
    }
    Ok(vlans)
}

/// 厂商私有 VLAN 表回退：华为 HUAWEI-L2VLAN-MIB → Cisco CISCO-VTP-MIB。
///
/// 两表索引尾弧均为 VLAN id（Cisco VTP 索引为 domain.vlan 两弧，尾弧取
/// vlan），仅补 VLAN id/名称；成员/非标记端口维持空集（私有表无统一的
/// dot1dBasePort 位图语义）。
async fn vendor_vlans(client: &Client) -> Vec<VlanRecord> {
    // 华为：hwL2VlanDescr（1.3.6.1.4.1.2011.5.25.42.3.1.1.1.1.2）
    let huawei = walk_index_value_map(
        client,
        oid!(1, 3, 6, 1, 4, 1, 2011, 5, 25, 42, 3, 1, 1, 1, 1, 2),
        "log.device.snmp.vlan_walk_failed",
    )
    .await;
    let records = vlan_records_from_names(&huawei);
    if !records.is_empty() {
        return records;
    }
    // Cisco VTP：vtpVlanName（1.3.6.1.4.1.9.9.46.1.3.1.1.4）
    let vtp = walk_index_value_map(
        client,
        oid!(1, 3, 6, 1, 4, 1, 9, 9, 46, 1, 3, 1, 1, 4),
        "log.device.snmp.vlan_walk_failed",
    )
    .await;
    vlan_records_from_names(&vtp)
}

/// 由「VLAN id → 名称」映射构造台账（仅保留 1..=4094，按 id 升序）。
fn vlan_records_from_names(names: &HashMap<u32, Value>) -> Vec<VlanRecord> {
    let mut out: Vec<VlanRecord> = names
        .iter()
        .filter_map(|(&vlan, value)| {
            if !(1u32..=4094).contains(&vlan) {
                return None;
            }
            Some(VlanRecord {
                vlan_id: i32::try_from(vlan).ok()?,
                name: clean_snmp_text(value.as_str()),
                member_ports: Vec::new(),
                untagged_ports: Vec::new(),
            })
        })
        .collect();
    out.sort_unstable_by_key(|r| r.vlan_id);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 厂商vlan名称映射_过滤越界并排序() {
        let mut names = HashMap::new();
        names.insert(10u32, Value::OctetString(b"  VLAN10  ".to_vec().into()));
        names.insert(5, Value::OctetString(b"v5".to_vec().into()));
        names.insert(4095, Value::OctetString(b"invalid".to_vec().into()));
        let records = vlan_records_from_names(&names);
        assert_eq!(
            records.iter().map(|r| r.vlan_id).collect::<Vec<_>>(),
            vec![5, 10]
        );
        assert_eq!(records[1].name.as_deref(), Some("VLAN10"));
        assert!(records[0].member_ports.is_empty());
    }
}
