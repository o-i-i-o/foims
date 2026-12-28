//! Agent 上报快照到摘要载荷的映射。

use crate::agents_api::rfc3339;
use crate::live_poll::AgentLiveDeviceSnapshot;

use super::LiveSummaryRow;

/// Agent 上报快照转摘要行：device_id 取 `monitored_hosts.id`（主机列表按行 id
/// 匹配），vendor 展示操作系统名；流量为各网卡合计（与入库历史快照同口径）。
pub(super) fn agent_summary_row(host: &AgentLiveDeviceSnapshot) -> LiveSummaryRow {
    let snapshot = &host.snapshot;
    LiveSummaryRow {
        device_id: host.host_id,
        device_name: host.device_name.clone(),
        ip: host.ip.clone(),
        collected_at: rfc3339(snapshot.collected_at),
        source: "agent".to_string(),
        vendor: host.os.clone(),
        cpu_usage_pct: snapshot.cpu_usage_pct,
        mem_usage_pct: snapshot.mem_usage_pct,
        mem_used: snapshot.mem_used,
        mem_total: snapshot.mem_total,
        disk_usage_pct: snapshot.disk_usage_pct,
        temperature_c: snapshot.temperature_c,
        uptime_secs: snapshot.uptime_secs,
        monitor_if: None,
        monitor_if_fallback: false,
        rx_bps: snapshot.rx_bps,
        tx_bps: snapshot.tx_bps,
        ports_up: None,
        ports_total: None,
        partial: false,
        power_on: None,
        fans: Vec::new(),
        fans_required: false,
        volts: Vec::new(),
    }
}
