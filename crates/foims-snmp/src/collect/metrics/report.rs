//! 与 AgentReport 同形的上报 JSON 合成（含私有 `_snmp_state`）。

use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::types::SnmpSnapshot;

// 上报 JSON 合成

/// 报告静态段：设备身份 + 系统组信息（每轮采集内不变，单独成参避免
/// build_report_json 参数膨胀）。
pub struct SnmpReportBase<'a> {
    pub machine_id: &'a str,
    pub hostname: &'a str,
    pub os: Option<&'a str>,
    pub kernel: Option<&'a str>,
    pub arch: Option<&'a str>,
    pub uptime_secs: Option<i64>,
}

/// 合成与 AgentReport 同形的上报 JSON（前端主机详情弹窗无需改动即可
/// 渲染；agent_version 缺省、kernel/arch 非联网设备侧不可得字段置 null，
/// 前端回落 "-"）。附加私有键 `_snmp_state` 随 raw_metrics 持久化，
/// 供下一轮差值计算（前端忽略未知键）。
pub fn build_report_json(
    base: &SnmpReportBase<'_>,
    snap: &SnmpSnapshot,
    now: DateTime<Utc>,
) -> Value {
    let (load1, load5, load15) = snap.load;
    json!({
        "machine_id": base.machine_id,
        "hostname": base.hostname,
        "collected_at": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "system": {
            "os": base.os,
            "kernel": base.kernel,
            "arch": base.arch,
            "uptime_secs": base.uptime_secs,
        },
        "cpu": {
            "usage_pct": snap.cpu_usage_pct,
            "cores": snap.cores,
            "load1": load1,
            "load5": load5,
            "load15": load15,
        },
        "memory": {
            "total": snap.mem_total,
            "used": snap.mem_used,
            "swap_total": snap.swap_total,
            "swap_used": snap.swap_used,
        },
        "disks": snap.disks.iter().map(|d| json!({
            "device": d.name,
            "mount": d.name,
            "total": d.total,
            "used": d.used,
            "read_iops": d.read_iops,
            "write_iops": d.write_iops,
            "util_pct": Value::Null,
        })).collect::<Vec<Value>>(),
        "nets": snap.nets.iter().map(|n| json!({
            "iface": n.iface,
            "rx_bps": n.rx_bps,
            "tx_bps": n.tx_bps,
            "status": n.status,
            "admin_status": n.admin_status,
            "speed_mbps": n.speed_mbps,
            "errors": {
                "in": n.err_in_delta,
                "out": n.err_out_delta,
                "in_discards": n.disc_in_delta,
                "out_discards": n.disc_out_delta,
            },
            // 包级速率与队列长度（缺失为 null，消费方按需展示）
            "packets": {
                "in_pps": n.pkts_in_pps,
                "out_pps": n.pkts_out_pps,
                "unknown_protos": n.unknown_protos_delta,
            },
            "out_qlen": n.out_qlen,
        })).collect::<Vec<Value>>(),
        "sensors": snap.sensors.iter().map(|s| json!({
            "label": s.label,
            "kind": s.kind,
            "value": s.value,
            "unit": s.unit,
        })).collect::<Vec<Value>>(),
        "_snmp_state": snap.state,
    })
}
