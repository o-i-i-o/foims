//! Agent 上报监听、注册与历史数据保留配置。

use serde::{Deserialize, Serialize};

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
