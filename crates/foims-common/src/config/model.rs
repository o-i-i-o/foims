//! 应用主配置与基础服务配置数据模型。

use serde::{Deserialize, Serialize};

use super::agent::AgentConfig;
use super::ipmi::IpmiConfig;
use super::snmp::SnmpConfig;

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
    pub host: String,              // IPv4地址（保留用于公共 URL 解析）
    pub host_ipv6: Option<String>, // IPv6地址（保留用于公共 URL 解析）
    pub public_url: String,        // 服务器公共URL，用于构建重置链接等
    pub page_timeout: Option<u64>, // 页面超时时间（分钟）
    #[serde(default)]
    pub cors_allowed_origins: Vec<String>, // CORS允许的源列表
    #[serde(default)]
    pub listen: ListenConfig,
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
