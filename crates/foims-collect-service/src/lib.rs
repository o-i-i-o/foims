//! FOIMS 数据采集服务 crate（agent 接收 + SNMP 采集）。
//!
//! 本 crate 承载服务端数据采集面：
//! - [`packaging`]：配置包现场组装（zip / deb / rpm，仅证书与配置文件，
//!   二进制安装包由 CI 直发 OS 系统包）；
//! - [`cert`]：Agent 服务端/客户端证书签发与续期（站点 CA 签发，mTLS 物料）；
//! - [`report_server`]：QUIC/HTTP3 指标接收监听（强制客户端证书，
//!   同时承载 [`renew`] 续期端点的路由分发）；
//! - [`renew`]：客户端证书续期处理（POST /agent/v1/renew，mTLS 鉴权）；
//! - [`ingest`]：上报鉴权、校验与入库（monitored_hosts + host_metrics_history）；
//! - [`alerts`]：主机资源告警配置面（全局阈值 + 抖动抑制窗口参数读写校验）；
//! - [`alert_episode`]：告警 episode 运行时（持续超标状态机 + 落库 + 站内通知）；
//! - [`agents_api`]：Agent 列表/详情/历史/管理的 Web API；
//! - [`snmp_poll`]：SNMP 设备轮询采集（纳入主机监控页，source='snmp'），
//!   资源组采集走 foims-snmp::collect::resource 解释器（趋势路径），
//! - [`live_poll`]：SNMP/IPMI 实时采集（秒级定向 GET/带外采样 + 内存快照
//!   注册表，不落库，供实时展示与 Top 榜；趋势仍由 5 分钟轮询落库），
//!   末尾承载 Agent 上报来源的实时注册表（写入方为 [`ingest`]）；
//! - [`ipmi_poll`]：IPMI 带外轮询采集（纳入主机监控页，source='ipmi'），
//!   SDR/传感器采集本体在 foims-ipmi::collect；
//! - [`live_api`]：实时快照 Web API（全量列表 + SSE 变更推送，三来源合并）；
//! - [`metrics_aggregator`]：指标降采样聚合器（秒级读数内存分桶 → 5min 桶
//!   granularity=5 落库，两层趋势存储的第一层）；
//! - [`trap`]：SNMP Trap/Inform 接收（属采集服务，非资源管理业务）；
//! - [`config_store`]：Trap/Agent 服务配置的 DB 读写（含加解密与一次性导入）；
//! - [`reload_status`]：配置热重载状态（只读展示）；
//! - [`tasks`]：离线判定、SNMP 轮询、1h 桶滚降与历史清理调度任务执行器。

// 测试代码允许 unwrap/expect（AGENTS.md「测试代码除外」）；生产代码仍由
// workspace lints + CI `-D warnings` 强制禁止。cfg(test) 仅作用于测试构建。
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

/// 站点 CA 公钥路径（公开物料，作 agent 信任锚）
pub const SITE_CA_PATH: &str = "/etc/ssl/foims-ca/ca.pem";
/// 站点 CA 私钥路径（Agent 证书签发需要，由证书管理页生成）
pub const SITE_CA_KEY_PATH: &str = "/etc/ssl/foims-ca/ca.key";

pub mod agents_api;
pub mod alert_episode;
pub mod alerts;
pub mod cert;
pub mod config_package_api;
pub mod config_store;
pub mod ingest;
pub mod ipmi_poll;
pub mod live_api;
pub mod live_interest;
pub mod live_poll;
pub mod metrics_aggregator;
pub mod packaging;
pub mod reload_status;
pub mod renew;
pub mod report_server;
pub mod snmp_poll;
pub mod tasks;
pub mod trap;

pub use alert_episode::{
    AlertProvider, AlertRuntime, HostRef, IpmiAlertCoverage, SnmpAlertCoverage,
};
pub use live_api::LiveProvider;
pub use live_interest::{InterestLease, InterestScope, LiveDemand, LiveInterest};
pub use live_poll::{
    AgentLiveDeviceSnapshot, AgentLiveRegistry, AgentLiveSnapshot, IpmiLiveDeviceSnapshot,
    IpmiLiveRegistry, LiveDeviceSnapshot, LiveRegistry, start_ipmi_live_poller, start_live_poller,
};
pub use agents_api::MetricsProvider;
pub use metrics_aggregator::{MetricsAggregator, run_metrics_flush_loop};
pub use reload_status::ServiceReloadStatus;
pub use trap::start_trap_receiver;
