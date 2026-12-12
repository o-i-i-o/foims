//! 应用配置加载（多路径搜索、环境变量覆盖、时长解析）。

use config::Config as ConfigBuilder;
use serde::{Deserialize, Serialize};
use std::path::Path;

// 配置文件搜索路径（按优先级）：系统配置目录（服务/安装包部署）、当前目录（仅开发
// 环境直接运行二进制时使用；systemd 单元不设工作目录，不会命中此项）
//
// 前端静态资源由 nginx 托管，配置只落在 /etc/foims 或开发工作目录。
pub const CONFIG_PATHS: [&str; 2] = ["/etc/foims/config", "config"];

/// 命中的配置路径主干（不含 .toml 后缀，按 [`CONFIG_PATHS`] 优先级）；
/// 全部候选不存在时回退系统配置目录默认值。
#[must_use]
pub fn get_config_path() -> &'static str {
    for path in &CONFIG_PATHS {
        if Path::new(&format!("{path}.toml")).exists() {
            return path;
        }
    }
    "/etc/foims/config"
}

#[must_use]
pub fn get_config_file_path() -> String {
    format!("{}.toml", get_config_path())
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct DatabaseConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: String,
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    #[serde(default = "default_min_connections")]
    pub min_connections: u32,
    #[serde(default = "default_acquire_timeout")]
    pub acquire_timeout_secs: u64,
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_secs: u64,
    #[serde(default = "default_max_lifetime")]
    pub max_lifetime_secs: u64,
    #[serde(default = "default_query_timeout")]
    pub query_timeout_secs: u64,
    #[serde(default = "default_health_check_interval")]
    pub health_check_interval_secs: u64,
}

const fn default_max_connections() -> u32 {
    10
}

const fn default_min_connections() -> u32 {
    5
}

const fn default_acquire_timeout() -> u64 {
    15
}

const fn default_idle_timeout() -> u64 {
    60
}

const fn default_max_lifetime() -> u64 {
    1800
}

const fn default_query_timeout() -> u64 {
    30
}

const fn default_health_check_interval() -> u64 {
    30
}

/// 监听配置（UDS + h2c 模式）
///
/// 架构说明：
/// - axum 监听 Unix Domain Socket，使用 h2c (HTTP/2 cleartext) 协议
/// - nginx 通过 `proxy_http_version 2.0` 以 h2c 反代到 axum
/// - 静态文件由 nginx 直接托管，axum 仅服务 API
/// - nginx 与 axum 通过 UDS + h2c 通信，多路复用 + keepalive
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct ListenConfig {
    /// UDS socket 文件路径，默认 /run/foims/api.sock
    #[serde(default = "default_uds_path")]
    pub uds_path: String,
    /// UDS socket 属组（反代进程所属组，如 nginx 的 www-data）。
    /// socket 权限固定 0660：仅属主与属组可访问，防止本机任意进程
    /// 直连伪造 X-Real-IP 头访问初始化接口（见 security-review I-1）。
    #[serde(default = "default_uds_group")]
    pub uds_group: String,
}

fn default_uds_path() -> String {
    "/run/foims/api.sock".to_string()
}

fn default_uds_group() -> String {
    "www-data".to_string()
}

