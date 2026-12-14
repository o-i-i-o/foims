//! 指标降采样聚合器：秒级实时读数 → 5 分钟桶（granularity=5）。
//!
//! 两层趋势存储的第一层（5min 桶 → 1h 桶）：agent 上报、SNMP/IPMI 实时与
//! 轮询路径在构造快照后同步调用 [`MetricsAggregator::ingest`]（纯内存，
//! 无 IO），后台 flush 循环每 30s 把到期桶落库 host_metrics_history
//! （granularity=5），单行 JSONB 形如 `{"cpu":{"avg","min","max","last","cnt"}}`，
//! 与 upgrade 脚本的历史回填格式一致；1h 桶（granularity=60）由定时任务
//! agent_metrics_rollup 从 5min 桶滚降生成，不经过本模块。
//!
//! 内存与落库口径：
//! - 桶内去重：不再使用主机全局水位，乱序、跨桶晚到与同秒样本均可进入
//!   对应桶；同一桶内以 collected_at + 内容指纹识别重复重放；
//! - 指标键集变化：不同顶层键（含 null 值键）合并在同一桶 JSONB 中，
//!   不再因口径切换拆出同一时间点的多行而被唯一索引丢弃；
//! - 迟到吸收：桶时间窗结束后再滞留 [`BUCKET_LINGER_SECS`] 才落库，
//!   窗口边缘的迟到样本仍能进桶；
//! - 失败重试：落库失败的批次进入有界退避队列；旧批次未结束前，同桶的
//!   迟到样本只进入待写增量，不会与重试并发写同一行；
//! - 迟到合并：已落库桶的后续增量按 cnt 加权合并 avg，min/max 取极值，
//!   last 按采样时刻比较，cnt 相加；批次 ID 用于识别已提交的重试，避免重复计数；
//! - 关闭冲刷：关闭信号到达后全量写出（含在途半截桶），重启后的新增量同样
//!   与库内已有行合并，不再丢弃停机窗口前后的同桶尾部样本。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use uuid::Uuid;

use foims_common::log_error;

/// 桶跨度（秒）：granularity=5 即 5 分钟一桶。
const BUCKET_SPAN_SECS: i64 = 300;
/// 桶滞留（秒）：时间窗结束后再等此时长才落库，吸收迟到样本。
const BUCKET_LINGER_SECS: i64 = 600;
/// flush 循环节拍（秒）。
const FLUSH_TICK_SECS: u64 = 30;

/// 单指标键在桶内的累加器（avg 落库时由 sum/cnt 求得）。
#[derive(Debug, Clone)]
struct MetricAcc {
    sum: f64,
    min: f64,
    max: f64,
    /// 桶内最大采集时刻对应的样本值；同秒后到样本覆盖，乱序旧帧不回退
    last: f64,
    /// last 对应样本的采集秒数；同秒后到覆盖，乱序旧帧不回退
    last_ts: i64,
    cnt: u64,
}

impl MetricAcc {
    fn new(v: f64, ts: i64) -> Self {
        Self {
            sum: v,
            min: v,
            max: v,
            last: v,
            last_ts: ts,
            cnt: 1,
        }
    }

    fn push(&mut self, v: f64, ts: i64) {
        self.sum += v;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        if ts >= self.last_ts {
            self.last = v;
            self.last_ts = ts;
        }
        self.cnt += 1;
    }
}

/// 一个待落库桶：累加器 + 已接受样本指纹。指纹只在桶滞留/重试期间保留，
/// 用于识别同一 collected_at 的重复上报；不同内容的同秒样本仍会计入。
#[derive(Debug, Clone)]
struct Bucket {
    accs: BTreeMap<String, MetricAcc>,
    seen: HashSet<(i64, String)>,
    /// 是否有尚未交给写批次的新帧；仅保留旧指纹的空壳不会被再次取出。
    dirty: bool,
}

impl Bucket {
    fn new() -> Self {
        Self {
            accs: BTreeMap::new(),
            seen: HashSet::new(),
            // 新建后马上会 push 首帧；空壳仅由 successor 显式创建。
            dirty: true,
        }
    }

    /// 取出旧批次后保留指纹空壳，迟到样本与重放仍可据此去重。
    fn successor(seen: HashSet<(i64, String)>) -> Self {
        Self {
            accs: BTreeMap::new(),
            seen,
            dirty: false,
        }
    }

