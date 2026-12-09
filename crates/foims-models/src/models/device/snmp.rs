//! SNMP/IPMI 探测请求、MIB 对照、邻居（ARP/NDP）与 LLDP 观测及观测行模型。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// SNMP 实时拉取的端口（未落库的原始数据，字段与统一网口模型对齐）
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct SnmpPort {
    /// 端口标识（如 xg1/0/0/1、GigabitEthernet1/0/1）
    pub name: String,
    /// IF-MIB ifIndex（稳定键）
    pub if_index: Option<i32>,
    /// IF-MIB ifName（设备真实接口名）
    pub if_name: Option<String>,
    /// IF-MIB ifAlias（接口描述）
    pub if_alias: Option<String>,
    /// IANA ifType
    pub if_type: Option<i32>,
    /// IF-MIB ifPhysAddress（设备自身接口 MAC，已归一为 AA:BB:...）
    pub if_phys_address: Option<String>,
    pub port_type: Option<String>,
    pub vlan_id: Option<i32>,
    /// 端口状态（up/down/admin-down）
    pub status: Option<String>,
    /// 端口速率文本（如 1Gbps/2500Mbps）
    pub speed: Option<String>,
    /// 最近一次链路状态变化时刻（ifLastChange + sysUpTime 换算，F6；
    /// 设备未提供或回绕期无法换算时为 None）
    pub last_change_at: Option<DateTime<Utc>>,
    pub description: Option<String>,
}

/// IP-MIB 采集到的设备自身接口地址（未落库）
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct SnmpIpEntry {
    pub if_index: i32,
    pub ip_address: String,
    /// 地址族：4 或 6
    pub ip_version: i16,
}

/// 端口同步结果：接口台账 + 各类计数（前端可只消费 message）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct PortSyncResult {
    pub interfaces: Vec<crate::DeviceInterface>,
    pub saved: usize,
    pub updated: usize,
    pub removed: usize,
    pub ips_saved: usize,
    pub ips_conflict: usize,
    pub ips_skipped_no_subnet: usize,
    pub mgmt_renamed: bool,
    pub mgmt_rename_skipped: bool,
    pub mgmt_ip_not_found: bool,
}

/// SNMP 连通性测试：device_id 为 Some 时读取该设备已存配置、本请求字段逐项覆盖
///（可临时改地址/凭据）；device_id 为 None 时用原始字段直连（version 缺省 v2c、port 缺省 161）
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpTestRequest {
    pub device_id: Option<Uuid>,
    pub ip_address: Option<String>,
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
}

/// IPMI 连通性测试：device_id 为 Some 时读取该设备已存配置、本请求字段逐项覆盖
///（可临时改地址/凭据）；device_id 为 None 时用原始字段直连（auth_algo 缺省 sha256）。
/// 会话端口固定 623（ruipmi 约束），端口不可临时覆盖。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct IpmiTestRequest {
    pub device_id: Option<Uuid>,
    pub ip_address: Option<String>,
    pub ipmi_username: Option<String>,
    pub ipmi_password: Option<String>,
    /// IPMI 认证算法白名单：sha1/sha256
    pub ipmi_auth_algo: Option<String>,
}

/// 主机监控调试：一次性 SNMP GET/WALK 探测（手动输入目标 + 凭据，不依赖设备库）。
/// 目标地址受 SSRF 约束（与 test-snmp 同口径），凭据字段缺省按匿名 v2c community 处理。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpDebugRequest {
    /// 目标主机名或 IP（主机名先解析为 IP 再走 SSRF 校验）
    pub target: String,
    /// 操作：`get`（对 oids 逐个 GET）| `walk`（对首个基 OID bulk 遍历）
    pub op: String,
    /// 目标 OID 列表（get 可多值；walk 仅用首个作基 OID）
    pub oids: Vec<String>,
    /// SNMP 版本白名单：v1/v2c/v3（缺省 v2c）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    /// SNMP 端口（缺省 161）
    pub snmp_port: Option<i32>,
}

/// SNMP 调试结果行：`oid` 为响应变量绑定的原始点分文本，`name` 命中内置
/// MIB 对照表时填符号名（否则空串），`value_type` 为 SNMP 类型，`value` 为可读文本。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpDebugRow {
    pub oid: String,
    pub name: String,
    pub value_type: String,
    pub value: String,
}

/// MIB 名称/OID 双向对照查询请求（纯静态表，不入库、不触网）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct MibQueryRequest {
    /// OID（点分，可带或不带前导点）或名称/缩写关键字（大小写不敏感子串匹配）
    pub query: String,
}