impl Default for ListenConfig {
    fn default() -> Self {
        Self {
            uds_path: default_uds_path(),
            uds_group: default_uds_group(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct ServerConfig {
    pub host: String,                 // IPv4地址（保留用于公共 URL 解析）
    pub host_ipv6: Option<String>,    // IPv6地址（保留用于公共 URL 解析）
    pub public_url: String,           // 服务器公共URL，用于构建重置链接等
    pub session_timeout: Option<u64>, // 会话超时时间（分钟）
    pub page_timeout: Option<u64>,    // 页面超时时间（分钟）
    #[serde(default)]
    pub cors_allowed_origins: Vec<String>, // CORS允许的源列表
    #[serde(default)]
    pub listen: ListenConfig,
}

/// 配置示例中的公开 JWT 占位符；只在这一精确值出现时自动生成新机密。
pub const JWT_SECRET_PLACEHOLDER: &str = "CHANGE_ME_TO_RANDOM_32_PLUS_CHARS";

/// 旧打包脚本生成的共享密钥格式：固定前缀 + 28 位 ASCII 字母数字。
/// 仅匹配这一精确形状，用于升级时消除旧包“所有实例同密钥”的历史风险。
fn is_legacy_package_jwt_secret(secret: &str) -> bool {
    let Some(random_part) = secret.strip_prefix("A1a!") else {
        return false;
    };
    random_part.len() == 28 && random_part.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct JwtConfig {
    pub secret: String,
    pub access_token_expiry: String, // 带单位的过期时间，如"15m"表示15分钟
    pub refresh_token_expiry: String, // 单位 秒（s）、分钟（m）、小时（h）、天（d）
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct InitConfig {
    pub enabled: bool,
}

fn default_log_language() -> String {
    "en".to_string()
}

fn default_supported_languages() -> Vec<String> {
    vec!["zh".to_string(), "en".to_string()]
}

/// i18n / 日志语言配置。
///
/// - `log_language`：控制台日志语言，缺省为 `"en"`；
/// - `supported_languages`：系统支持的语言集合（同时约束日志语言取值）；
/// - `logfiles_i18n_out`：日志文件输出的语言集合（每个语言一个独立文件），
///   缺省时跟随 `log_language`；取值必须是 `supported_languages` 的子集，
///   否则视为配置错误，控制台与日志文件均回退为仅输出英文日志。
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct I18nConfig {
    #[serde(default = "default_log_language")]
    pub log_language: String,
    #[serde(default = "default_supported_languages")]
    pub supported_languages: Vec<String>,
    #[serde(default)]
    pub logfiles_i18n_out: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct RateLimitConfig {
    #[serde(default = "default_ip_limit")]
    pub ip_limit: u32,
    #[serde(default = "default_user_limit")]
    pub user_limit: u32,
    #[serde(default = "default_login_limit")]
    pub login_limit: u32,
    #[serde(default = "default_window_secs")]
    pub window_secs: u64,
    #[serde(default = "default_email_limit")]
    pub email_limit: u32,
    #[serde(default = "default_email_window_secs")]
    pub email_window_secs: u64,
    #[serde(default = "default_rate_limit_enabled")]
    pub enabled: bool,
}

const fn default_ip_limit() -> u32 {
    1000
}
const fn default_user_limit() -> u32 {
    200
}
const fn default_login_limit() -> u32 {
    5
}
const fn default_window_secs() -> u64 {
    60
}
const fn default_email_limit() -> u32 {
    5
}
const fn default_email_window_secs() -> u64 {
    3600
}
const fn default_rate_limit_enabled() -> bool {
    true
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            ip_limit: default_ip_limit(),
            user_limit: default_user_limit(),
            login_limit: default_login_limit(),
            window_secs: default_window_secs(),
            email_limit: default_email_limit(),
            email_window_secs: default_email_window_secs(),
            enabled: default_rate_limit_enabled(),
        }
    }
}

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
    /// 台账自动同步配置（缺省关闭；系统设置页 SNMP 卡片可开关）
    #[serde(default)]
    pub inventory: SnmpInventoryConfig,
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

const fn default_live_enabled() -> bool {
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

const fn default_live_inventory_refresh() -> u64 {
    21600
}

const fn default_live_max_backoff() -> u64 {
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

/// 台账自动同步段（与 foims-resource 手动同步路由的 section 一致）；
/// `ports` 段同时覆盖端口与设备自身 IP 台账。
pub const INVENTORY_SECTIONS: [&str; 8] = [
    "ports", "vlans", "lag", "poe", "cdp", "lldp", "entities", "stp",
];

/// SNMP 台账自动同步配置（`[snmp.inventory]`）。
///
/// 与手动「同步」路由共用同一落库实现（foims-resource 的 `*_inner`
/// 服务函数），由系统任务 `snmp_inventory_sync` 按 cron 周期驱动：
/// 端口/自身 IP → VLAN/LAG/PoE/CDP/LLDP/实体。默认关闭（默认部署
/// 零行为）；单设备单 section 失败互不影响，结果写入任务 last_result。
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct SnmpInventoryConfig {
    /// 总开关（缺省关闭：关闭时任务 no-op，手动同步路由不受影响）
    #[serde(default)]
    pub enabled: bool,
    /// 同步周期（秒）：60 的倍数，区间 [300, 3600]（5 分钟到每小时），
    /// 由 [`Self::cron_expression`] 推导系统任务 cron
    #[serde(default = "default_inventory_interval")]
    pub interval_secs: u64,
    /// 每轮启动抖动上限（秒）：执行器在 [0, jitter_secs) 内随机延迟后
    /// 开始，避免整点并发采集风暴；不得超过 `interval_secs`
    #[serde(default = "default_inventory_jitter")]
    pub jitter_secs: u64,
    /// 单轮最大并发设备数（1-64）
    #[serde(default = "default_inventory_concurrency")]
    pub max_concurrency: usize,
    /// 启用的同步段；空列表表示全部关闭（显式配置为空即显式关闭）
    #[serde(default = "default_inventory_sections")]
    pub sections: Vec<String>,
}

const fn default_inventory_interval() -> u64 {
    3600
}

const fn default_inventory_jitter() -> u64 {
    90
}

const fn default_inventory_concurrency() -> usize {
    2
}

fn default_inventory_sections() -> Vec<String> {
    INVENTORY_SECTIONS
        .iter()
        .map(|section| (*section).to_string())
        .collect()
}

impl Default for SnmpInventoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_secs: default_inventory_interval(),
            jitter_secs: default_inventory_jitter(),
            max_concurrency: default_inventory_concurrency(),
            sections: default_inventory_sections(),
        }
    }
}

impl SnmpInventoryConfig {
    /// 由同步间隔推导 6 段 cron：分钟步进覆盖 5-59 分钟；达到或超过
    /// 3600 秒统一每小时整点执行（cron 分钟域不支持 */60）。
    #[must_use]
    pub fn cron_expression(&self) -> String {
        if self.interval_secs >= 3600 {
            "0 0 * * * *".to_string()
        } else {
            let minutes = (self.interval_secs / 60).clamp(5, 59);
            format!("0 */{minutes} * * * *")
        }
    }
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
            inventory: SnmpInventoryConfig::default(),
        }
    }
}

/// IPMI 带外采集配置段（`[ipmi]`）。
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct IpmiConfig {
    /// 5 分钟轮询落库总开关（缺省开启）
    #[serde(default = "default_ipmi_poll_enabled")]
    pub poll_enabled: bool,
    /// 秒级实时采集配置（同 SNMP 双路径：内存快照 → SSE/Top/告警评估，不写库）。
    /// 缺省归一为 [`IpmiLiveConfig::default`]（`enabled = true`）。
    #[serde(default)]
    pub live: Option<IpmiLiveConfig>,
}

impl Default for IpmiConfig {
    fn default() -> Self {
        Self {
            poll_enabled: default_ipmi_poll_enabled(),
            live: None,
        }
    }
}

const fn default_ipmi_poll_enabled() -> bool {
    true
}

/// IPMI 实时采集配置（结构对齐 [`SnmpLiveConfig`]，默认间隔/超时取 IPMI 语义）。
#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct IpmiLiveConfig {
    /// 总开关（缺省开启）
    #[serde(default = "default_live_enabled")]
    pub enabled: bool,
    /// 单轮采样间隔（秒，下限 1）：每轮建会话、采集、关会话
    #[serde(default = "default_ipmi_live_interval")]
    pub interval_secs: u64,
    /// 单轮采集总体超时（秒）：ruipmi 内部会话/命令超时固定 3.5s×重试不可配，
    /// 本值仅用于外层 `tokio::time::timeout` 封顶整个 SDR 枚举（防劣质 BMC 卡死）
    #[serde(default = "default_ipmi_live_timeout")]
    pub timeout_secs: u64,
    /// 单轮采样最大并发设备数（BMC 会话资源有限，默认低于 SNMP）
    #[serde(default = "default_ipmi_live_concurrency")]
    pub max_concurrency: usize,
    /// 设备清单刷新间隔（秒）
    #[serde(default = "default_live_inventory_refresh")]
    pub inventory_refresh_secs: u64,
    /// 连续失败后的最大退避（秒）
    #[serde(default = "default_live_max_backoff")]
    pub max_backoff_secs: u64,
}

const fn default_ipmi_live_interval() -> u64 {
    5
}

const fn default_ipmi_live_timeout() -> u64 {
    8
}

const fn default_ipmi_live_concurrency() -> usize {
    8
}

impl Default for IpmiLiveConfig {
    fn default() -> Self {
        Self {
            enabled: default_live_enabled(),
            interval_secs: default_ipmi_live_interval(),
            timeout_secs: default_ipmi_live_timeout(),
            max_concurrency: default_ipmi_live_concurrency(),
            inventory_refresh_secs: default_live_inventory_refresh(),
            max_backoff_secs: default_live_max_backoff(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Serialize)]
pub struct Config {
    pub database: DatabaseConfig,
    pub server: ServerConfig,
    pub jwt: JwtConfig,
    pub init: InitConfig,
    pub i18n: Option<I18nConfig>,
    #[serde(default)]
    pub rate_limit: RateLimitConfig,
    #[serde(default)]
    pub snmp: SnmpConfig,
    #[serde(default)]
    pub ipmi: IpmiConfig,
    #[serde(default)]
    pub agent: AgentConfig,
}

/// Agent 采集服务的监听与注册配置段。
#[derive(Debug, Deserialize, Clone, PartialEq, Serialize)]
pub struct AgentConfig {
    /// 注册令牌（64 位十六进制明文，与 jwt.secret 同级敏感）：agent 上报
    /// Bearer 令牌与配置包内 token 共用该值，首报自动注册按 machine_id
    /// 判重。启动为空时自动生成并写回配置文件；配置页可查看/重新生成。
    #[serde(default)]
    pub enrollment_token: String,
    /// QUIC 上报监听开关（nginx 不代理 UDP，需防火墙放行监听端口）。
    #[serde(default)]
    pub enabled: bool,
    /// QUIC 监听地址主机部分；[::] 双栈（IPv4-mapped 兼容 IPv4 agent）。
    #[serde(default = "default_agent_bind_addr")]
    pub bind_addr: String,
    /// QUIC 监听端口（UDP，默认 9100）。
    #[serde(default = "default_agent_port")]
    pub port: u16,
    /// 单条上报 payload 上限（字节），超出返回 413。
    #[serde(default = "default_agent_max_report_bytes")]
    pub max_report_bytes: usize,
    /// host_metrics_history 5min 桶层（granularity=5）保留天数。
    #[serde(default = "default_agent_archive_retention_days")]
    pub archive_retention_days: u32,
    /// host_metrics_history 1h 桶层（granularity=60）保留天数（长期趋势层）。
    #[serde(default = "default_agent_rollup_retention_days")]
    pub rollup_retention_days: u32,
    /// snmp_events 保留天数（同一清理任务按此删除旧事件）。
    #[serde(default = "default_agent_snmp_event_retention_days")]
    pub snmp_event_retention_days: u32,
    /// 离线判定倍数：last_seen 超过固定判定基准（60s）× 该倍数置为 offline。
    #[serde(default = "default_agent_offline_factor")]
    pub offline_factor: u32,
    /// 上报地址模式开关：开启后下载包内上报地址取系统配置 server.public_url
    /// 的主机名 + 监听端口（监听地址端口可能经代理/NAT 映射，并非真实上报地址）。
    #[serde(default)]
    pub use_public_url: bool,
    /// 手动上报地址（开关关闭时生效）：仅主机形式（主机名/IPv4/方括号
    /// IPv6，端口由监听端口决定不在此填写），留空回退监听地址推导。
    #[serde(default)]
    pub report_url_override: String,
}

fn default_agent_bind_addr() -> String {
    "[::]".to_string()
}

const fn default_agent_port() -> u16 {
    9100
}

const fn default_agent_max_report_bytes() -> usize {
    262_144
}

/// 5min 桶层承接历史曲线，1h 桶层承接长期回溯。
const fn default_agent_archive_retention_days() -> u32 {
    30
}

const fn default_agent_rollup_retention_days() -> u32 {
    365
}

const fn default_agent_snmp_event_retention_days() -> u32 {
    30
}

const fn default_agent_offline_factor() -> u32 {
    3
}

impl AgentConfig {
    /// 监听端点（`host:port` 拼接，供 QUIC 绑定与日志输出）。
    pub fn bind_endpoint(&self) -> String {
        format!("{}:{}", self.bind_addr, self.port)
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enrollment_token: String::new(),
            enabled: false,
            bind_addr: default_agent_bind_addr(),
            port: default_agent_port(),
            max_report_bytes: default_agent_max_report_bytes(),
            archive_retention_days: default_agent_archive_retention_days(),
            rollup_retention_days: default_agent_rollup_retention_days(),
            snmp_event_retention_days: default_agent_snmp_event_retention_days(),
            offline_factor: default_agent_offline_factor(),
            use_public_url: false,
            report_url_override: String::new(),
        }
    }
}

/// 进程内共享配置槽：启动时装入初始配置，各「写盘」端点成功落盘后
/// 调用 `store` 刷新，读取方经 `load` / `load_full` 始终拿到最新快照，
/// 消除「启动内存快照与磁盘配置脱节」问题。
///
/// `ArcSwap` 经本模块再导出，主程序 crate 无需声明 arc-swap 直接依赖
/// 即可使用该类型（跨 crate 复用类型按规范统一放 foims-common）。
pub type SharedConfig = std::sync::Arc<ArcSwap<Config>>;

pub use arc_swap::ArcSwap;

/// 配置变更通知器。
///
/// [`SharedConfig`] 只保证「新值可即时读取」，不提供变更订阅能力；Trap
/// `NotificationReceiver`、Agent `quinn::Endpoint` 这类启动时一次性构建的
/// 资源需要显式信号才会重建。计数器只承担唤醒语义，值本身无业务含义。
///
/// 仅覆盖进程内保存路径（`AppState::store_config`）；直接改库不经 API 不会
/// 触发重载（当前单实例架构，多实例时再引入 DB 轮询或 LISTEN/NOTIFY）。
#[derive(Clone)]
pub struct ConfigNotifier {
    tx: tokio::sync::watch::Sender<u64>,
}

impl ConfigNotifier {
    #[must_use]
    pub fn new() -> Self {
        // 保留一个接收端没有意义，Sender 允许无接收者时继续 send_modify
        let (tx, _rx) = tokio::sync::watch::channel(0u64);
        Self { tx }
    }

