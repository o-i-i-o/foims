//! 上报数值/文本校验、采集时刻防漂移与实时快照口径。

use chrono::{DateTime, Utc};
use foims_common::report::AgentReport;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// 采集时刻超前服务端时钟允许的最大偏差（秒：时钟漂移防护）
pub(super) const MAX_CLOCK_SKEW_SECS: i64 = 300;
/// 采集时刻允许的最大历史深度（秒）：断网恢复后批量补报的历史帧
/// （agent 侧队列上限 120 帧，正常深度远小于该防御性上限）
const MAX_PAST_AGE_SECS: i64 = 86_400;
/// 温度读数业务范围（℃）：越界视为明显异常，且会溢出 max_temp 的 NUMERIC(5,1)
const TEMP_MIN_C: f64 = -100.0;
const TEMP_MAX_C: f64 = 250.0;
/// 非温度传感器读数绝对值上限：这些值只进入 raw_metrics JSONB，不写入
/// max_temp 的 NUMERIC(5,1)；取宽松协议防御边界，避免误伤高转速风扇与功率读数。
const NON_TEMP_SENSOR_ABS_LIMIT: f64 = 1_000_000_000_000.0;
/// 上报文本字段长度上限（trim 后按字符数计）
const MAX_MACHINE_ID_LEN: usize = 128;
const MAX_HOSTNAME_LEN: usize = 255;
const MAX_OS_LEN: usize = 128;
const MAX_KERNEL_LEN: usize = 128;
const MAX_ARCH_LEN: usize = 32;
const MAX_AGENT_VERSION_LEN: usize = 32;

/// 校验使用率数值：有限且落在 [0, 100]。
pub(super) fn pct_in_range(value: f64) -> bool {
    value.is_finite() && (0.0..=100.0).contains(&value)
}