/// MIB 对照条目。
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct MibEntry {
    pub oid: String,
    pub name: String,
    pub description: String,
}

// ── STP 运行态（BRIDGE-MIB，F1）──

/// STP 桥级标量观测（dot1dStp 组标量，未落库）。
///
/// `designated_root` 为解析后的根桥 ID 文本（`优先级.MAC`）；标量读取
/// 失败时整个观测为 None（非网桥设备的正常表现，不算采集失败）。
#[derive(Debug, Clone)]
pub struct StpBridgeObservation {
    /// dot1dStpPriority（桥优先级）
    pub priority: u32,
    /// dot1dStpDesignatedRoot（根桥 ID 文本）
    pub designated_root: String,
    /// dot1dStpRootCost（到根桥路径开销）
    pub root_cost: u64,
    /// dot1dStpRootPort（根端口桥编号，0 = 本机即根桥）
    pub root_port: u32,
    /// dot1dStpTopChanges（拓扑变更计数）
    pub top_changes: u64,
    /// dot1dStpTimeSinceTopologyChange 换算秒
    pub time_since_top_change_secs: u64,
}

/// STP 端口观测（dot1dStpPortTable 行，未落库）。
#[derive(Debug, Clone)]
pub struct StpPortObservation {
    /// dot1dStpPort（桥端口编号）
    pub bridge_port: u32,
    /// 经 dot1dBasePortIfIndex 映射的 ifIndex；0 = 未映射
    pub if_index: i32,
    /// dot1dStpPortState 文本（disabled/listening/learning/forwarding/blocking/broken）
    pub state: String,
    /// dot1dStpPortEnable 文本（enabled/disabled/unknown）
    pub enable: String,
    /// dot1dStpPortPathCost
    pub path_cost: u64,
    /// dot1dStpPortDesignatedRoot（指定根桥 ID 文本）
    pub designated_root: String,
    /// dot1dStpPortDesignatedBridge（指定桥 ID 文本）
    pub designated_bridge: String,
    /// dot1dStpPortDesignatedPort（指定端口，2 字节八位串十六进制文本）
    pub designated_port: String,
    /// dot1dStpPortForwardTransitions
    pub forward_transitions: u64,
}

/// 单设备 STP 快照：桥标量（可缺失）+ 端口表。
///
/// `bridge` 为 None 且 `ports` 为空 = 设备不支持 STP / 非网桥（正常空结果，
/// 调用方跳过落库，不记失败）。
#[derive(Debug, Default)]
pub struct StpSnapshot {
    pub bridge: Option<StpBridgeObservation>,
    pub ports: Vec<StpPortObservation>,
}

/// device_stp_bridge 表行模型：STP 桥级运行态快照。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceStpBridge {
    pub device_id: Uuid,
    pub bridge_priority: Option<i64>,
    pub designated_root: Option<String>,
    pub root_cost: Option<i64>,
    /// 根端口桥编号（0 = 本机即根桥）
    pub root_port: Option<i64>,
    pub top_changes: Option<i64>,
    /// 距上次拓扑变更秒数
    pub time_since_top_change_secs: Option<i64>,
    pub collected_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// device_stp_ports 表行模型：STP 端口运行态快照，唯一键 (device_id, if_index)。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceStpPort {
    pub id: Uuid,
    pub device_id: Uuid,
    pub if_index: i32,
    /// 桥端口编号（dot1dStpPort）
    pub bridge_port: Option<i32>,
    /// 端口状态：disabled/listening/learning/forwarding/blocking/broken
    pub state: Option<String>,
    /// 端口使能：enabled/disabled
    pub enable: Option<String>,
    pub path_cost: Option<i64>,
    pub designated_root: Option<String>,
    pub designated_bridge: Option<String>,
    pub designated_port: Option<String>,
    pub forward_transitions: Option<i64>,
    /// 接口名（读库联查 device_interfaces 补充）
    pub if_name: Option<String>,
    pub collected_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// GET 设备 STP 响应：桥标量 + 端口表（非网桥设备两字段均为空）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DeviceStpView {
    pub bridge: Option<DeviceStpBridge>,
    pub ports: Vec<DeviceStpPort>,
}

// ── EtherLike 链路质量（F2）──