    /// 订阅变更：每次 `bump` 后接收端 `changed()` 被唤醒。
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.tx.subscribe()
    }

    /// 标记配置已刷新。
    pub fn bump(&self) {
        self.tx.send_modify(|value| *value = value.wrapping_add(1));
    }
}

impl Default for ConfigNotifier {
    fn default() -> Self {
        Self::new()
    }
}

/// 应用 JWT 密钥来源：非空环境变量优先；仅精确匹配公开示例占位符时，
/// 为当前部署生成并持久化随机密钥。自定义弱密钥不在此处自动轮换。
fn apply_jwt_secret(
    current: &mut String,
    config_file: &str,
    env_secret: Option<String>,
) -> Result<(), config::ConfigError> {
    if let Some(secret) = env_secret {
        if secret == JWT_SECRET_PLACEHOLDER {
            return Err(config::ConfigError::Message(
                "FOIMS_JWT_SECRET 不能使用仓库示例占位符".to_string(),
            ));
        }
        *current = secret;
        return Ok(());
    }

    if current == JWT_SECRET_PLACEHOLDER || is_legacy_package_jwt_secret(current) {
        let secret = generate_local_jwt_secret();
        update_toml_value(
            config_file,
            "jwt",
            "secret",
            toml_edit::Value::from(secret.as_str()),
        )?;
        *current = secret;
    }
    Ok(())
}

/// 生成本机 JWT 密钥：64 字节随机数经 Base64 编码，含大小写、数字与符号。
fn generate_local_jwt_secret() -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use rand::RngExt;

