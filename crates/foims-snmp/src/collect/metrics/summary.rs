//! 资源使用率与温度聚合纯函数。

use super::types::{DiskRow, SensorRow};

const SENSOR_KIND_TEMP: &str = "temp";

/// 内存使用率（%）：total 缺失/为 0 → None，结果钳制 [0, 100]。
pub fn mem_usage_pct(mem: Option<(u64, u64)>) -> Option<f64> {
    let (total, used) = mem?;
    if total == 0 {
        return None;
    }
    Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// 磁盘使用率（%）：各盘 used/total 取最大值，无有效项 → None。
pub fn disk_usage_pct(disks: &[DiskRow]) -> Option<f64> {
    disks
        .iter()
        .filter(|d| d.total > 0)
        .map(|d| (d.used as f64 / d.total as f64 * 100.0).clamp(0.0, 100.0))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}

/// 最高温度：kind == "temp" 的传感器中取最大，无有效读数 → None
///（电压/风扇等其他类型不参与温度口径）。
pub fn max_temp(sensors: &[SensorRow]) -> Option<f64> {
    sensors
        .iter()
        .filter(|s| s.kind == SENSOR_KIND_TEMP)
        .map(|s| s.value)
        .filter(|v| v.is_finite())
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}