/// device_interface_quality 表行模型：以太网链路质量快照（EtherLike-MIB
/// dot3StatsTable 计数器 + 双工状态），唯一键 (device_id, if_index)。
///
/// 错误类计数器存原始累计值；`errors_delta`/`collisions_delta` 为最近两次
/// 快照间的增量（回绕/清零防护后为 NULL 表示本轮增量不可信）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceInterfaceQuality {
    pub id: Uuid,
    pub device_id: Uuid,
    pub if_index: i32,
    /// 接口名（LEFT JOIN device_interfaces）
    pub if_name: Option<String>,
    /// 双工状态：half/full/unknown
    pub duplex_status: Option<String>,
    pub alignment_errors: i64,
    pub fcs_errors: i64,
    pub single_collisions: i64,
    pub multiple_collisions: i64,
    pub late_collisions: i64,
    pub excessive_collisions: i64,
    pub carrier_sense_errors: i64,
    pub frame_too_longs: i64,
    pub internal_mac_rx_errors: i64,
    pub symbol_errors: i64,
    /// 本轮错误类合计增量（不可信为 NULL）
    pub errors_delta: Option<i64>,
    /// 本轮冲突类合计增量（不可信为 NULL）
    pub collisions_delta: Option<i64>,
    /// 上一轮快照时间（首轮为 NULL，不出增量）
    pub prev_collected_at: Option<DateTime<Utc>>,
    pub collected_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// dot3StatsTable 单行采集样本（未落库）。
#[derive(Debug, Clone)]
pub struct EtherlikeSample {
    pub if_index: i32,
    /// 双工状态原始值（1 unknown / 2 half / 3 full）；缺失为 None
    pub duplex_raw: Option<u32>,
    /// 错误类列按固定顺序累计值：alignment/fcs/carrier_sense/frame_too_long/internal_rx/symbol
    pub errors: [u64; 6],
    /// 冲突类列累计值：single/multiple/late/excessive
    pub collisions: [u64; 4],
}

// ── SNMP 轮询健康（F3）──

/// device_snmp_status 表行模型：设备 SNMP 轮询健康状态（趋势轮询路径维护）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceSnmpStatus {
    pub device_id: Uuid,
    pub last_poll_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    /// 最近一轮失败原因（成功轮清空）
    pub last_error: Option<String>,
    pub consecutive_failures: i32,
    /// 最近一次成功轮的响应时延（建会话到系统组读取完成，毫秒）
    pub rtt_ms: Option<i32>,
    /// 设备时间偏差（秒，hrSystemDate − 服务器时间；不可解析/未采集为 NULL，
    /// F5 首版不做 NTP 状态，仅以 hrSystemDate 可解析性为前提）
    pub time_offset_secs: Option<i32>,
    /// 是否参与轮询（人工禁用主机后置 false）
    pub poll_enabled: bool,
    /// 采集覆盖范围（JSONB，当前为趋势轮询的段清单；前端不消费，
    /// ts 覆盖为 unknown 避免递归 JsonValue 引发 vue-tsc 深度实例化）
    #[ts(type = "unknown")]
    pub collect_flags: Option<serde_json::Value>,
    pub updated_at: DateTime<Utc>,
}

/// 设备 SNMP 可用率聚合（device_snmp_poll_daily 按日计数求和）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DeviceSnmpAvailability {
    pub planned_24h: i64,
    pub success_24h: i64,
    pub planned_7d: i64,
    pub success_7d: i64,
    /// 24h 可用率（0-100，无计划轮次为 None）
    pub availability_24h: Option<f64>,
    /// 7d 可用率（0-100，无计划轮次为 None）
    pub availability_7d: Option<f64>,
}

/// GET 设备 SNMP 健康响应：状态行 + 24h/7d 可用率聚合。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DeviceSnmpHealth {
    pub status: DeviceSnmpStatus,
    pub availability: DeviceSnmpAvailability,
}

/// 邻居表实时观测原始条目（IPv4 ARP / IPv6 NDP，不落库，供轮询比对与拉取回显）
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NeighborEntry {
    pub ip_address: String,
    pub mac_address: String,
    pub interface: Option<String>,
    /// 观测实例的 ifIndex（ARP/NDP 表索引，降级归属用）
    pub if_index: Option<i32>,
    pub vlan_id: Option<i32>,
}