    let mut bytes = [0u8; 64];
    rand::rng().fill(&mut bytes);
    STANDARD.encode(bytes)
}

/// 保留 TOML 原有格式与注释，仅替换指定段中已存在的键并原子落盘。
///
/// 初始化向导和首次启动密钥生成不能整体序列化 `Config`：那会丢弃示例
/// 文件中的运维说明。目标段或键缺失时返回错误，避免调用方以为安全开关
/// 已落盘而实际没有变化。
pub fn update_toml_value(
    path: &str,
    section: &str,
    key: &str,
    value: toml_edit::Value,
) -> Result<(), config::ConfigError> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| config::ConfigError::Message(format!("读取配置文件 {path} 失败: {e}")))?;
    let mut document = content
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| config::ConfigError::Message(format!("解析配置文件 {path} 失败: {e}")))?;
    let Some(table) = document
        .get_mut(section)
        .and_then(|item| item.as_table_like_mut())
    else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 缺少 [{section}] 表，拒绝静默新增或继续使用未更新的值"
        )));
    };
    let Some(item) = table.get_mut(key) else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 的 [{section}] 段缺少 {key} 键，拒绝静默新增"
        )));
    };
    let Some(old_value) = item.as_value_mut() else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 的 [{section}].{key} 不是标量值"
        )));
    };
    let decor = old_value.decor().clone();
    let mut new_value = value;
    *new_value.decor_mut() = decor;
    *old_value = new_value;
    crate::write_atomic(path, document.to_string().as_bytes())
        .map_err(|e| config::ConfigError::Message(format!("原子写入配置文件 {path} 失败: {e}")))?;
    Ok(())
}

