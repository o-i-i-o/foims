//! SNMP 快照到列表/详情载荷的映射。

use crate::agents_api::rfc3339;
use crate::live_poll::LiveDeviceSnapshot;

use super::{LiveDeviceDetail, LivePort, LiveSensorRow, LiveSummaryRow};

pub(super) fn summary_row(device: &LiveDeviceSnapshot) -> LiveSummaryRow {
    let snapshot = &device.snapshot;
    LiveSummaryRow {
        device_id: device.device_id,
        device_name: device.device_name.clone(),
        ip: device.ip.clone(),
        collected_at: rfc3339(snapshot.collected_at),
        source: "snmp".to_string(),
        vendor: snapshot.brand.clone(),
        cpu_usage_pct: snapshot.cpu_usage_pct,
        mem_usage_pct: snapshot.mem_usage_pct,
        mem_used: snapshot.mem_used,
        mem_total: snapshot.mem_total,
        disk_usage_pct: None,
        temperature_c: snapshot.temperature_c,
        uptime_secs: snapshot.uptime_secs,
        monitor_if: snapshot.monitor_if.clone(),
        monitor_if_fallback: snapshot.monitor_if_fallback,
        rx_bps: snapshot.rx_bps,
        tx_bps: snapshot.tx_bps,
        // 非 Detail 档快照里的端口状态全为 None：此时 up 数未知，置 None
        ports_up: snapshot
            .ports
            .iter()
            .any(|port| port.admin_up.is_some() || port.oper_up.is_some())
            .then(|| {
                snapshot
                    .ports
                    .iter()
                    .filter(|port| port.oper_up == Some(true))
                    .count() as u32
            }),
        ports_total: Some(snapshot.ports.len() as u32),
        partial: snapshot.partial,
        power_on: None,
        fans: snapshot
            .sensors
            .iter()
            .filter(|s| s.kind == "fan")
            .map(|s| LiveSensorRow {
                name: s.name.clone(),
                value: s.value,
                unit: s.unit.clone(),
            })
            .collect(),
        fans_required: snapshot.fans_required,
        volts: Vec::new(),
    }
}

pub(super) fn device_detail(device: &LiveDeviceSnapshot) -> LiveDeviceDetail {
    LiveDeviceDetail {
        summary: summary_row(device),
        ports: device
            .snapshot
            .ports
            .iter()
            .map(|port| LivePort {
                if_index: port.if_index,
                name: port.name.clone(),
                speed_bps: port.speed_bps,
                admin_up: port.admin_up,
                oper_up: port.oper_up,
                rx_bps: port.rx_bps,
                tx_bps: port.tx_bps,
            })
            .collect(),
    }
}