/// 计算内存使用率：total 为 0（不可得）时返回 None，结果钳制 [0, 100]。
pub(super) fn mem_usage_pct(total: u64, used: u64) -> Option<f64> {
    if total == 0 {
        return None;
    }
    Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// 计算磁盘使用率：取各文件系统 used/total 的最大值，
/// 无 total > 0 的有效项时返回 None，结果钳制 [0, 100]。
pub(super) fn disk_usage_pct(disks: &[foims_common::report::ReportDisk]) -> Option<f64> {
    disks
        .iter()
        .filter(|d| d.total > 0)
        .map(|d| (d.used as f64 / d.total as f64 * 100.0).clamp(0.0, 100.0))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}

/// 取温度传感器的最大读数（kind == "temp"），无有效项时返回 None。
pub(super) fn max_temp(sensors: &[foims_common::report::ReportSensor]) -> Option<f64> {
    sensors
        .iter()
        .filter(|s| s.kind == "temp" && s.value.is_finite())
        .map(|s| s.value)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}

/// 流量合计（bit/s）：各网卡求和，无网卡为 null（键名与 SNMP 轮询快照一致）。
pub(super) fn sum_net_bps(
    nets: &[foims_common::report::ReportNet],
    get: fn(&foims_common::report::ReportNet) -> f64,
) -> Option<f64> {
    (!nets.is_empty()).then(|| nets.iter().map(get).sum())
}

/// 由一次已接受的上报帧构造实时快照：入库路径共用，保证快照读数口径一致
/// （CPU/内存/磁盘/温度/运行时长/网卡流量合计）。
pub(super) fn agent_live_snapshot(
    host_id: Uuid,
    machine_id: String,
    hostname: String,
    ip: String,
    os: String,
    report: &AgentReport,
    collected_at: DateTime<Utc>,
) -> crate::live_poll::AgentLiveDeviceSnapshot {
    crate::live_poll::AgentLiveDeviceSnapshot {
        host_id,
        machine_id,
        device_name: hostname,
        ip,
        os,
        snapshot: crate::live_poll::AgentLiveSnapshot {
            collected_at,
            cpu_usage_pct: Some(report.cpu.usage_pct),
            mem_used: Some(report.memory.used),
            mem_total: Some(report.memory.total),
            mem_usage_pct: mem_usage_pct(report.memory.total, report.memory.used),
            disk_usage_pct: disk_usage_pct(&report.disks),
            temperature_c: max_temp(&report.sensors),
            uptime_secs: Some(i64::try_from(report.system.uptime_secs).unwrap_or(i64::MAX)),
            rx_bps: sum_net_bps(&report.nets, |n| n.rx_bps),
            tx_bps: sum_net_bps(&report.nets, |n| n.tx_bps),
        },
    }
}

/// 帧内容指纹：序列化协议结构覆盖采集时刻与全部读数，同一帧重放稳定；
/// 数据库另存规范化上报，供提交后聚合失败时补偿。
pub(super) fn frame_fingerprint(
    report: &AgentReport,
    collected_at: DateTime<Utc>,
) -> Result<Vec<u8>, String> {
    let mut normalized = report.clone();
    normalized.collected_at = collected_at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    let canonical =
        serde_json::to_vec(&normalized).map_err(|e| format!("计算上报帧指纹失败: {e}"))?;
    Ok(Sha256::digest(canonical).to_vec())
}

/// 校验采集时刻：RFC 3339 可解析；未来方向偏差 ≤5 分钟（时钟漂移防护），
/// 过去方向放宽至 24 小时（容纳断网恢复后批量补报的历史帧）。
/// 解析失败/超差返回 Err（纯函数，now 注入便于单测）。
pub(super) fn validate_collected_at(
    collected_at: &str,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, String> {
    let parsed = DateTime::parse_from_rfc3339(collected_at)
        .map_err(|e| format!("collected_at 非法（RFC 3339）: {e}"))?
        .with_timezone(&Utc);
    let offset_secs = (parsed - now).num_seconds();
    if offset_secs > MAX_CLOCK_SKEW_SECS {
        return Err(format!(
            "collected_at 超前服务端时钟 {offset_secs} 秒，超过 {MAX_CLOCK_SKEW_SECS} 秒上限"
        ));
    }
    if -offset_secs > MAX_PAST_AGE_SECS {
        return Err(format!(
            "collected_at 滞后服务端时钟 {} 秒，超过 {MAX_PAST_AGE_SECS} 秒上限",
            -offset_secs
        ));
    }
    Ok(parsed)
}

/// 校验上报内容明显非法值：文本字段 trim/判空/长度、CPU/磁盘使用率越界、
/// 传感器读数越界等。通过时返回解析后的采集时刻（UTC，供历史入库）与
/// trim 后的规范化文本字段（供 UPDATE/入库统一使用）。
pub(super) fn validate_report(
    report: &AgentReport,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, TrimmedReport), String> {
    let trimmed = normalize_report(report)?;
    if !pct_in_range(report.cpu.usage_pct) {
        return Err(format!("cpu.usage_pct 非法: {}", report.cpu.usage_pct));
    }
    for disk in &report.disks {
        if !pct_in_range(disk.util_pct) {
            return Err(format!(
                "disk {} util_pct 非法: {}",
                disk.device, disk.util_pct
            ));
        }
    }
    for sensor in &report.sensors {
        if !sensor.value.is_finite() {
            return Err(format!(
                "sensor {} 读数非法: {}",
                sensor.label, sensor.value
            ));
        }
        if sensor.kind == "temp" {
            if !(TEMP_MIN_C..=TEMP_MAX_C).contains(&sensor.value) {
                return Err(format!(
                    "sensor {} 温度读数越界: {}（允许 {TEMP_MIN_C}~{TEMP_MAX_C}℃）",
                    sensor.label, sensor.value
                ));
            }
        } else if sensor.value.abs() > NON_TEMP_SENSOR_ABS_LIMIT {
            return Err(format!(
                "sensor {} 读数越界: {}（|value| ≤ {NON_TEMP_SENSOR_ABS_LIMIT}）",
                sensor.label, sensor.value
            ));
        }
    }
    let collected_at = validate_collected_at(&report.collected_at, now)?;
    Ok((collected_at, trimmed))
}

/// 上报文本字段 trim 后的规范化值（校验通过后供入库统一使用）。
pub(super) struct TrimmedReport {
    pub(super) machine_id: String,
    pub(super) hostname: String,
    pub(super) os: String,
    pub(super) kernel: String,
    pub(super) arch: String,
    pub(super) agent_version: String,
}

/// 校验单个文本字段：trim 后判空 + 长度上限，通过返回 trim 后的值。
pub(super) fn check_text_field(name: &str, raw: &str, max_len: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{name} 不能为空"));
    }
    let len = trimmed.chars().count();
    if len > max_len {
        return Err(format!("{name} 超长: {len} > {max_len}"));
    }
    Ok(trimmed.to_string())
}

/// 对上报的全部文本字段逐项执行 [`check_text_field`] 校验。
pub(super) fn normalize_report(report: &AgentReport) -> Result<TrimmedReport, String> {
    Ok(TrimmedReport {
        machine_id: check_text_field("machine_id", &report.machine_id, MAX_MACHINE_ID_LEN)?,
        hostname: check_text_field("hostname", &report.hostname, MAX_HOSTNAME_LEN)?,
        os: check_text_field("os", &report.system.os, MAX_OS_LEN)?,
        kernel: check_text_field("kernel", &report.system.kernel, MAX_KERNEL_LEN)?,
        arch: check_text_field("arch", &report.system.arch, MAX_ARCH_LEN)?,
        agent_version: check_text_field(
            "agent_version",
            &report.agent_version,
            MAX_AGENT_VERSION_LEN,
        )?,
    })
}