impl Config {
    /// 加载配置：按 [`CONFIG_PATHS`] 命中文件 → `FOIMS_*` 环境变量覆盖 →
    /// 缺段归一（[snmp.live] 补默认）→ 关键项校验（database.host 非空、
    /// jwt.secret ≥32 字节），任一校验失败返回 Err 阻止启动。
    pub fn load() -> Result<Self, config::ConfigError> {
        let mut builder = ConfigBuilder::builder();

        let config_path = get_config_path();
        let config_file = format!("{config_path}.toml");

        if Path::new(&config_file).exists() {
            builder = builder.add_source(config::File::with_name(config_path));
        }

        // 环境变量优先于配置文件；单下划线即嵌套分隔符（separator="_" 映射为 "."），支持：
        // - FOIMS_DATABASE_PASSWORD（覆盖 database.password）
        // - FOIMS_JWT_SECRET（覆盖 jwt.secret）
        builder = builder.add_source(
            config::Environment::default()
                .prefix("FOIMS")
                .separator("_")
                .try_parsing(true),
        );

        let config = builder.build()?;
        let mut config: Self = config.try_deserialize()?;

        // [snmp.live] 的缺省归一口径见 SnmpLiveConfig 字段注释（反序列化保持 None）
        if config.snmp.live.is_none() {
            config.snmp.live = Some(SnmpLiveConfig::default());
        }
        // [ipmi.live] 同口径归一：缺省开启，零配置即得 IPMI 秒级实时展示
        if config.ipmi.live.is_none() {
            config.ipmi.live = Some(IpmiLiveConfig::default());
        }

        if let Ok(db_password) = std::env::var("FOIMS_DATABASE_PASSWORD")
            && !db_password.is_empty()
        {
            config.database.password = db_password;
        }

        let env_secret = std::env::var("FOIMS_JWT_SECRET")
            .ok()
            .filter(|secret| !secret.is_empty());
        apply_jwt_secret(&mut config.jwt.secret, &config_file, env_secret)?;

        if config.database.host.is_empty() {
            return Err(config::ConfigError::Message(
                "Database host is required".to_string(),
            ));
        }

        if config.jwt.secret.len() < 32 {
            return Err(config::ConfigError::Message(
                "JWT secret must be at least 32 characters long".to_string(),
            ));
        }

        // 监听端口与运行身份约束对齐（普通用户 foims 运行，仅 trap 标准端口
        // 162 有 cap_net_bind_service 授权）：非法端口落盘会让对应监听
        // 绑定失败静默失效，启动即拒绝以便及时发现。`[snmp.trap]` 与
        // `[agent]` 以数据库为唯一事实源，文件段仅用于一次性导入，此处校验
        // 的文件值会在 DB 合并后由 [`Config::validate_runtime`] 再次校验
        config.validate_runtime()?;

        Ok(config)
    }

