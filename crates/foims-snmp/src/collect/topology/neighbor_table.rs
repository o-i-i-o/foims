//! 邻居表纯采集（IPv4 ARP arpEntries + IPv6 NDP ipNetToPhysical 双表
//! + FDB 转发表 Q-BRIDGE/BRIDGE 双路）。
//!
//! 采集返回结构化条目（邻居条目 + FDB 原始观测），snmp_neighbor_entries/
//! snmp_fdb_entries 落库 SQL 与本机学习口归属决策留在资源域调用方。

use std::collections::{HashMap, HashSet};

use async_snmp::{Client, oid};
use tracing::debug;

use foims_common::log_warn;
use foims_models::{FdbObservation, NeighborCollectResult, NeighborEntry};

use crate::collect::walk::{WalkError, walk_index_value_map, walk_varbinds};
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};
use crate::events::ObsEvent;

/// FDB 单轮采集条数上限：交换机核心 FDB 可达数万条，超限说明本轮结果
/// 不完整（walk 中途预算截断或表异常膨胀），调用方不得据此清理旧快照。
pub(crate) const FDB_MAX_ENTRIES: usize = 50_000;

/// dot1qTpFdbStatus/dot1dTpFdbStatus 枚举值 → 状态文本（两表枚举一致）。
fn parse_fdb_status(code: u32) -> &'static str {
    match code {
        1 => "unknown",
        2 => "invalid",
        3 => "learned",
        4 => "self",
        5 => "mgmt",
        _ => "unknown",
    }
}

/// 接口名是否为三层虚拟接口（Vlanif/SVI/BVI 等）。
///
/// FDB 学习口是二层桥端口，归属决策中候选端口若映射到三层虚拟接口
/// 说明映射不可信，应排除。
pub fn is_l3_virtual_interface(iface: &str) -> bool {
    parse_vlan_from_interface(iface).is_some()
}

/// 解析 Q-BRIDGE dot1qTpFdbPort/Status 行 OID 实例：返回 (FdbId, MAC)。
///
/// RFC 4363 的标准实例索引为 `(dot1qFdbId, dot1qTpFdbAddress)`，即
/// 13 个表前缀弧 + 1 个 FdbId 弧 + 6 个 MAC 弧（共 20 弧）。
/// 早期审计注释提到部分实现会在 FdbId 后多带一个 VLAN 弧，这里额外
/// 兼容该 21 弧形态；两种形态的 MAC 都取末 6 弧，FdbId 位置不变。
fn parse_qbridge_fdb_instance(oid_parts: &[u32]) -> Option<(u32, String)> {
    const BASE_LEN: usize = 13;
    let n = oid_parts.len();
    if n != BASE_LEN + 7 && n != BASE_LEN + 8 {
        return None;
    }
    Some((oid_parts[BASE_LEN], mac_from_arcs(&oid_parts[n - 6..])))
}

/// 解析 BRIDGE dot1dTpFdbPort/Status 行 OID 实例：返回 MAC。
///
/// 实例索引为 MAC 的 6 个子弧，无 VLAN/FdbId 维度。
fn parse_bridge_fdb_instance(oid_parts: &[u32]) -> Option<String> {
    if oid_parts.len() < 6 {
        return None;
    }
    let n = oid_parts.len();
    Some(mac_from_arcs(&oid_parts[n - 6..]))
}

/// 末 6 弧格式化为冒号分隔大写 MAC。
fn mac_from_arcs(arcs: &[u32]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        arcs[0], arcs[1], arcs[2], arcs[3], arcs[4], arcs[5]
    )
}

fn parse_vlan_from_interface(iface: &str) -> Option<i32> {
    let iface_lower = iface.to_lowercase();
    let prefixes = [
        "vlan-interface",
        "vlanif",
        "vlan",
        "ve",
        "bvi",
        "irb",
        "svi",
    ];
    for prefix in prefixes {
        if let Some(rest) = iface_lower.strip_prefix(prefix)
            && let Ok(vlan) = rest.parse::<i32>()
        {
            return Some(vlan);
        }
    }
    None
}

async fn walk_if_name_map(client: &Client) -> HashMap<u32, String> {
    let map: HashMap<u32, String> = walk_index_value_map(
        client,
        crate::core::oids::if_name(),
        "log.device.snmp.if_name_walk_failed",
    )
    .await
    .into_iter()
    .filter_map(|(if_index, value)| clean_snmp_text(value.as_str()).map(|name| (if_index, name)))
    .collect();

    debug!("获取接口名称映射: {} 条", map.len());
    map
}

