//! 上一轮数据库邻居行与本轮采集条目的事件差异比较。

use std::collections::{HashMap, HashSet};

use foims_models::NeighborEntry;

use crate::events::ObsEvent;

/// 邻居同步阶段：首轮只建立基线，后续才判定未知设备、新增、移除与冲突。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeighborDiffMode {
    InitialBaseline,
    Incremental,
}

/// 事件比较键：IP 统一为标准文本，MAC 去除分隔符并大写，避免同一地址的
/// IPv6 展开/压缩或 MAC 书写差异被当成增删。
fn neighbor_pair(ip: &str, mac: &str) -> (String, String) {
    let ip = ip
        .parse::<std::net::IpAddr>()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| ip.trim().to_string());
    (ip, foims_common::net::normalize_mac(mac))
}

/// 比对上一轮与本轮邻居条目，产出新增/移除/冲突/未知设备观测事件（纯函数）。
///
/// - `old`：设备现有 snmp_neighbor_entries 行（`(ip_host, mac)` 列表）；
/// - `new`：本轮 SNMP 采集条目；
/// - `known_macs`：已登记设备网口 MAC（[`foims_common::net::normalize_mac`] 归一集，
///   MAC 为物理实体、IP 为虚拟实体：未知与否按 MAC 判定，不看不登记的 IP）；
/// - `mode`：[`NeighborDiffMode::InitialBaseline`] 仅逐条落 `neighbor_added`
///   （severity=info），不发未知设备/冲突事件，避免首次全量同步造成通知风暴。
pub fn diff_neighbor_entries(
    old: &[(String, String)],
    new: &[NeighborEntry],
    known_macs: &HashSet<String>,
    mode: NeighborDiffMode,
) -> Vec<ObsEvent> {
    use foims_models::{
        SNMP_EVENT_NEIGHBOR_ADDED, SNMP_EVENT_NEIGHBOR_CONFLICT, SNMP_EVENT_NEIGHBOR_REMOVED,
        SNMP_EVENT_UNKNOWN_DEVICE, SNMP_SEVERITY_INFO, SNMP_SEVERITY_WARNING,
    };

    let mut events = Vec::new();

    // 基线只建立观测面、不判定接入合法性，故未知 MAC 也按 neighbor_added 落表
    if mode == NeighborDiffMode::InitialBaseline {
        for entry in new {
            events.push(ObsEvent::new(
                SNMP_EVENT_NEIGHBOR_ADDED,
                entry.interface.clone(),
                SNMP_SEVERITY_INFO,
                serde_json::json!({ "ip": entry.ip_address, "mac": entry.mac_address }),
            ));
        }
        return events;
    }

    // 存储唯一键是 (device_id, ip, mac)，事件 diff 必须按同一粒度比较。
    // 只按 IP 建单值映射会漏掉同 IP 多 MAC 中某个 MAC 的新增/移除。
    let old_pairs: HashSet<(String, String)> =
        old.iter().map(|(ip, mac)| neighbor_pair(ip, mac)).collect();
    let new_pairs: HashSet<(String, String)> = new
        .iter()
        .map(|entry| neighbor_pair(&entry.ip_address, &entry.mac_address))
        .collect();

    // 应管尽管：未登记设备接入才报未知，已登记 MAC 的漂移 IP 归 neighbor_added，
    // 其 MAC 移动由拉取侧 IP 变更检测覆盖。
    // 同一新增 MAC 多 IP 时仅按首个条目产出一条事件，避免风暴（冲突另有专门事件）
    let mut handled_new_macs: HashSet<String> = HashSet::new();
    for entry in new {
        let (ip_norm, mac_norm) = neighbor_pair(&entry.ip_address, &entry.mac_address);
        if old_pairs.contains(&(ip_norm, mac_norm.clone()))
            || !handled_new_macs.insert(mac_norm.clone())
        {
            continue;
        }
        if known_macs.contains(&mac_norm) {
            events.push(ObsEvent::new(
                SNMP_EVENT_NEIGHBOR_ADDED,
                entry.interface.clone(),
                SNMP_SEVERITY_INFO,
                serde_json::json!({ "ip": entry.ip_address, "mac": entry.mac_address }),
            ));
        } else {
            events.push(ObsEvent::new(
                SNMP_EVENT_UNKNOWN_DEVICE,
                entry.interface.clone(),
                SNMP_SEVERITY_WARNING,
                serde_json::json!({
                    "ip": entry.ip_address,
                    "mac": entry.mac_address,
                    "vlan_id": entry.vlan_id,
                }),
            ));
        }
    }

    for (ip, mac) in old {
        let pair = neighbor_pair(ip, mac);
        if !new_pairs.contains(&pair) {
            events.push(ObsEvent::new(
                SNMP_EVENT_NEIGHBOR_REMOVED,
                None,
                SNMP_SEVERITY_INFO,
                serde_json::json!({ "ip": ip, "mac": mac }),
            ));
        }
    }

    // 冲突：同一 IP 本轮学到多个不同 MAC（MAC 列表排序去重，保证事件确定性）
    let mut macs_by_ip: HashMap<&str, Vec<&str>> = HashMap::new();
    for entry in new {
        macs_by_ip
            .entry(entry.ip_address.as_str())
            .or_default()
            .push(entry.mac_address.as_str());
    }
    for (ip, mut macs) in macs_by_ip {
        macs.sort_unstable();
        macs.dedup();
        if macs.len() > 1 {
            events.push(ObsEvent::new(
                SNMP_EVENT_NEIGHBOR_CONFLICT,
                None,
                SNMP_SEVERITY_WARNING,
                serde_json::json!({ "ip": ip, "macs": macs }),
            ));
        }
    }

    events
}