    /// 运行时监听参数校验（文件加载、以及 DB 值合并后调用）。
    ///
    /// 服务以普通用户 foims 运行，仅 trap 标准端口 162 有
    /// `cap_net_bind_service` 授权：非法端口/空监听地址会让监听绑定
    /// 失败静默失效，必须在启动合并配置后立即拒绝，而不是带着无效
    /// 配置继续运行。
    pub fn validate_runtime(&self) -> Result<(), config::ConfigError> {
        if self.snmp.trap.bind_addr.trim().is_empty() {
            return Err(config::ConfigError::Message(
                "SNMP trap bind_addr must not be empty".to_string(),
            ));
        }
        if !is_valid_trap_port(self.snmp.trap.port) {
            return Err(config::ConfigError::Message(format!(
                "SNMP trap port must be {} or in {}-{}, got {}",
                SNMP_TRAP_STANDARD_PORT,
                UNPRIVILEGED_PORT_MIN,
                UNPRIVILEGED_PORT_MAX,
                self.snmp.trap.port
            )));
        }
        if self.agent.bind_addr.trim().is_empty() {
            return Err(config::ConfigError::Message(
                "Agent bind_addr must not be empty".to_string(),
            ));
        }
        if !is_valid_agent_port(self.agent.port) {
            return Err(config::ConfigError::Message(format!(
                "Agent report port must be in {}-{} (non-privileged), got {}",
                UNPRIVILEGED_PORT_MIN, UNPRIVILEGED_PORT_MAX, self.agent.port
            )));
        }
        // 台账自动同步：间隔必须是 60 的倍数（cron 分钟步进推导），且落在
        // 5 分钟～每小时；抖动不得超过间隔（否则延迟会吞掉后续轮次）；
        // 并发与段名做白名单校验，落盘前拦住必然失败的配置
        let inventory = &self.snmp.inventory;
        if inventory.interval_secs < 300
            || inventory.interval_secs > 3600
            || !inventory.interval_secs.is_multiple_of(60)
        {
            return Err(config::ConfigError::Message(format!(
                "SNMP inventory interval_secs must be a multiple of 60 in 300..=3600, got {}",
                inventory.interval_secs
            )));
        }
        if inventory.jitter_secs > inventory.interval_secs {
            return Err(config::ConfigError::Message(format!(
                "SNMP inventory jitter_secs ({}) must not exceed interval_secs ({})",
                inventory.jitter_secs, inventory.interval_secs
            )));
        }
        if inventory.max_concurrency == 0 || inventory.max_concurrency > 64 {
            return Err(config::ConfigError::Message(format!(
                "SNMP inventory max_concurrency must be in 1..=64, got {}",
                inventory.max_concurrency
            )));
        }
        if let Some(section) = inventory
            .sections
            .iter()
            .find(|section| !INVENTORY_SECTIONS.contains(&section.as_str()))
        {
            return Err(config::ConfigError::Message(format!(
                "SNMP inventory section '{section}' is unknown, expected one of {INVENTORY_SECTIONS:?}"
            )));
        }
        Ok(())
    }
}

