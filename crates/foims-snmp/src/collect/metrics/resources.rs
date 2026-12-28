//! profile 资源读数到趋势磁盘/传感器行的映射。

use super::types::{DiskRow, SensorRow, TrendResources};
use crate::collect::resource::{IndexCache, ResourceReader};
use crate::core::SnmpReader;
use crate::vendor::model::SensorKind;

const SENSOR_KIND_TEMP: &str = "temp";

/// 解释资源组采集计划（每轮全新 [`IndexCache`]，一遍走完；行级缓存仅
/// 单轮内复用），并从缓存取回本轮 UCD CPU 计数器写回状态。
///
/// 实时路径（live/collector.rs）跨轮复用缓存；趋势路径 5 分钟一轮，
/// 无跨轮缓存价值，候选回退语义由解释器保证。
pub async fn read_resources<R: SnmpReader>(
    reader: &ResourceReader<'_, R>,
    cache: &IndexCache,
) -> TrendResources {
    // IndexCache 跨轮复用时，核数观测也必须按轮重新采集。
    cache.clear_hr_processor_cores();
    let cpu_usage_pct = reader
        .cpu()
        .await
        .into_iter()
        .map(|r| r.usage_pct)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m: f64| m.max(v))));
    // UCD 计数器成功时 CPU 族提前返回，核数仍需按原口径补采一次；若 CPU
    // 族已走过 hrProcessor 候选，这里直接复用其结果，不会重复 walk。
    let cores = reader.ensure_hr_processor_cores().await.filter(|n| *n > 0);
    let (mem_total, mem_used, mem_usage_pct) = match reader.mem().await {
        Some(m) => {
            let used = m.used.or_else(|| {
                m.total
                    .zip(m.free)
                    .map(|(total, free)| total.saturating_sub(free))
            });
            // 仅百分比口径（total 缺失）时读数只有 usage_percent，字节口径
            // 的使用率由消费方按 total/used 聚合
            let pct = if m.total.is_none() {
                m.usage_percent
            } else {
                None
            };
            (m.total, used, pct)
        }
        None => (None, None, None),
    };
    let disks = reader
        .storage()
        .await
        .into_iter()
        .filter_map(|d| {
            let name = d.name.unwrap_or(d.index);
            // used 缺失时整行丢弃：按 0 计会让面板显示虚假的 0% 使用率
            let total = d.total?;
            let used = d.used?;
            (total > 0).then_some(DiskRow {
                name,
                total,
                used,
                read_iops: None,
                write_iops: None,
            })
        })
        .collect();
    let mut sensors: Vec<SensorRow> = reader
        .sensors()
        .await
        .into_iter()
        .map(|s| SensorRow {
            label: s.name.unwrap_or(s.index),
            kind: sensor_kind_key(s.kind),
            value: s.value,
            unit: s.unit,
        })
        .collect();
    // 趋势温度：多数 profile 仅声明 temp 族（无 sensors），须单独读取并合并；
    // generic 的 sensors 已含温度类型，同标签不重复追加
    let mut seen_temp: std::collections::BTreeSet<String> = sensors
        .iter()
        .filter(|s| s.kind == SENSOR_KIND_TEMP)
        .map(|s| s.label.clone())
        .collect();
    for t in reader.temp().await {
        let label = t.name.clone().unwrap_or_else(|| t.index.clone());
        if seen_temp.insert(label.clone()) {
            sensors.push(SensorRow {
                label,
                kind: SENSOR_KIND_TEMP.to_string(),
                value: t.celsius,
                unit: "℃",
            });
        }
    }
    let (cpu_counters_attempted, cpu_counters) = cache.take_cpu_counter_result();
    TrendResources {
        cpu_usage_pct,
        mem_total,
        mem_used,
        mem_usage_pct,
        disks,
        sensors,
        cpu_counters_attempted,
        cpu_counters,
        cores,
    }
}

/// 传感器类型 → 报告契约词表：温度固定 "temp"（与 agent 上报一致，
/// ingest/前端按该值筛温度），其余取解释器类型键。
fn sensor_kind_key(kind: SensorKind) -> String {
    if kind == SensorKind::Temperature {
        SENSOR_KIND_TEMP.to_string()
    } else {
        kind.key().to_string()
    }
}