/// LLDP 邻居实时观测原始条目（不落库，供轮询比对与拉取回显）。
///
/// `rem_index` 为 lldpRemTable 的 lldpRemIndex：同一本地端口可挂多个邻居
/// （共享介质/级联），仅按 local_port 去重会把同端口第二个邻居丢弃（E10）。
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LldpNeighbor {
    pub local_port: String,
    /// lldpRemIndex（lldpRemTable 索引第三段）
    pub rem_index: u32,
    pub neighbor_chassis_id: Option<String>,
    pub neighbor_port_id: Option<String>,
    pub neighbor_port_desc: Option<String>,
    pub neighbor_sys_name: Option<String>,
    pub neighbor_sys_desc: Option<String>,
    /// 邻居管理地址（E8，lldpRemManAddr；优先 IPv4，缺测为 None）
    pub neighbor_mgmt_address: Option<String>,
}

/// FDB 单条原始观测（Q-BRIDGE/BRIDGE-MIB walk 产出，未落库）。
///
/// 同一 MAC 可在多个 VLAN/多个桥端口学习，故采集层按条返回，
/// 归属决策由资源域在落库前统一进行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FdbObservation {
    pub mac_address: String,
    /// VLAN id；0 = 非 Q-BRIDGE 设备或 FdbId→VLAN 映射缺失
    pub vlan_id: i32,
    /// 桥端口编号（dot1qTpFdbPort/dot1dTpFdbPort 值）；None = 设备未提供
    pub bridge_port: Option<i32>,
    /// 桥端口经 dot1dBasePortIfIndex 映射出的 ifIndex；0 = 未映射
    pub if_index: i32,
    /// 学习状态：unknown/invalid/learned/self/mgmt
    pub fdb_status: String,
}

/// 邻居表采集结果：邻居条目 + FDB 原始观测 + 完整性标记。
///
/// `fdb_failed`（任一 FDB 端口表 walk 失败）时 fdb_entries 为空，归属降级
/// ARP/NDP；`fdb_truncated`（超过单轮上限）时本轮数据不完整，调用方不得
/// 清理旧 FDB 快照。
#[derive(Debug, Default)]
pub struct NeighborCollectResult {
    pub entries: Vec<NeighborEntry>,
    pub fdb_entries: Vec<FdbObservation>,
    pub fdb_truncated: bool,
    pub fdb_failed: bool,
}

/// SNMP 观测表 snmp_neighbor_entries 行模型：设备邻居表（IPv4 ARP / IPv6 NDP）
/// 学到的 IP ↔ MAC 条目，含本机学习口归属
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct SnmpMac {
    pub id: Uuid,
    pub device_id: Uuid,
    pub ip_address: String,
    pub mac_address: String,
    /// 观测端口名（如 G1/0/1）
    pub interface: Option<String>,
    pub vlan_id: Option<i32>,
    /// 本机学习口 ifIndex（LLDP/FDB 归属成功时有值）
    pub local_if_index: Option<i32>,
    /// 本机学习口接口台账 ID（按 ifIndex 解析；未解析为 NULL）
    pub local_interface_id: Option<Uuid>,
    /// 本机学习口接口名（LEFT JOIN device_interfaces）
    pub local_interface_name: Option<String>,
    /// 归属来源：lldp/fdb/arp/ndp
    pub local_source: String,
    /// FDB 学到的端口数（>1 表示多端口学习，主端口取 ifIndex 最小）
    pub local_port_count: i32,
    /// MAC 优先认领绑定状态：bound/conflict（该 IP 无认领绑定行为 NULL，
    /// LEFT JOIN mac_ip_bindings，键 device_id + ip_address）
    pub binding_state: Option<String>,
    /// 绑定证据（mac_ip_bindings.evidence JSONB 原文：认领来源/接口名/冲突原因）；
    /// TS 侧导出为 unknown（递归 JsonValue 会在 SFC 泛型推导中超限），前端自行收窄
    #[ts(type = "unknown")]
    pub binding_evidence: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// device_lldps 表行模型：LLDP 邻居观测落库（SNMP 轮询同步）。
///
/// 唯一键为 (device_id, local_port, rem_index)：同端口多邻居共存（E10）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceLldp {
    pub id: Uuid,
    pub device_id: Uuid,
    pub local_port: String,
    /// lldpRemIndex（同端口多邻居的区分键）
    pub rem_index: i32,
    pub neighbor_chassis_id: Option<String>,
    pub neighbor_port_id: Option<String>,
    pub neighbor_port_desc: Option<String>,
    pub neighbor_sys_name: Option<String>,
    pub neighbor_sys_desc: Option<String>,
    /// 邻居管理地址（E8，lldpRemManAddr，优先 IPv4；未采集为 NULL）
    pub neighbor_mgmt_address: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
