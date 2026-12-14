//! Q-BRIDGE/BRIDGE FDB 转发表采集、去重、上限与 VLAN 推导。

use std::collections::{HashMap, HashSet};

use async_snmp::Client;
use tracing::debug;

use foims_common::log_warn;
use foims_models::FdbObservation;

use super::oid::{
    parse_bridge_fdb_instance, parse_fdb_status, parse_qbridge_fdb_instance, walk_vlan_fdb_map,
};
use crate::collect::walk::{walk_index_value_map, walk_varbinds};

/// FDB 单轮条数上限；超限结果不完整，调用方不得清理旧快照。
pub(crate) const FDB_MAX_ENTRIES: usize = 50_000;

/// FDB walk 产出：MAC → 原始观测列表 + 完整性标记。
pub(crate) struct FdbWalkOutcome {
    pub map: HashMap<String, Vec<FdbObservation>>,
    /// 超过 [`FDB_MAX_ENTRIES`]：本轮结果不完整，不得清理旧快照
    pub truncated: bool,
    /// FDB 端口表 walk 失败：本轮无可用观测，归属降级 ARP/NDP
    pub failed: bool,
}

/// 采集 FDB 转发表：Q-BRIDGE 优先（dot1qTpFdbPort + Status + VlanFdbId
/// 加 dot1dBasePortIfIndex），缺失或失败时回退 BRIDGE（dot1dTpFdbPort 加
/// Status，vlan_id=0）。
///
/// 容错口径：Q-BRIDGE 与 BRIDGE 端口表均失败才置 `failed`；Status/桥端口
/// 映射表失败降级为 `learned`/`if_index=0`，不阻断邻居采集。超
/// [`FDB_MAX_ENTRIES`] 停止收集并置 `truncated`。
/// FDB 采集收集器：去重 + 单轮上限截断。
struct FdbCollector {
    /// 去重键：(mac, vlan, bridge_port, if_index, status)
    seen: HashSet<(String, i32, i32, i32, String)>,
    observations: Vec<FdbObservation>,
    /// 达到 [`FDB_MAX_ENTRIES`] 后为 true，本轮结果不完整
    truncated: bool,
}

impl FdbCollector {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
            observations: Vec::new(),
            truncated: false,
        }
    }

    fn push(
        &mut self,
        mac: String,
        vlan_id: i32,
        bridge_port: Option<i32>,
        if_index: i32,
        status: String,
    ) {
        let key = (
            mac.clone(),
            vlan_id,
            bridge_port.unwrap_or(0),
            if_index,
            status.clone(),
        );
        if !self.seen.insert(key) {
            return;
        }
        if self.observations.len() >= FDB_MAX_ENTRIES {
            self.truncated = true;
            return;
        }
        self.observations.push(FdbObservation {
            mac_address: mac,
            vlan_id,
            bridge_port,
            if_index,
            fdb_status: status,
        });
    }

    /// 按 MAC 聚合为归属决策用的映射。
    fn into_map(self) -> HashMap<String, Vec<FdbObservation>> {
        let mut map: HashMap<String, Vec<FdbObservation>> = HashMap::new();
        for row in self.observations {
            map.entry(row.mac_address.clone()).or_default().push(row);
        }
        map
    }
}

