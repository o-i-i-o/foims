//! 桶累加器到 host_metrics_history JSONB 的编码。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::json::{META_AGG, META_WRITES, round4};
use super::state::MetricAcc;

/// 桶累加器 → 落库 JSONB：`{"key":{"avg","min","max","last","cnt"}}`，
/// avg 求均值后保留 4 位小数（与 upgrade 回填脚本口径一致）。
/// `_foims_agg` 保存精确总和与 last 采样秒数，`_foims_writes` 用于重试幂等。
pub(super) fn bucket_metrics_json(accs: &BTreeMap<String, MetricAcc>, write_id: Uuid) -> Value {
    let mut out = Map::with_capacity(accs.len() + 2);
    let mut agg_meta = Map::with_capacity(accs.len());
    for (key, acc) in accs {
        out.insert(
            key.clone(),
            json!({
                "avg": round4(acc.sum / acc.cnt as f64),
                "min": acc.min,
                "max": acc.max,
                "last": acc.last,
                "cnt": acc.cnt,
            }),
        );
        agg_meta.insert(key.clone(), json!({"sum": acc.sum, "last_ts": acc.last_ts}));
    }
    out.insert(META_AGG.to_string(), Value::Object(agg_meta));
    out.insert(META_WRITES.to_string(), json!([write_id]));
    Value::Object(out)
}