/// 解析带单位的时间字符串为秒数，如 `"90s"`、`"5m"`、`"2h"`、`"3d"`。
///
/// 手工解析而非正则：模式固定且简单，可避免静态 Regex 初始化的
/// panic 语义，并用 `checked_mul` 拦截超大数值溢出。
pub fn parse_duration(duration_str: &str) -> Result<u64, String> {
    let Some(unit) = duration_str.chars().last() else {
        return Err("Invalid duration format".to_string());
    };
    let unit_secs = match unit {
        's' => 1u64,   // 秒
        'm' => 60,     // 分钟
        'h' => 3600,   // 小时
        'd' => 86_400, // 天
        _ => return Err("Invalid duration format".to_string()),
    };

    let digits = &duration_str[..duration_str.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid duration format".to_string());
    }

    let value: u64 = digits
        .parse()
        .map_err(|_| "Invalid duration value".to_string())?;
    value
        .checked_mul(unit_secs)
        .ok_or_else(|| "Invalid duration value".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        INVENTORY_SECTIONS, JWT_SECRET_PLACEHOLDER, SnmpInventoryConfig, UNPRIVILEGED_PORT_MAX,
        UNPRIVILEGED_PORT_MIN, apply_jwt_secret, is_legacy_package_jwt_secret, is_valid_agent_port,
        is_valid_trap_port,
    };
    use uuid::Uuid;

    fn jwt_test_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "foims-jwt-{tag}-{}-{}.toml",
            std::process::id(),
            Uuid::new_v4()
        ))
    }

    fn write_jwt_config(path: &std::path::Path, secret: &str) {
        std::fs::write(
            path,
            format!("# 保留说明\n[jwt]\n# 密钥注释\nsecret = \"{secret}\"\n"),
        )
        .unwrap_or_else(|e| panic!("写入 JWT 测试配置失败: {e}"));
    }

    #[test]
    fn jwt占位符_生成并持久化且保留注释() {
        let path = jwt_test_path("generate");
        write_jwt_config(&path, JWT_SECRET_PLACEHOLDER);
        let path_str = path.to_string_lossy().to_string();
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();

        apply_jwt_secret(&mut secret, &path_str, None)
            .unwrap_or_else(|e| panic!("首次生成密钥失败: {e}"));
        assert_ne!(secret, JWT_SECRET_PLACEHOLDER);
        assert!(secret.len() >= 32);

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert!(content.contains("# 保留说明"));
        assert!(content.contains("# 密钥注释"));
        let persisted = content
            .parse::<toml_edit::DocumentMut>()
            .unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        let saved = persisted
            .get("jwt")
            .and_then(|jwt| jwt.get("secret"))
            .and_then(|item| item.as_str());
        assert_eq!(saved, Some(secret.as_str()));

        let mut reloaded = saved.unwrap_or_default().to_string();
        apply_jwt_secret(&mut reloaded, &path_str, None)
            .unwrap_or_else(|e| panic!("二次加载失败: {e}"));
        assert_eq!(reloaded, secret, "非占位符不得再次轮换");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt旧包共享格式_精确识别并轮换() {
        assert!(is_legacy_package_jwt_secret(&format!(
            "A1a!{}",
            "a".repeat(28)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1a!{}",
            "a".repeat(27)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1b!{}",
            "a".repeat(28)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1a!{}!",
            "a".repeat(27)
        )));

        let path = jwt_test_path("legacy");
        let legacy = format!("A1a!{}", "B".repeat(28));
        write_jwt_config(&path, &legacy);
        let path_str = path.to_string_lossy().to_string();
        let mut secret = legacy.clone();
        apply_jwt_secret(&mut secret, &path_str, None)
            .unwrap_or_else(|e| panic!("旧包密钥轮换失败: {e}"));
        assert_ne!(secret, legacy);
        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert!(content.contains(&secret));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt自定义密钥与环境变量_不回写文件() {
        let path = jwt_test_path("env");
        write_jwt_config(&path, "custom-secret-that-is-long-enough-123456");
        let path_str = path.to_string_lossy().to_string();
        let original =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取原始配置失败: {e}"));
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();

        apply_jwt_secret(
            &mut secret,
            &path_str,
            Some("environment-secret-that-is-long-enough-123".to_string()),
        )
        .unwrap_or_else(|e| panic!("环境变量密钥应用失败: {e}"));
        assert_eq!(secret, "environment-secret-that-is-long-enough-123");
        let after = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert_eq!(after, original, "环境变量不得回写覆盖文件密钥");

        let mut custom = "custom-secret-that-is-long-enough-123456".to_string();
        apply_jwt_secret(&mut custom, &path_str, None)
            .unwrap_or_else(|e| panic!("自定义密钥不应报错: {e}"));
        assert_eq!(custom, "custom-secret-that-is-long-enough-123456");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt占位符_写入失败与环境变量占位符均拒绝() {
        let missing = jwt_test_path("missing");
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();
        let result = apply_jwt_secret(&mut secret, &missing.to_string_lossy(), None);
        assert!(result.is_err(), "无法持久化时不得仅在内存生成密钥");
        assert!(!missing.exists(), "失败不应创建残缺配置");

        let mut env_secret = "file-secret".to_string();
        let result = apply_jwt_secret(
            &mut env_secret,
            "/unused/config.toml",
            Some(JWT_SECRET_PLACEHOLDER.to_string()),
        );
        assert!(result.is_err(), "环境变量中的公开占位符必须拒绝");
    }

    #[test]
    fn 台账cron_按间隔推导() {
        // 300s → 每 5 分钟；1800s → 每 30 分钟；3600s 及以上 → 每小时整点
        let cron = |interval: u64| -> String {
            SnmpInventoryConfig {
                interval_secs: interval,
                ..Default::default()
            }
            .cron_expression()
        };
        assert_eq!(cron(300), "0 */5 * * * *");
        assert_eq!(cron(1800), "0 */30 * * * *");
        assert_eq!(cron(3600), "0 0 * * * *");
        assert_eq!(cron(7200), "0 0 * * * *");
    }

    #[test]
    fn 台账配置_默认值合法且默认全段关闭() {
        let config = SnmpInventoryConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.sections.len(), INVENTORY_SECTIONS.len());
        assert!(config.max_concurrency > 0);
    }

    #[test]
    fn 台账cron_分钟步进不超出合法域() {
        for interval in [300u64, 600, 900, 1500, 3540] {
            let cron = SnmpInventoryConfig {
                interval_secs: interval,
                ..Default::default()
            }
            .cron_expression();
            // 分钟步进域必须落在 1-59 内，避免生成 */60 之类非法表达式
            let step: u64 = cron
                .split(' ')
                .nth(1)
                .unwrap_or_default()
                .trim_start_matches("*/")
                .parse()
                .unwrap_or(0);
            assert!((1..=59).contains(&step), "interval={interval} cron={cron}");
        }
    }

    #[test]
    fn 监听端口合法域_特权段仅放行trap标准端口() {
        // 非特权区间边界：>1024 且 <65535（1025-65534）
        assert!(!is_valid_trap_port(UNPRIVILEGED_PORT_MIN - 1));
        assert!(is_valid_trap_port(UNPRIVILEGED_PORT_MIN));
        assert!(is_valid_trap_port(UNPRIVILEGED_PORT_MAX));
        assert!(!is_valid_trap_port(UNPRIVILEGED_PORT_MAX + 1));
        // 特权段仅 162 放行，其余（含 0/1/80/161/443）拒绝
        assert!(is_valid_trap_port(162));
        assert!(!is_valid_trap_port(0));
        assert!(!is_valid_trap_port(161));
        assert!(!is_valid_trap_port(443));
    }

    #[test]
    fn agent端口合法域_仅非特权区间() {
        assert!(is_valid_agent_port(9100));
        assert!(
            !is_valid_agent_port(UNPRIVILEGED_PORT_MIN - 1),
            "特权端口无绑定能力"
        );
        assert!(is_valid_agent_port(UNPRIVILEGED_PORT_MIN));
        assert!(is_valid_agent_port(UNPRIVILEGED_PORT_MAX));
        assert!(!is_valid_agent_port(UNPRIVILEGED_PORT_MAX + 1));
        // trap 合法域是 agent 合法域的超集：162 对 agent 不合法
        assert!(!is_valid_agent_port(162));
    }
}
