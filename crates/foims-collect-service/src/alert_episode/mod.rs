//! 告警 episode 运行时：把「主机 + 指标」的一次持续超标建模为一个 episode，
//! 用持续时长（for_secs）、迟滞带、静默窗口、恢复冷却四个参数抑制抖动与刷屏。
//!
//! 与 [`crate::alerts`] 的分工：alerts 负责阈值配置的读写与校验（配置面），
//! 本模块负责评估、状态持久化与通知（数据面）。三条评估路径共用同一个
//! [`AlertRuntime`] 实例，因此同一故障不会因为多条路径各判各的而重复告警：
//! - SNMP 实时采集（秒级，见 [`crate::live_poll`]）；
//! - agent 上报入库（见 [`crate::ingest`]）；
//! - 常驻兜底扫描（[`AlertRuntime::sweep_once`]，读 monitored_hosts 快照列，
//!   负责 agent 停止上报后的复位；实时采集未开启时兼管 SNMP 主机）。
//!
//! 状态机（纯函数 [`Episode::step`]，无 IO，便于单测）：
//!
//! ```text
//! 无 ─超标─▶ Pending ─for_secs 到且冷却已过─▶ Active ─读数跌破复位水位─▶ Resolved
//!              │                               │
//!              ├─回落─▶ 消散（从不通知）        ├─静默窗口内再超标─▶ 就地累计通知文案
//!              │                               ├─静默窗口外再超标─▶ 重发一条新通知
//!              └─（恢复后再超标→ Pending）      └─迟滞带内─▶ 保持不动
//! ```
//!
//! 内存态是工作副本，`host_alert_episodes` 是事实源：状态跃迁与通知发送立即
//! 落盘，只有计数变化标记 dirty 由 [`AlertRuntime::start_sweeper`] 周期刷盘；
//! 进程重启由 [`AlertRuntime::hydrate`] 恢复既有 episode，避免同一故障重开告警。
//!
//! 子模块按职责划分：
//! - consts：运行时常量与 episode 键类型；
//! - state：纯状态机（状态、窗口、副作用与 [`Episode::step`]）；
//! - model：主机引用、评估输入、策略缓存、库行映射与通知文案构造；
//! - runtime：`AlertRuntime` 定义、策略缓存与单次评估主流程；
//! - persist：episode 落盘、刷盘、兜底扫描与常驻调度；
//! - message：邮件/Webhook 双语告警文案。

mod consts;
mod message;
mod model;
mod persist;
mod runtime;
mod state;

pub use model::{HostRef, IpmiAlertCoverage, SnmpAlertCoverage};
pub use runtime::{AlertProvider, AlertRuntime};
pub use state::{AlertWindows, Effects, Episode, EpisodeStatus};

#[cfg(test)]
mod tests;
