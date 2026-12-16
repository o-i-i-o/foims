//! SNMP/IPMI/Agent 三路实时快照与采集调度。
//!
//! 详细调度、快照新鲜度与告警口径见各子模块：SNMP 按设备 profile 秒级
//! 定向采集；IPMI 采样即建会话并只评估温度；Agent 由 ingest 成功后写入。
//! 三路快照均只驻内存，SSE/列表按 source 合并，趋势仍经聚合器落库。

use std::time::Duration;

mod agent;
mod ipmi;
mod registry;
mod snmp;

pub use agent::{AgentLiveDeviceSnapshot, AgentLiveRegistry, AgentLiveSnapshot};
pub use ipmi::{IpmiLiveDeviceSnapshot, IpmiLiveRegistry, start_ipmi_live_poller};
pub use registry::{LiveDeviceSnapshot, LiveRegistry};
pub use snmp::start_live_poller;

/// 设备清单重载周期：新增/删除/凭据变更最迟在此时长内生效。
pub(super) const DEVICE_RELOAD_SECS: u64 = 60;
/// 最后成功快照的最长保留时间：不可达时仍展示旧值，但删除主机/长期离线
/// 留下的内存条目不会永久驻留；消费方仍应先检查 collected_at 新鲜度。
pub(crate) const LIVE_SNAPSHOT_TTL_SECS: i64 = 86_400;

/// 错峰延迟：把 `total` 台设备的首轮采集均匀铺在 `interval_secs` 内。
pub(super) fn stagger_delay(interval_secs: u64, index: usize, total: usize) -> Duration {
    if total <= 1 || index == 0 {
        return Duration::ZERO;
    }
    let slot_millis = interval_secs.max(1).saturating_mul(1000) / total as u64;
    Duration::from_millis(slot_millis.saturating_mul(index as u64))
}

#[cfg(test)]
mod tests;
