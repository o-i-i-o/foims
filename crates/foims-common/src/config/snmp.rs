//! SNMP 轮询、Trap 与实时采集配置。

use serde::{Deserialize, Serialize};

/// SNMP Trap/Inform 接收的 v3 USM 用户凭据。
///
/// `auth_protocol` 为空表示 noAuth，`priv_protocol` 为空表示 noPriv；
/// 配置加密协议时必须同时配置认证协议。
#[derive(Debug, Deserialize, Clone, PartialEq, Serialize)]
pub struct SnmpTrapUsmUser {
    pub username: String,
    #[serde(default)]
    pub auth_protocol: String,
    #[serde(default)]
    pub auth_password: String,
    #[serde(default)]
    pub priv_protocol: String,
    #[serde(default)]
    pub priv_password: String,
}

/// v1/v2c community 白名单条目：`community` 为团体字本身（参与接收鉴权），
/// `username` 为可选备注名（仅前端表格展示，不参与接收鉴权）。
#[derive(Debug, Deserialize, Clone, PartialEq, Serialize)]
pub struct SnmpTrapCommunity {
    /// 配置行稳定标识：掩码回传后按它还原团体字，不能用可编辑备注或行下标。
    #[serde(default)]
    pub id: String,
    pub community: String,
    #[serde(default)]
    pub username: String,
}

/// SNMP Trap/Inform 接收配置。
///
/// - `communities`：v1/v2c community 白名单，空列表时拒绝处理全部 v1/v2c
///   通知（防伪造来源注入站内通知）；
/// - `users`：v3 USM 用户表，为空时拒绝全部 v3 通知；
/// - `cooldown_secs`：同一来源地址的通知冷却窗口，窗口内只记服务日志不重复写站内通知。
#[derive(Debug, Deserialize, Clone, PartialEq, Serialize)]
pub struct SnmpTrapConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 监听地址主机部分（IPv4/IPv6/主机名；端口见 [`Self::port`]）。
    #[serde(default = "default_trap_bind_addr")]
    pub bind_addr: String,
    /// 监听端口（标准 trap 端口 162 需 root 权限，可改用非特权端口）。
    #[serde(default = "default_trap_port")]
    pub port: u16,
    #[serde(default)]
    pub communities: Vec<SnmpTrapCommunity>,
    #[serde(default)]
    pub users: Vec<SnmpTrapUsmUser>,
    #[serde(default = "default_trap_cooldown_secs")]
    pub cooldown_secs: u64,
}

fn default_trap_bind_addr() -> String {
    "0.0.0.0".to_string()
}

const fn default_trap_port() -> u16 {
    162
}

const fn default_trap_cooldown_secs() -> u64 {
    30
}

/// 监听端口合法域（服务以普通用户 foims 运行，进程仅 trap 标准端口具备
/// systemd `AmbientCapabilities=cap_net_bind_service` 授权）：
/// - 特权端口段 1-1024 除 SNMP Trap 标准端口 162 外一律禁止；
/// - 非特权区间为 >1024 且 <65535（1025-65534）。
pub const SNMP_TRAP_STANDARD_PORT: u16 = 162;
pub const UNPRIVILEGED_PORT_MIN: u16 = 1025;
pub const UNPRIVILEGED_PORT_MAX: u16 = 65534;

/// SNMP Trap 监听端口合法性：标准端口 162（cap_net_bind_service 授权绑定）
/// 或非特权区间（1025-65534）；其余特权端口无绑定能力，落盘即监听失败。
#[must_use]
pub fn is_valid_trap_port(port: u16) -> bool {
    port == SNMP_TRAP_STANDARD_PORT
        || (UNPRIVILEGED_PORT_MIN..=UNPRIVILEGED_PORT_MAX).contains(&port)
}

/// Agent 上报接收端（QUIC/UDP，默认 9100）监听端口合法性：
/// 仅非特权区间 1025-65534，不涉及特权端口。
#[must_use]
pub fn is_valid_agent_port(port: u16) -> bool {
    (UNPRIVILEGED_PORT_MIN..=UNPRIVILEGED_PORT_MAX).contains(&port)
}

impl SnmpTrapConfig {
    /// 监听端点（`host:port` 拼接，供 UDP 绑定与日志输出）。
    pub fn bind_endpoint(&self) -> String {
        format!("{}:{}", self.bind_addr, self.port)
    }
}