    fn push(&mut self, ts: i64, fingerprint: String, obj: &Map<String, Value>) {
        if !self.seen.insert((ts, fingerprint)) {
            return;
        }
        self.dirty = true;
        for (key, value) in obj {
            if let Some(v) = value.as_f64().filter(|n| n.is_finite()) {
                self.accs
                    .entry(key.clone())
                    .and_modify(|acc| acc.push(v, ts))
                    .or_insert_with(|| MetricAcc::new(v, ts));
            }
        }
    }
}

/// 单主机的分桶状态。
#[derive(Debug)]
struct HostBuckets {
    /// bucket_ts（epoch 秒，按 BUCKET_SPAN_SECS 对齐）→ 尚未写入的新增量。
    /// 不同顶层键集合并入同一 JSONB，避免唯一索引令其中一种口径整行丢失。
    buckets: HashMap<i64, Bucket>,
    /// 已取出、正在写库的批次；flush future 被取消时保留到下一轮恢复。
    inflight: HashMap<i64, PendingWrite>,
    /// 落库失败后的有界重试队列。旧批次成功前，同桶新增量不得并发写库。
    retry: VecDeque<PendingWrite>,
    /// 最近一次接受样本的服务端时刻，用于回收长期无写入的主机状态。
    last_seen: DateTime<Utc>,
    /// 失败重试的最早 epoch 秒；退避期间只保留新到期桶，避免每拍重打 DB。
    retry_after: i64,
}

impl HostBuckets {
    fn new(now: DateTime<Utc>) -> Self {
        Self {
            buckets: HashMap::new(),
            inflight: HashMap::new(),
            retry: VecDeque::new(),
            last_seen: now,
            retry_after: 0,
        }
    }
}

impl Default for HostBuckets {
    fn default() -> Self {
        Self::new(Utc::now())
    }
}

/// 待写桶及其源时间窗。批次 ID 在重试期间保持不变，用于识别“数据库已提交、
/// 但客户端收到错误”的结果不确定重试；Arc 让在途表与写出列表共享同一冻结快照。
#[derive(Debug, Clone)]
struct PendingWrite {
    host_id: Uuid,
    bucket_ts: i64,
    write_id: Uuid,
    bucket: Arc<Bucket>,
}

impl PendingWrite {
    fn new(host_id: Uuid, bucket_ts: i64, bucket: Bucket) -> Self {
        Self {
            host_id,
            bucket_ts,
            write_id: Uuid::new_v4(),
            bucket: Arc::new(bucket),
        }
    }
}

/// 每轮最多取出的桶数，防止 DB 恢复后单轮无限堆积和长时间占用内存。
const FLUSH_MAX_BUCKETS: usize = 500;
/// 单主机失败重试积压上限；超出后丢弃最旧失败桶并记录错误，避免无限增长。
const RETRY_MAX_PER_HOST: usize = 1_000;
/// 主机状态空闲回收时长：足够覆盖 24h 补报窗口之外的常规迟到。
const HOST_IDLE_RECLAIM_SECS: i64 = 86_400;

/// 降采样聚合器：host_id → 分桶状态。采集路径同步喂入，flush 循环异步落库。
#[derive(Debug, Default)]
pub struct MetricsAggregator {
    hosts: DashMap<Uuid, HostBuckets>,
    /// 串行化 flush，避免并发轮次把同一桶的新增量与旧重试同时写出；
    /// future 被取消时，已选批次仍留在 HostBuckets::inflight 中供下轮恢复。
    flush_lock: tokio::sync::Mutex<()>,
}