pub(crate) async fn walk_fdb_map(client: &Client) -> FdbWalkOutcome {
    let fdb_to_vlan = walk_vlan_fdb_map(client).await;
    let base_port_if_index = walk_index_value_map(
        client,
        crate::core::oids::dot1d_base_port_if_index(),
        "log.device.snmp.fdb_port_map_walk_failed",
    )
    .await;

    let mut collector = FdbCollector::new();

    // 桥端口 → ifIndex（dot1dBasePortIfIndex，BRIDGE/Q-BRIDGE 端口编号共用）；
    // 失败降级为 if_index=0（未映射），归属决策自动排除该条
    let map_if_index = |bridge_port: Option<i32>| -> i32 {
        bridge_port
            .and_then(|p| u32::try_from(p).ok())
            .and_then(|p| base_port_if_index.get(&p).cloned())
            .and_then(|v| v.as_u32())
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0)
    };

    // Q-BRIDGE 优先；端口表 walk 失败时回退 BRIDGE
    let qbridge = match walk_varbinds(client, &crate::core::oids::dot1q_tp_fdb_port()).await {
        Ok(varbinds) => Some(varbinds),
        Err(e) => {
            log_warn!("log.device.snmp.fdb_walk_failed", error = e.log_detail());
            None
        }
    };

    if let Some(varbinds) = qbridge {
        // Status 列与 Port 列同实例索引：失败降级为 learned（设备缺失该列
        // 时 learned 是主流状态），不阻断本轮 FDB
        let status_map: HashMap<(u32, String), u32> =
            match walk_varbinds(client, &crate::core::oids::dot1q_tp_fdb_status()).await {
                Ok(varbinds) => varbinds
                    .into_iter()
                    .filter_map(|vb| {
                        let value = vb.value.as_u32()?;
                        parse_qbridge_fdb_instance(vb.oid.arcs()).map(|key| (key, value))
                    })
                    .collect(),
                Err(_) => HashMap::new(),
            };

        for vb in varbinds {
            let Some((fdb_id, mac)) = parse_qbridge_fdb_instance(vb.oid.arcs()) else {
                continue;
            };
            let bridge_port = vb.value.as_u32().map(|p| p as i32);
            let status = status_map
                .get(&(fdb_id, mac.clone()))
                .map(|&code| parse_fdb_status(code))
                .unwrap_or("learned")
                .to_string();
            // FdbId 与 VLAN id 只有映射表能证实；映射缺失时 vlan_id=0，
            // 不得把内部 FDB 编号猜成 VLAN
            let vlan_id = fdb_to_vlan.get(&fdb_id).copied().unwrap_or(0);
            let if_index = map_if_index(bridge_port);
            collector.push(mac, vlan_id, bridge_port, if_index, status);
        }
        debug!("获取Q-BRIDGE FDB: {} 条", collector.observations.len());
    } else {
        // BRIDGE 回退：dot1dTpFdbPort 实例索引为 MAC，无 VLAN 维度（vlan_id=0）
        let varbinds = match walk_varbinds(client, &crate::core::oids::dot1d_tp_fdb_port()).await {
            Ok(varbinds) => varbinds,
            Err(e) => {
                log_warn!("log.device.snmp.fdb_walk_failed", error = e.log_detail());
                return FdbWalkOutcome {
                    map: HashMap::new(),
                    truncated: false,
                    failed: true,
                };
            }
        };

        let status_map: HashMap<String, u32> =
            match walk_varbinds(client, &crate::core::oids::dot1d_tp_fdb_status()).await {
                Ok(varbinds) => varbinds
                    .into_iter()
                    .filter_map(|vb| {
                        let value = vb.value.as_u32()?;
                        parse_bridge_fdb_instance(vb.oid.arcs()).map(|mac| (mac, value))
                    })
                    .collect(),
                Err(_) => HashMap::new(),
            };

        for vb in varbinds {
            let Some(mac) = parse_bridge_fdb_instance(vb.oid.arcs()) else {
                continue;
            };
            let bridge_port = vb.value.as_u32().map(|p| p as i32);
            let status = status_map
                .get(&mac)
                .map(|&code| parse_fdb_status(code))
                .unwrap_or("learned")
                .to_string();
            let if_index = map_if_index(bridge_port);
            collector.push(mac, 0, bridge_port, if_index, status);
        }
        debug!("获取BRIDGE FDB: {} 条", collector.observations.len());
    }

    FdbWalkOutcome {
        truncated: collector.truncated,
        map: collector.into_map(),
        failed: false,
    }
}

/// FDB 观测推导邻居 VLAN：优先 learned 项中已证实的非零 VLAN。
pub(crate) fn fdb_vlan_for_mac(
    map: &HashMap<String, Vec<FdbObservation>>,
    mac: &str,
) -> Option<i32> {
    let rows = map.get(mac)?;
    rows.iter()
        .find(|row| row.vlan_id > 0)
        .map(|row| row.vlan_id)
}