impl Default for SnmpTrapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: default_trap_bind_addr(),
            port: default_trap_port(),
            communities: Vec::new(),
            users: Vec::new(),
            cooldown_secs: default_trap_cooldown_secs(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct SnmpConfig {
    #[serde(default = "default_snmp_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_snmp_retries")]
    pub retries: u32,
    #[serde(default = "default_lldp_timeout")]
    pub lldp_timeout_secs: u64,
    #[serde(default = "default_mac_scan_timeout")]
    pub mac_scan_timeout_secs: u64,
    /// Trap/Inform 接收配置（缺省关闭）
    #[serde(default)]
    pub trap: SnmpTrapConfig,
    /// 实时采集配置（秒级定向 GET，供 SSE 推送与 Top 榜；不写库）。
    ///
    /// 暂未在系统设置页暴露：PUT /api/system/config 的 snmp 段不带该字段时
    /// 反序列化为 `None`，由调用方沿用磁盘值；[`Config::load`] 在读取配置
    /// 文件后把 `None` 归一为 [`SnmpLiveConfig::default`]（`enabled = true`，
    /// 零配置即可获得实时展示）。
    #[serde(default)]
    pub live: Option<SnmpLiveConfig>,
}

/// SNMP 实时采集配置。
///
/// 与 5 分钟全量轮询解耦：仅按厂商 profile 定向 GET 状态/流量/资源组，
/// 结果只进内存快照（趋势与告警仍由全量轮询落库）。开关关闭时完全不
/// 启动采集任务。
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct SnmpLiveConfig {
    /// 总开关（缺省开启；500 台以内建议保持开启）
    #[serde(default = "default_live_enabled")]
    pub enabled: bool,
    /// 无人观察时的基线采样间隔（秒，下限 1）：只采集资源组，
    /// 用于告警与趋势兜底；有观察者时自动切换到下方档位。
    ///
    /// 旧键 `interval_secs`（v0.87 及以前的全量采样间隔）已废弃且不再读取：
    /// 升级时若沿用旧配置中的 1s/5s，会让无人观察的设备继续全速采集，
    /// 分级采样整体失效，故此处独立命名并忽略旧键。
    #[serde(default = "default_live_baseline_interval")]
    pub baseline_interval_secs: u64,
    /// 主机列表观察档位间隔（秒）：只采集资源组
    #[serde(default = "default_live_watch_interval")]
    pub watch_interval_secs: u64,
    /// 仪表盘观察档位间隔（秒）：采集资源组 + 采集端口流量
    #[serde(default = "default_live_overview_interval")]
    pub overview_interval_secs: u64,
    /// 选中设备详情档位间隔（秒）：采集资源组 + 流量 + 全端口状态
    #[serde(default = "default_live_detail_interval")]
    pub detail_interval_secs: u64,
    /// 观察租约有效期（秒）：前端 SSE 心跳需在此之前续期
    #[serde(default = "default_live_interest_ttl")]
    pub interest_ttl_secs: u64,
    /// 单次请求超时（秒，实时路径需短于全量轮询的 5s）
    #[serde(default = "default_live_timeout")]
    pub timeout_secs: u64,
    /// 单轮采样最大并发设备数
    #[serde(default = "default_live_concurrency")]
    pub max_concurrency: usize,
    /// 设备清单与厂商 profile 的刷新间隔（秒）
    #[serde(default = "default_snmp_live_inventory_refresh")]
    pub inventory_refresh_secs: u64,
    /// 连续失败后的最大退避（秒）
    #[serde(default = "default_live_max_backoff")]
    pub max_backoff_secs: u64,
}

pub(super) const fn default_live_enabled() -> bool {
    true
}

const fn default_live_baseline_interval() -> u64 {
    30
}

const fn default_live_watch_interval() -> u64 {
    1
}

const fn default_live_overview_interval() -> u64 {
    5
}

const fn default_live_detail_interval() -> u64 {
    1
}

const fn default_live_interest_ttl() -> u64 {
    15
}

const fn default_live_timeout() -> u64 {
    2
}

const fn default_live_concurrency() -> usize {
    64
}

pub(super) const fn default_live_inventory_refresh() -> u64 {
    21600
}

pub(super) const fn default_live_max_backoff() -> u64 {
    60
}

impl Default for SnmpLiveConfig {
    fn default() -> Self {
        Self {
            enabled: default_live_enabled(),
            baseline_interval_secs: default_live_baseline_interval(),
            watch_interval_secs: default_live_watch_interval(),
            overview_interval_secs: default_live_overview_interval(),
            detail_interval_secs: default_live_detail_interval(),
            interest_ttl_secs: default_live_interest_ttl(),
            timeout_secs: default_live_timeout(),
            max_concurrency: default_live_concurrency(),
            inventory_refresh_secs: default_snmp_live_inventory_refresh(),
            max_backoff_secs: default_live_max_backoff(),
        }
    }
}

const fn default_snmp_live_inventory_refresh() -> u64 {
    21600
}

const fn default_snmp_timeout() -> u64 {
    5
}

const fn default_snmp_retries() -> u32 {
    3
}

const fn default_lldp_timeout() -> u64 {
    30
}

const fn default_mac_scan_timeout() -> u64 {
    10
}

impl Default for SnmpConfig {
    fn default() -> Self {
        Self {
            timeout_secs: default_snmp_timeout(),
            retries: default_snmp_retries(),
            lldp_timeout_secs: default_lldp_timeout(),
            mac_scan_timeout_secs: default_mac_scan_timeout(),
            trap: SnmpTrapConfig::default(),
            live: None,
        }
    }
}
