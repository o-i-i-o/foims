//! 桶累加器与 host_metrics_history JSONB 的编码、幂等合并。
//! 字段名和 `_foims_agg`/`_foims_writes` 元数据是既有线上格式，不得改名。

use std::collections::BTreeMap;

use serde_json::{Value, json};
use uuid::Uuid;

use super::state::MetricAcc;

pub(super) const META_AGG: &str = "_foims_agg";
pub(super) const META_WRITES: &str = "_foims_writes";
/// 每桶保留最近的已应用批次 ID。正常串行写入时只需少量 ID；上限用于避免
/// 长期频繁迟到让 JSON 元数据无限增长，超出后极旧批次的结果不确定重试
/// 无法再幂等识别（该窗口远大于一次 DB 故障后的重试周期）。
const WRITE_ID_HISTORY: usize = 32;

/// 将一批新增量合并到已存在的 5min 行。调用方必须已锁定该行。
pub(super) fn merge_stored_metrics(
    existing: &Value,
    delta: &BTreeMap<String, MetricAcc>,
    write_id: Uuid,
    bucket_ts: i64,
) -> Result<Value, String> {
    let Some(row) = existing.as_object() else {
        return Err("历史指标行不是 JSON 对象".to_string());
    };
    let write_id = write_id.to_string();
    let mut applied_writes: Vec<Value> = row
        .get(META_WRITES)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if applied_writes
        .iter()
        .any(|applied| applied.as_str() == Some(write_id.as_str()))
    {
        // 同一批次已提交，当前只是结果未知后的重试。
        return Ok(existing.clone());
    }

    let old_agg = row.get(META_AGG).and_then(Value::as_object);
    let mut merged = row.clone();
    let mut merged_agg = old_agg.cloned().unwrap_or_default();
    for (key, addition) in delta {
        let Some(previous) = row.get(key) else {
            merged.insert(
                key.clone(),
                json!({
                    "avg": round4(addition.sum / addition.cnt as f64),
                    "min": addition.min,
                    "max": addition.max,
                    "last": addition.last,
                    "cnt": addition.cnt,
                }),
            );
            merged_agg.insert(
                key.clone(),
                json!({"sum": addition.sum, "last_ts": addition.last_ts}),
            );
            continue;
        };

        let old_cnt = previous
            .get("cnt")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("历史指标 {key} 缺少有效 cnt"))?;
        if old_cnt == 0 {
            return Err(format!("历史指标 {key} 的 cnt 为 0"));
        }
        let old_avg = previous
            .get("avg")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("历史指标 {key} 缺少有效 avg"))?;
        let old_min = previous
            .get("min")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("历史指标 {key} 缺少有效 min"))?;
        let old_max = previous
            .get("max")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("历史指标 {key} 缺少有效 max"))?;
        let old_last = previous
            .get("last")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("历史指标 {key} 缺少有效 last"))?;
        let metadata = old_agg.and_then(|meta| meta.get(key));
        let old_sum = metadata
            .and_then(|meta| meta.get("sum"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .unwrap_or(old_avg * old_cnt as f64);
        // 旧格式没有 last_ts，无法还原先后；以桶起点为下界，按本批到达顺序
        // 合并。新写入行带有精确 last_ts，可正确拒绝乱序旧帧回退 last。
        let old_last_ts = metadata
            .and_then(|meta| meta.get("last_ts"))
            .and_then(Value::as_i64)
            .unwrap_or(bucket_ts);
        let cnt = old_cnt
            .checked_add(addition.cnt)
            .ok_or_else(|| format!("指标 {key} 的 cnt 溢出"))?;
        let sum = old_sum + addition.sum;
        if !sum.is_finite() {
            return Err(format!("指标 {key} 的累计总和溢出"));
        }
        let (last, last_ts) = if addition.last_ts >= old_last_ts {
            (addition.last, addition.last_ts)
        } else {
            (old_last, old_last_ts)
        };
        merged.insert(
            key.clone(),
            json!({
                "avg": round4(sum / cnt as f64),
                "min": old_min.min(addition.min),
                "max": old_max.max(addition.max),
                "last": last,
                "cnt": cnt,
            }),
        );
        merged_agg.insert(key.clone(), json!({"sum": sum, "last_ts": last_ts}));
    }
    applied_writes.push(json!(write_id));
    if applied_writes.len() > WRITE_ID_HISTORY {
        let remove = applied_writes.len() - WRITE_ID_HISTORY;
        applied_writes.drain(0..remove);
    }
    merged.insert(META_AGG.to_string(), Value::Object(merged_agg));
    merged.insert(META_WRITES.to_string(), Value::Array(applied_writes));
    Ok(Value::Object(merged))
}

/// 保留 4 位小数（就近舍入）。
pub(crate) fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}