/// Q-BRIDGE dot1qVlanFdbId（1.3.6.1.2.1.17.7.1.4.2.1.3）：
/// 返回 FdbId → VLAN id。dot1qTpFdbPort 的首索引是 FdbId 而非 VLAN id，
/// 多数实现两者恰好相等但无规范保证，须经本表映射。
async fn walk_vlan_fdb_map(client: &Client) -> HashMap<u32, i32> {
    // 该表实例尾弧为 VLAN id，值为 FdbId：walk 后反转成 FdbId → VLAN
    walk_index_value_map(
        client,
        crate::core::oids::dot1q_vlan_fdb_id(),
        "log.device.snmp.vlan_walk_failed",
    )
    .await
    .into_iter()
    .filter_map(|(vlan_id, value)| {
        if !(super::vlan::VLAN_ID_MIN..=super::vlan::VLAN_ID_MAX).contains(&vlan_id) {
            return None;
        }
        let vlan_id = i32::try_from(vlan_id).ok()?;
        value.as_u32().map(|fdb_id| (fdb_id, vlan_id))
    })
    .collect()
}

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
fn parse_ipnet_to_physical_index(oid_parts: &[u32]) -> Option<(u32, String)> {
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
/// - `baseline`：设备此前无任何条目（首轮同步）为 true——仅逐条落 `neighbor_added`
///   （severity=info），不发未知设备/冲突事件，避免首次全量同步造成通知风暴。
pub fn diff_neighbor_entries(
    old: &[(String, String)],
    new: &[NeighborEntry],
    known_macs: &HashSet<String>,
    baseline: bool,
) -> Vec<ObsEvent> {
    use foims_models::{
        SNMP_EVENT_NEIGHBOR_ADDED, SNMP_EVENT_NEIGHBOR_CONFLICT, SNMP_EVENT_NEIGHBOR_REMOVED,
        SNMP_EVENT_UNKNOWN_DEVICE, SNMP_SEVERITY_INFO, SNMP_SEVERITY_WARNING,
    };

    let mut events = Vec::new();

    // 基线只建立观测面、不判定接入合法性，故未知 MAC 也按 neighbor_added 落表
    if baseline {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let (if_index, ip) = parse_ipnet_to_physical_index(&oid)
            .unwrap_or_else(|| panic!("IPv6 邻居 OID 应解析成功"));
        assert_eq!(if_index, 3);
        assert_eq!(ip, "fe80::1");
    }

    #[test]
    fn test_parse_neighbor_index_ipv6z_with_zone() {
        // 实测华为 VRP 的 IPv6 邻居行：addrType=4（ipv6z）、addrLen=20，
        // 前 16 字节 fe80::a:1，末尾 4 字节 zone（此处等于 ifIndex=18）
        let oid: Vec<u32> = vec![
            1, 3, 6, 1, 2, 1, 4, 35, 1, 4, 18, 4, 20, 254, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            10, 0, 1, 0, 0, 0, 18,
        ];
        let (if_index, ip) = parse_ipnet_to_physical_index(&oid)
            .unwrap_or_else(|| panic!("IPv6z 邻居 OID 应解析成功"));
        assert_eq!(if_index, 18);
        assert_eq!(ip, "fe80::a:1");
    }

    #[test]
    fn test_parse_neighbor_index_ipv4z_with_zone() {
        // ipv4z：前 4 字节 10.0.0.6，末尾 4 字节 zone
        let oid = neighbor_oid(2, 3, &[10, 0, 0, 6, 0, 0, 0, 2]);
        let (if_index, ip) = parse_ipnet_to_physical_index(&oid)
            .unwrap_or_else(|| panic!("IPv4z 邻居 OID 应解析成功"));
        assert_eq!(if_index, 2);
        assert_eq!(ip, "10.0.0.6");
    }

    #[test]
    fn test_parse_neighbor_index_ipv4() {
        // 同表也携带 IPv4 行（ifIndex=2, addrType=1, addrLen=4）
        let oid = neighbor_oid(2, 1, &[10, 0, 0, 6]);
        let (if_index, ip) = parse_ipnet_to_physical_index(&oid)
            .unwrap_or_else(|| panic!("IPv4 邻居 OID 应解析成功"));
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
        let events = diff_neighbor_entries(&[], &new, &known, true);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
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
        let events = diff_neighbor_entries(&old, &new, &known, false);
        assert!(
            events
                .iter()
                .any(|e| e.event_type == "neighbor_conflict" && e.severity == "warning"),
            "应检出同 IP 多 MAC 冲突"
        );
    }
}