impl MetricsAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一次原始读数（同步、纯内存）：采集路径构造快照后就地调用。
    pub fn ingest(&self, host_id: Uuid, collected_at: DateTime<Utc>, metrics: &Value) {
        let Value::Object(obj) = metrics else {
            return;
        };
        let ts = collected_at.timestamp();
        // 顶层键集 + 值作为内容指纹；显式排序，避免 serde_json 特性或构造
        // 顺序不同导致同一帧得到不同指纹。
        let mut fields: Vec<_> = obj.iter().collect();
        fields.sort_by_key(|(key, _)| *key);
        let Ok(fingerprint) = serde_json::to_string(&fields) else {
            return;
        };
        let bucket_ts = ts.div_euclid(BUCKET_SPAN_SECS) * BUCKET_SPAN_SECS;
        let now = Utc::now();
        let mut hb = self
            .hosts
            .entry(host_id)
            .or_insert_with(|| HostBuckets::new(now));
        hb.last_seen = now;
        // 旧批次取出时会把已接受指纹留给同桶的后续增量，因此网络重试期间
        // 重复上报不会再次计数；真正的新晚到样本仍正常进入新增量。
        hb.buckets
            .entry(bucket_ts)
            .or_insert_with(Bucket::new)
            .push(ts, fingerprint, obj);
    }

    /// 落库到期桶与失败重试桶（flush 循环节拍调用，滞留期内桶不动）。
    pub async fn flush(&self, pool: &PgPool, now: DateTime<Utc>) {
        self.flush_cutoff(pool, now, false).await;
        self.reclaim_idle(now);
    }

    /// 全量落库（进程关闭前调用）：不判到期并忽略失败退避，尽量写出在途桶。
    pub async fn flush_all(&self, pool: &PgPool, now: DateTime<Utc>) {
        self.flush_cutoff(pool, now, true).await;
    }

    /// 按 cutoff 限量取桶并按主机批量写入；失败块回推该主机的有界重试队列。
    async fn flush_cutoff(&self, pool: &PgPool, now: DateTime<Utc>, force: bool) {
        let _flush_guard = self.flush_lock.lock().await;
        self.recover_inflight();
        let now_ts = now.timestamp();
        let cutoff = if force {
            now_ts
        } else {
            now_ts - BUCKET_LINGER_SECS
        };
        let mut selected: Vec<PendingWrite> = Vec::new();
        for mut hb in self.hosts.iter_mut() {
            let remaining = if force {
                usize::MAX
            } else {
                FLUSH_MAX_BUCKETS.saturating_sub(selected.len())
            };
            if remaining == 0 {
                break;
            }
            let host_id = *hb.key();
            take_expired(
                &mut hb,
                host_id,
                cutoff,
                now_ts,
                force,
                remaining,
                &mut selected,
            );
        }

        // 同一主机的桶组成多行 INSERT，避免单条坏数据阻塞其他主机。
        selected.sort_by_key(|write| (write.host_id, write.bucket_ts));
        let mut start = 0usize;
        while start < selected.len() {
            let host_id = selected[start].host_id;
            let mut end = start + 1;
            while end < selected.len()
                && selected[end].host_id == host_id
                && end - start < FLUSH_INSERT_BATCH_ROWS
            {
                end += 1;
            }
            let chunk = &selected[start..end];
            match insert_batch(pool, chunk).await {
                Ok(()) => self.complete_writes(host_id, chunk),
                Err(e) => {
                    log_error!("log.agent.metrics_flush_failed", error = e);
                    self.requeue_failed(host_id, chunk, now_ts, force);
                }
            }
            start = end;
        }
    }

    /// 上一轮 flush 若在 await 中被取消，已取出的批次仍在 inflight 中；
    /// 用原批次 ID 重试，数据库可识别取消前可能已提交的写入。
    fn recover_inflight(&self) {
        for mut hb in self.hosts.iter_mut() {
            if hb.inflight.is_empty() {
                continue;
            }
            let mut recovered: Vec<PendingWrite> =
                hb.inflight.drain().map(|(_, write)| write).collect();
            recovered.sort_by_key(|write| write.bucket_ts);
            for write in recovered.into_iter().rev() {
                hb.retry.push_front(write);
            }
            hb.retry_after = 0;
        }
    }

    fn complete_writes(&self, host_id: Uuid, completed: &[PendingWrite]) {
        let Some(mut hb) = self.hosts.get_mut(&host_id) else {
            return;
        };
        for write in completed {
            let same_write = hb
                .inflight
                .get(&write.bucket_ts)
                .is_some_and(|current| current.write_id == write.write_id);
            if !same_write {
                continue;
            }
            hb.inflight.remove(&write.bucket_ts);
            if let Some(bucket) = hb.buckets.get_mut(&write.bucket_ts) {
                // 旧批次已确认落库，其指纹不再需要占位；只保留等待下一轮的
                // 新增量指纹，避免连续迟到时 seen 随历史批次无限增长。
                bucket
                    .seen
                    .retain(|fingerprint| !write.bucket.seen.contains(fingerprint));
                if !bucket.dirty {
                    hb.buckets.remove(&write.bucket_ts);
                }
            }
        }
    }

    fn requeue_failed(&self, host_id: Uuid, failed: &[PendingWrite], now_ts: i64, force: bool) {
        let Some(mut hb) = self.hosts.get_mut(&host_id) else {
            return;
        };
        if !force {
            hb.retry_after = now_ts + FLUSH_RETRY_BACKOFF_SECS;
        }
        for write in failed.iter().rev() {
            let same_write = hb
                .inflight
                .get(&write.bucket_ts)
                .is_some_and(|current| current.write_id == write.write_id);
            if same_write {
                hb.inflight.remove(&write.bucket_ts);
            }
            if hb.retry.len() >= RETRY_MAX_PER_HOST {
                // 只淘汰最旧失败批次；其对应的迟到增量仍留在 buckets，
                // 队列中不再有该时间桶后，下一轮可将增量作为新批次写出。
                let dropped = hb.retry.pop_front();
                if let Some(dropped) = &dropped
                    && hb
                        .buckets
                        .get(&dropped.bucket_ts)
                        .is_none_or(|bucket| !bucket.dirty)
                {
                    // 没有迟到增量时移除指纹空壳，避免阻止主机状态回收。
                    hb.buckets.remove(&dropped.bucket_ts);
                }
                log_error!(
                    "log.agent.metrics_retry_backlog_dropped",
                    host_id = host_id,
                    bucket_ts = dropped
                        .as_ref()
                        .map(|item| item.bucket_ts)
                        .unwrap_or_default(),
                    limit = RETRY_MAX_PER_HOST
                );
            }
            // 逆序头插可保持原取出顺序；克隆只增加 Arc 引用，批次 ID 保持不变。
            hb.retry.push_front(write.clone());
        }
    }

    /// 仅回收既无在途桶也无失败积压的长期空闲主机；删除主机的联动清理由
    /// 调用方负责，本方法不按数据库活动主机误删短期间歇上报的状态。
    fn reclaim_idle(&self, now: DateTime<Utc>) {
        self.hosts.retain(|_, hb| {
            let idle = (now - hb.last_seen).num_seconds() > HOST_IDLE_RECLAIM_SECS;
            !(idle && hb.buckets.is_empty() && hb.inflight.is_empty() && hb.retry.is_empty())
        });
    }
}

