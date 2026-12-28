//! IPMI BMC 快照到摘要载荷的映射。

use crate::agents_api::rfc3339;
use crate::live_poll::IpmiLiveDeviceSnapshot;

use super::{LiveSensorRow, LiveSummaryRow};

/// IPMI 实时快照转摘要行：无 CPU/内存/磁盘/端口语义，这些列置空；
/// 温度取 max_temp，风扇/电压明细随载荷下发供前端展示。
pub(super) fn ipmi_summary_row(device: &IpmiLiveDeviceSnapshot) -> LiveSummaryRow {
    let snapshot = &device.snapshot;
    let map_sensor = |s: &foims_ipmi::collect::SensorValue| LiveSensorRow {
        name: s.name.clone(),
        value: s.value,
        unit: s.unit.clone(),
    };
    LiveSummaryRow {
        device_id: device.device_id,
        device_name: device.device_name.clone(),
        ip: device.ip.clone(),
        collected_at: rfc3339(snapshot.collected_at),
        source: "ipmi".to_string(),
        vendor: snapshot.vendor.clone(),
        cpu_usage_pct: None,
        mem_usage_pct: None,
        mem_used: None,
        mem_total: None,
        disk_usage_pct: None,
        temperature_c: snapshot.max_temp,
        uptime_secs: None,
        monitor_if: None,
        monitor_if_fallback: false,
        rx_bps: None,
        tx_bps: None,
        ports_up: None,
        ports_total: None,
        partial: false,
        power_on: Some(snapshot.power_on),
        fans: snapshot.fans.iter().map(map_sensor).collect(),
        fans_required: false,
        volts: snapshot.volts.iter().map(map_sensor).collect(),
    }
}