/// 单条 INSERT 的最大 host-bucket 行数（每行 4 个绑定参数）。
const FLUSH_INSERT_BATCH_ROWS: usize = 200;
/// DB 失败后的重试退避，避免每 30s 节拍持续重打故障库。
const FLUSH_RETRY_BACKOFF_SECS: i64 = 30;

/// 多行写入。新行直接插入；冲突行在事务内锁定后合并增量。每行记录最近
/// 合并的批次 ID：若前一次实际上已提交、只是响应失败，重试不会重复累加。
async fn insert_batch(pool: &PgPool, writes: &[PendingWrite]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "INSERT INTO host_metrics_history (agent_id, granularity, collected_at, metrics) VALUES ",
    );
    for (index, write) in writes.iter().enumerate() {
        if index > 0 {
            qb.push(", ");
        }
        let collected_at = DateTime::from_timestamp(write.bucket_ts, 0).ok_or_else(|| {
            sqlx::Error::Protocol(format!("非法指标桶时间戳：{}", write.bucket_ts))
        })?;
        let metrics = bucket_metrics_json(&write.bucket.accs, write.write_id);
        qb.push("(")
            .push_bind(write.host_id)
            .push(", 5, ")
            .push_bind(collected_at)
            .push(", ")
            .push_bind(metrics)
            .push(")");
    }
    qb.push(" ON CONFLICT (agent_id, granularity, collected_at) DO NOTHING");
    qb.build().execute(&mut *tx).await?;

    for write in writes {
        let Some(collected_at) = DateTime::from_timestamp(write.bucket_ts, 0) else {
            continue;
        };
        let existing = sqlx::query_scalar::<_, Value>(
            "SELECT metrics FROM host_metrics_history
             WHERE agent_id = $1 AND granularity = 5 AND collected_at = $2
             FOR UPDATE",
        )
        .bind(write.host_id)
        .bind(collected_at)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(existing) = existing {
            let merged = merge_stored_metrics(
                &existing,
                &write.bucket.accs,
                write.write_id,
                write.bucket_ts,
            )
            .map_err(sqlx::Error::Protocol)?;
            sqlx::query(
                "UPDATE host_metrics_history SET metrics = $3
                 WHERE agent_id = $1 AND granularity = 5 AND collected_at = $2",
            )
            .bind(write.host_id)
            .bind(collected_at)
            .bind(merged)
            .execute(&mut *tx)
            .await?;
        }
    }

    // 同一事务内置脏：源行和 dirty 标记要么一起提交，要么一起重试。
    // 对已存在 1h 行的小时按 host 去重，避免同批多个桶重复 UPDATE。
    let mut dirty_hours: Vec<(Uuid, i64)> = writes
        .iter()
        .map(|write| (write.host_id, write.bucket_ts.div_euclid(3_600) * 3_600))
        .collect();
    dirty_hours.sort_unstable();
    dirty_hours.dedup();
    for (host_id, hour_ts) in dirty_hours {
        let Some(hour) = DateTime::from_timestamp(hour_ts, 0) else {
            continue;
        };
        sqlx::query(
            "UPDATE host_metrics_history
             SET metrics = jsonb_set(metrics, '{_dirty}', 'true'::jsonb, true)
             WHERE agent_id = $1 AND granularity = 60 AND collected_at = $2",
        )
        .bind(host_id)
        .bind(hour)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// 取出到期桶和已到重试时间的失败桶；结果直接进入待写列表。
fn take_expired(
    hb: &mut HostBuckets,
    host_id: Uuid,
    cutoff: i64,
    now_ts: i64,
    force: bool,
    limit: usize,
    out: &mut Vec<PendingWrite>,
) {
    let before = out.len();
    if force || hb.retry_after <= now_ts {
        while out.len() - before < limit {
            let Some(write) = hb.retry.pop_front() else {
                break;
            };
            hb.inflight.insert(write.bucket_ts, write.clone());
            out.push(write);
        }
        if hb.retry.is_empty() {
            hb.retry_after = 0;
        }
    }

    let remaining = limit.saturating_sub(out.len() - before);
    let retry_pending = |hb: &HostBuckets, ts: i64| {
        hb.inflight.contains_key(&ts) || hb.retry.iter().any(|write| write.bucket_ts == ts)
    };
    let expired: Vec<i64> = hb
        .buckets
        .iter()
        // force（优雅关闭全量落库）绕过桶时间过滤：Agent 时钟略超前时，
        // 未来桶也必须写出，不能随进程退出丢失；dirty/retry_pending 约束不变。
        .filter(|(ts, bucket)| {
            (force || **ts <= cutoff) && bucket.dirty && !retry_pending(hb, **ts)
        })
        .map(|(ts, _)| *ts)
        .take(remaining)
        .collect();
    for ts in expired {
        let Some(bucket) = hb.buckets.remove(&ts) else {
            continue;
        };
        let successor = Bucket::successor(bucket.seen.clone());
        hb.buckets.insert(ts, successor);
        let write = PendingWrite::new(host_id, ts, bucket);
        hb.inflight.insert(ts, write.clone());
        out.push(write);
    }
}

const META_AGG: &str = "_foims_agg";
const META_WRITES: &str = "_foims_writes";
/// 每桶保留最近的已应用批次 ID。正常串行写入时只需少量 ID；上限用于避免
/// 长期频繁迟到让 JSON 元数据无限增长，超出后极旧批次的结果不确定重试
/// 无法再幂等识别（该窗口远大于一次 DB 故障后的重试周期）。
const WRITE_ID_HISTORY: usize = 32;

/// 桶累加器 → 落库 JSONB：`{"key":{"avg","min","max","last","cnt"}}`，
/// avg 求均值后保留 4 位小数（与 upgrade 回填脚本口径一致）。
/// `_foims_agg` 保存精确总和与 last 采样秒数，`_foims_writes` 用于重试幂等。
fn bucket_metrics_json(accs: &BTreeMap<String, MetricAcc>, write_id: Uuid) -> Value {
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

/// 将一批新增量合并到已存在的 5min 行。调用方必须已锁定该行。
fn merge_stored_metrics(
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

/// flush 常驻循环：每 30s 落库一次到期桶；关闭信号到达后全量冲刷（含在途
/// 半截桶）再退出，消除停机窗口的桶层空洞。
pub async fn run_metrics_flush_loop(
    aggregator: Arc<MetricsAggregator>,
    pool: PgPool,
    mut shutdown: ShutdownReceiver<()>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(FLUSH_TICK_SECS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = shutdown.recv() => break,
            _ = tick.tick() => aggregator.flush(&pool, Utc::now()).await,
        }
    }
    aggregator.flush_all(&pool, Utc::now()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).single().unwrap()
    }

    fn cpu_bucket(samples: &[(i64, f64)]) -> Bucket {
        let mut bucket = Bucket::new();
        for (ts, value) in samples {
            let metrics = json!({"cpu": value});
            let obj = metrics.as_object().unwrap();
            bucket.push(*ts, format!("{ts}:{value}"), obj);
        }
        bucket
    }

    #[test]
    fn 同桶样本累加均值极值与计数() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(100), &json!({"cpu": 10.0, "temp": 30.0}));
        agg.ingest(host, at(160), &json!({"cpu": 20.0, "temp": Value::Null}));
        // temp=null 只占指纹不产生数值样本；cpu 累计两样本
        let hb = agg.hosts.get(&host).unwrap();
        let cpu = &hb.buckets[&0].accs;
        assert_eq!(cpu["cpu"].cnt, 2);
        assert!((cpu["cpu"].sum - 30.0).abs() < 1e-9);
        assert_eq!(cpu["cpu"].min, 10.0);
        assert_eq!(cpu["cpu"].max, 20.0);
        assert_eq!(cpu["cpu"].last, 20.0);
        assert_eq!(cpu["temp"].cnt, 1);
    }

    #[test]
    fn 跨桶按300秒对齐归桶() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        // 299s 归 0 号桶，300s 归 300 号桶
        agg.ingest(host, at(299), &json!({"cpu": 1.0}));
        agg.ingest(host, at(300), &json!({"cpu": 2.0}));
        let hb = agg.hosts.get(&host).unwrap();
        assert!(hb.buckets.contains_key(&0));
        assert!(hb.buckets.contains_key(&300));
    }

    #[test]
    fn 乱序同秒与重复重放按桶处理() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(400), &json!({"cpu": 1.0}));
        agg.ingest(host, at(399), &json!({"cpu": 9.0}));
        agg.ingest(host, at(400), &json!({"cpu": 1.0})); // 完全重放去重
        agg.ingest(host, at(400), &json!({"cpu": 2.0})); // 同秒不同内容保留
        let hb = agg.hosts.get(&host).unwrap();
        let cpu = &hb.buckets[&300].accs["cpu"];
        assert_eq!(cpu.cnt, 3, "乱序、同秒不同内容均计入，完全重放只计一次");
        assert_eq!(cpu.last, 2.0, "同秒后到覆盖 last，乱序 399 不回退");
        assert_eq!(cpu.min, 1.0);
        assert_eq!(cpu.max, 9.0);
    }

    #[test]
    fn 跨桶晚到样本进入旧桶() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(400), &json!({"cpu": 1.0}));
        agg.ingest(host, at(700), &json!({"cpu": 2.0}));
        agg.ingest(host, at(350), &json!({"cpu": 8.0}));
        let hb = agg.hosts.get(&host).unwrap();
        assert_eq!(hb.buckets[&300].accs["cpu"].cnt, 2);
        assert_eq!(hb.buckets[&600].accs["cpu"].cnt, 1);
        assert_eq!(hb.buckets[&300].accs["cpu"].last, 1.0);
    }

    #[test]
    fn 不同指标键集合在同一桶内合并() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(100), &json!({"cpu": 1.0, "mem": 2.0}));
        agg.ingest(host, at(160), &json!({"cpu": 3.0}));
        let hb = agg.hosts.get(&host).unwrap();
        assert_eq!(hb.buckets.len(), 1);
        assert_eq!(hb.buckets[&0].accs["cpu"].cnt, 2);
        assert_eq!(hb.buckets[&0].accs["mem"].cnt, 1);
    }

    #[test]
    fn 非有限与非数值键跳过() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(
            host,
            at(100),
            &json!({"cpu": f64::NAN, "mem": "40", "disk": null, "temp": 30.0}),
        );
        let hb = agg.hosts.get(&host).unwrap();
        let accs = &hb.buckets[&0].accs;
        assert!(!accs.contains_key("cpu"));
        assert!(!accs.contains_key("mem"));
        assert!(!accs.contains_key("disk"));
        assert_eq!(accs["temp"].cnt, 1);
    }

    #[test]
    fn 到期桶与重试桶按阈值和退避取出() {
        let host = Uuid::nil();
        let mut hb = HostBuckets::default();
        hb.buckets.insert(0, Bucket::new());
        hb.buckets.insert(600, Bucket::new());
        hb.retry
            .push_back(PendingWrite::new(host, 900, Bucket::new()));
        hb.retry_after = 1_000;
        let mut taken = Vec::new();
        take_expired(&mut hb, host, 599, 500, false, 500, &mut taken);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].bucket_ts, 0);
        assert!(hb.buckets.contains_key(&600));
        assert_eq!(hb.retry.len(), 1, "退避未到不取失败队列");

        take_expired(&mut hb, host, 599, 1_000, false, 500, &mut taken);
        assert_eq!(taken.len(), 2);
        assert!(taken.iter().any(|write| write.bucket_ts == 900));
        assert!(hb.retry.is_empty());
    }

    #[test]
    fn 强制落库包含未来桶但不重复取在途与空壳() {
        let host = Uuid::nil();
        let mut hb = HostBuckets::default();
        hb.buckets.insert(600, Bucket::new());
        let mut taken = Vec::new();
        take_expired(&mut hb, host, 300, 500, false, 500, &mut taken);
        assert!(taken.is_empty(), "非 force 不取出 cutoff 之后的未来桶");

        take_expired(&mut hb, host, 300, 500, true, 500, &mut taken);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].bucket_ts, 600);
        assert!(hb.inflight.contains_key(&600));

        let mut again = Vec::new();
        take_expired(&mut hb, host, 300, 500, true, 500, &mut again);
        assert!(again.is_empty(), "同桶仍在途时不得重复选取");
    }

    #[test]
    fn 失败重试积压有上限且保留最新失败桶() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        let mut hb = HostBuckets::default();
        for ts in 0..RETRY_MAX_PER_HOST as i64 {
            hb.retry
                .push_back(PendingWrite::new(host, ts, Bucket::new()));
        }
        agg.hosts.insert(host, hb);
        let failed = vec![PendingWrite::new(
            host,
            RETRY_MAX_PER_HOST as i64 + 1,
            Bucket::new(),
        )];
        agg.requeue_failed(host, &failed, 1_000, false);
        let hb = agg.hosts.get(&host).unwrap();
        assert_eq!(hb.retry.len(), RETRY_MAX_PER_HOST);
        assert_eq!(
            hb.retry.front().unwrap().bucket_ts,
            RETRY_MAX_PER_HOST as i64 + 1
        );
        assert_eq!(hb.retry.back().unwrap().bucket_ts, 999);
        assert!(
            !hb.retry.iter().any(|write| write.bucket_ts == 0),
            "最旧失败桶被淘汰"
        );
        assert_eq!(hb.retry_after, 1_030);
    }

    #[test]
    fn 失败重试期间迟到样本独立且同桶不并发() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(400), &json!({"cpu": 10.0}));
        let mut first = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            take_expired(&mut hb, host, 300, 500, true, 500, &mut first);
        }
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].bucket.accs["cpu"].cnt, 1);
        let original_id = first[0].write_id;

        // 第一批已取出后的重放被指纹空壳吸收；新晚到样本进入新增量。
        agg.ingest(host, at(400), &json!({"cpu": 10.0}));
        agg.ingest(host, at(350), &json!({"cpu": 3.0}));
        agg.requeue_failed(host, &first, 500, false);
        let mut retry = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            assert_eq!(hb.buckets[&300].accs["cpu"].cnt, 1);
            take_expired(&mut hb, host, 300, 500, false, 500, &mut retry);
            assert!(retry.is_empty(), "退避未到不能取旧重试或同桶新增量");
            take_expired(&mut hb, host, 300, 530, false, 500, &mut retry);
        }
        assert_eq!(retry.len(), 1, "只取旧批次，不与同桶新增量并发");
        assert_eq!(retry[0].write_id, original_id);
        assert_eq!(retry[0].bucket.accs["cpu"].cnt, 1);

        // 旧批次成功；新增量仍保留，下一轮以新 ID 单独写出。
        agg.complete_writes(host, &retry);
        let mut next = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            take_expired(&mut hb, host, 300, 530, true, 500, &mut next);
        }
        assert_eq!(next.len(), 1);
        assert_ne!(next[0].write_id, original_id);
        assert_eq!(next[0].bucket.accs["cpu"].cnt, 1);
        assert!((next[0].bucket.accs["cpu"].sum - 3.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn 真实flush失败后同桶迟到样本等待原批次() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(400), &json!({"cpu": 10.0}));
        let options = "postgres://127.0.0.1:1/foims_test"
            .parse::<sqlx::postgres::PgConnectOptions>()
            .unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy_with(options);
        agg.flush_all(&pool, at(500)).await;

        let hb = agg.hosts.get(&host).unwrap();
        assert_eq!(hb.retry.len(), 1);
        let original_id = hb.retry[0].write_id;
        assert_eq!(hb.retry[0].bucket.accs["cpu"].cnt, 1);
        drop(hb);

        // 失败后迟到样本进入独立增量；下一轮仍优先取原重试且不选取同桶新增量。
        agg.ingest(host, at(350), &json!({"cpu": 3.0}));
        let mut retry = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            take_expired(&mut hb, host, 300, 500, true, 500, &mut retry);
            assert_eq!(hb.buckets[&300].accs["cpu"].cnt, 1);
        }
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].write_id, original_id);
        assert_eq!(retry[0].bucket.accs["cpu"].cnt, 1);
        pool.close().await;
    }

    #[test]
    fn 已落库桶按计数合并且重试幂等() {
        let host = Uuid::nil();
        let first = PendingWrite::new(host, 300, cpu_bucket(&[(400, 10.0)]));
        let first_json = bucket_metrics_json(&first.bucket.accs, first.write_id);
        let delta = cpu_bucket(&[(350, 3.0), (450, 20.0)]);

        let merge_id = Uuid::new_v4();
        let merged = merge_stored_metrics(&first_json, &delta.accs, merge_id, 300).unwrap();
        let cpu = &merged["cpu"];
        assert_eq!(cpu["cnt"], json!(3));
        assert_eq!(cpu["avg"], json!(11.0));
        assert_eq!(cpu["min"], json!(3.0));
        assert_eq!(cpu["max"], json!(20.0));
        assert_eq!(cpu["last"], json!(20.0));

        // 同一批次结果不确定后的重试：原样返回，不重复累加。
        let retried = merge_stored_metrics(&merged, &delta.accs, merge_id, 300).unwrap();
        assert_eq!(retried, merged);

        // 后续批次写入后，较早批次的结果不确定重试仍可识别。
        let second_id = Uuid::new_v4();
        let second =
            merge_stored_metrics(&merged, &cpu_bucket(&[(460, 40.0)]).accs, second_id, 300)
                .unwrap();
        let retried_first = merge_stored_metrics(&second, &delta.accs, merge_id, 300).unwrap();
        assert_eq!(retried_first, second);
        assert_eq!(retried_first["cpu"]["cnt"], json!(4));

        // 旧格式没有精确总和/last_ts，仍可按 cnt 加权合并。
        let mut legacy = first_json.clone();
        let legacy_obj = legacy.as_object_mut().unwrap();
        legacy_obj.remove(META_AGG);
        legacy_obj.remove(META_WRITES);
        let merged_legacy =
            merge_stored_metrics(&legacy, &delta.accs, Uuid::new_v4(), 300).unwrap();
        assert_eq!(merged_legacy["cpu"]["cnt"], json!(3));
        assert_eq!(merged_legacy["cpu"]["avg"], json!(11.0));
        assert_eq!(merged_legacy["cpu"]["last"], json!(20.0));

        // 新格式已有精确采样时刻：只合并更旧的乱序样本时 last 保持不变。
        let older_only = cpu_bucket(&[(350, 3.0)]);
        let older_merged =
            merge_stored_metrics(&first_json, &older_only.accs, Uuid::new_v4(), 300).unwrap();
        assert_eq!(older_merged["cpu"]["last"], json!(10.0));
        assert_eq!(older_merged["cpu"]["cnt"], json!(2));
    }

    #[test]
    fn 取消恢复保留原批次且不重复选取新桶() {
        let agg = MetricsAggregator::new();
        let host = Uuid::nil();
        agg.ingest(host, at(400), &json!({"cpu": 10.0}));
        let mut first = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            take_expired(&mut hb, host, 300, 500, true, 500, &mut first);
        }
        let original_id = first[0].write_id;
        agg.recover_inflight();
        let mut retry = Vec::new();
        {
            let mut hb = agg.hosts.get_mut(&host).unwrap();
            take_expired(&mut hb, host, 300, 500, true, 500, &mut retry);
        }
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].write_id, original_id);
        assert_eq!(retry[0].bucket.accs["cpu"].cnt, 1);
    }

    #[test]
    fn 落库json结构与均值舍入() {
        let mut accs = BTreeMap::new();
        accs.insert(
            "cpu".to_string(),
            MetricAcc {
                sum: 10.0,
                min: 4.0,
                max: 6.0,
                last: 6.0,
                last_ts: 100,
                cnt: 2,
            },
        );
        let metrics = bucket_metrics_json(&accs, Uuid::nil());
        let cpu = metrics["cpu"].as_object().unwrap();
        assert_eq!(cpu.len(), 5);
        assert_eq!(cpu["avg"], json!(5.0));
        assert_eq!(cpu["min"], json!(4.0));
        assert_eq!(cpu["max"], json!(6.0));
        assert_eq!(cpu["last"], json!(6.0));
        assert_eq!(cpu["cnt"], json!(2));
        // 1/3 均值保留 4 位小数
        assert_eq!(round4(1.0 / 3.0), 0.3333);
    }
}
