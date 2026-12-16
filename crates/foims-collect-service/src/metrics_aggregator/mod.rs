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
//!   对应桶；同一桶内以 collected_at + 内容指纹识别重复重放。seen 在写批次
//!   完成后仍保留两天，覆盖迟到 replay/recover 代喂；这依赖 UDS 单实例前提，
//!   不是跨进程去重。崩溃恢复由 DB pending 帧与指标/aggregated 同事务负责；
//! - 指标键集变化：不同顶层键（含 null 值键）合并在同一桶 JSONB 中，
//!   不再因口径切换拆出同一时间点的多行而被唯一索引丢弃；
//! - 迟到吸收：桶时间窗结束后再滞留 [`BUCKET_LINGER_SECS`] 才落库，
//!   窗口边缘的迟到样本仍能进桶；
//! - 失败重试：落库失败的批次进入有界退避队列；旧批次未结束前，同桶的
//!   迟到样本只进入待写增量，不会与重试并发写同一行；
//! - 主机删除：落库遇外键失败说明 `monitored_hosts` 行已不在（删除主机、设备
//!   级联清理或换新 id 重注册），整机内存状态直接丢弃，不再无限重试；
//! - 迟到合并：已落库桶的后续增量按 cnt 加权合并 avg，min/max 取极值，
//!   last 按采样时刻比较，cnt 相加；批次 ID 用于识别已提交的重试，避免重复计数；
//! - 关闭冲刷：关闭信号到达后全量写出（含在途半截桶），重启后的新增量同样
//!   与库内已有行合并，不再丢弃停机窗口前后的同桶尾部样本。

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use uuid::Uuid;

use foims_common::{log_error, log_warn};

mod encode;
mod json;
mod state;
mod write;

pub(crate) use json::round4;
use state::{Bucket, FlushMode, HostBuckets, PendingWrite};
use write::{
    FLUSH_INSERT_BATCH_ROWS, FLUSH_RETRY_BACKOFF_SECS, insert_batch, is_host_missing, take_expired,
};

/// 桶跨度（秒）：granularity=5 即 5 分钟一桶。
const BUCKET_SPAN_SECS: i64 = 300;
/// 桶滞留（秒）：时间窗结束后再等此时长才落库，吸收迟到样本。
const BUCKET_LINGER_SECS: i64 = 600;
/// flush 循环节拍（秒）。
const FLUSH_TICK_SECS: u64 = 30;
/// 关闭时总排空预算：包含数据库调用与失败重试，超时仍有未写出批次则记录。
const SHUTDOWN_DRAIN_TIMEOUT_SECS: u64 = 10;
/// 关闭排空期间的失败重试间隔，避免故障库被无间隔重打。
const SHUTDOWN_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// 每轮最多取出的桶数，防止 DB 恢复后单轮无限堆积和长时间占用内存。
const FLUSH_MAX_BUCKETS: usize = 500;
/// 单主机失败重试积压上限；超出后丢弃最旧失败桶并记录错误，避免无限增长。
const RETRY_MAX_PER_HOST: usize = 1_000;
/// 已写桶的 seen/空壳保留期：与 DB 帧去重记录一致，覆盖迟到补喂窗口。
const BUCKET_SEEN_RETENTION_SECS: i64 = 2 * 86_400;
/// 主机状态空闲回收时长：足够覆盖 24h 补报窗口之外的常规迟到。
const HOST_IDLE_RECLAIM_SECS: i64 = 86_400;
/// 删除主机后的迟到上报抑制窗口；覆盖在途请求与数据库删除竞态，之后允许同 ID 重用。
const RETIRED_HOST_TTL_SECS: i64 = 86_400;

/// 降采样聚合器：host_id → 分桶状态。采集路径同步喂入，flush 循环异步落库。
#[derive(Debug, Default)]
pub struct MetricsAggregator {
    hosts: DashMap<Uuid, HostBuckets>,
    /// 已删除主机的短期墓碑：迟到帧不得重建桶或失败重试队列。
    retired: DashMap<Uuid, DateTime<Utc>>,
    /// 串行化 flush，避免并发轮次把同一桶的新增量与旧重试同时写出；
    /// future 被取消时，已选批次仍留在 HostBuckets::inflight 中供下轮恢复。
    flush_lock: tokio::sync::Mutex<()>,
}

impl MetricsAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一次无帧记录的采集读数（SNMP/IPMI）。
    pub fn ingest(&self, host_id: Uuid, collected_at: DateTime<Utc>, metrics: &Value) {
        self.push_frame(host_id, collected_at, metrics, None);
    }

    /// 喂入一帧 Agent 趋势；frame_hash 随写批次落库后确认 aggregated。
    pub fn ingest_agent_frame(
        &self,
        host_id: Uuid,
        collected_at: DateTime<Utc>,
        metrics: &Value,
        frame_hash: Vec<u8>,
    ) {
        self.push_frame(host_id, collected_at, metrics, Some(frame_hash));
    }

    fn push_frame(
        &self,
        host_id: Uuid,
        collected_at: DateTime<Utc>,
        metrics: &Value,
        frame_hash: Option<Vec<u8>>,
    ) {
        let Value::Object(obj) = metrics else {
            return;
        };
        let ts = collected_at.timestamp();
        // 顶层键集 + 值作为内容指纹；显式排序，避免 serde_json 特性或构造
        // 顺序不同导致同一帧得到不同指纹。
        let mut fields: Vec<_> = obj.iter().collect();
        fields.sort_by_key(|(key, _)| *key);
        let Ok(mut fingerprint) = serde_json::to_string(&fields) else {
            return;
        };
        if let Some(frame_hash) = &frame_hash {
            // Agent 每个帧哈希代表一次独立上报：即使趋势值完全相同，也要各计
            // 一次样本并随同一 delta 确认。SNMP/IPMI 无帧哈希，口径不变。
            fingerprint.push_str(
                &frame_hash
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>(),
            );
        }
        let bucket_ts = ts.div_euclid(BUCKET_SPAN_SECS) * BUCKET_SPAN_SECS;
        let now = Utc::now();
        // 先持有 host entry 再查墓碑；remove_host 不持有该 entry 调 remove，
        // 因而不会形成 DashMap 同分片重入死锁。
        let retired = {
            let mut hb = self
                .hosts
                .entry(host_id)
                .or_insert_with(|| HostBuckets::new(now));
            if self.retired.contains_key(&host_id) {
                true
            } else {
                hb.last_seen = now;
                // 旧批次取出时会把已接受指纹留给同桶的后续增量，因此网络重试期间
                // 重复上报不会再次计数；真正的新晚到样本仍正常进入新增量。
                hb.buckets
                    .entry(bucket_ts)
                    .or_insert_with(Bucket::new)
                    .push(ts, fingerprint, obj, frame_hash);
                false
            }
        };
        if retired {
            // 释放 entry 后再删除，避免 DashMap 同分片重入。墓碑若刚好过期，
            // 不能误删其间新建的非空状态，只移除没有任何桶的空壳。
            self.hosts.remove_if(&host_id, |_, hb| {
                hb.buckets.is_empty() && hb.inflight.is_empty() && hb.retry.is_empty()
            });
        }
    }

    /// 删除主机后立即丢弃全部未确认桶，并抑制短期迟到上报。
    pub fn remove_host(&self, host_id: Uuid) {
        self.retired.insert(host_id, Utc::now());
        self.hosts.remove(&host_id);
    }

    /// 落库到期桶与失败重试桶（flush 循环节拍调用，滞留期内桶不动）。
    pub async fn flush(&self, pool: &PgPool, now: DateTime<Utc>) {
        self.flush_cutoff(pool, now, FlushMode::Scheduled).await;
        self.reclaim_idle(now);
    }

    /// 全量落库（进程关闭前调用）：不判到期并忽略失败退避，尽量写出在途桶。
    pub async fn flush_all(&self, pool: &PgPool, now: DateTime<Utc>) {
        self.flush_cutoff(pool, now, FlushMode::Shutdown).await;
    }

    /// 按 cutoff 限量取桶并按主机批量写入；失败块回推该主机的有界重试队列。
    async fn flush_cutoff(&self, pool: &PgPool, now: DateTime<Utc>, mode: FlushMode) {
        let _flush_guard = self.flush_lock.lock().await;
        self.recover_inflight();
        let now_ts = now.timestamp();
        let cutoff = if mode.bypass_time_gates() {
            now_ts
        } else {
            now_ts - BUCKET_LINGER_SECS
        };
        let mut selected: Vec<PendingWrite> = Vec::new();
        for mut hb in self.hosts.iter_mut() {
            let remaining = if mode.bypass_time_gates() {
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
                mode,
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
                Err(e) if is_host_missing(&e) => {
                    // 主机行已被删除（含设备级联清理与删除后换新 id 重注册）：
                    // 该主机的历史行随之清理，内存桶不可能再写入。丢弃整机状态，
                    // 否则失败重试队列永不排空，每拍都重复外键报错并把主机状态
                    // 永久钉在内存里。
                    if let Some((_, hb)) = self.hosts.remove(&host_id) {
                        log_warn!(
                            "log.agent.metrics_host_removed",
                            host_id = host_id,
                            buckets = hb.buckets.len() + hb.inflight.len() + hb.retry.len()
                        );
                    }
                }
                Err(e) => {
                    log_error!("log.agent.metrics_flush_failed", error = e);
                    self.requeue_failed(host_id, chunk, now_ts, mode);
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
            // 保留 successor 及其全部 seen，即使没有新增量也不删除空壳。
            // 单进程内 T1 首喂、T2 replay/recover 代喂及 flush 完成后的再次
            // 重放都会被同一指纹吸收；空壳由两天保留期清理。
        }
    }

    fn requeue_failed(&self, host_id: Uuid, failed: &[PendingWrite], now_ts: i64, mode: FlushMode) {
        let Some(mut hb) = self.hosts.get_mut(&host_id) else {
            return;
        };
        if mode == FlushMode::Scheduled {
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
                // 优先淘汰最旧的 SNMP/IPMI 批次。Agent 批次携带尚未确认的
                // 帧哈希，淘汰会同时丢失指标与恢复依据，不能作为容量牺牲品。
                let victim = hb
                    .retry
                    .iter()
                    .position(|queued| queued.frame_hashes.is_empty());
                if let Some(position) = victim {
                    let dropped = hb.retry.remove(position);
                    if let Some(dropped) = &dropped {
                        Self::cleanup_dropped_retry_bucket(&mut hb, dropped);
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
                } else if write.frame_hashes.is_empty() {
                    // 队列全是 Agent 批次时，只允许丢弃当前无哈希的非 Agent 批次。
                    Self::cleanup_dropped_retry_bucket(&mut hb, write);
                    log_error!(
                        "log.agent.metrics_retry_backlog_dropped",
                        host_id = host_id,
                        bucket_ts = write.bucket_ts,
                        limit = RETRY_MAX_PER_HOST
                    );
                    continue;
                } else {
                    // Agent 数据优先于内存上限：临时超限也必须保留并显式报错。
                    log_error!(
                        "log.agent.metrics_flush_failed",
                        error = "agent retry queue exceeds limit; retaining frame hashes",
                        host_id = host_id,
                        limit = RETRY_MAX_PER_HOST
                    );
                }
            }
            // 逆序头插可保持原取出顺序；克隆只增加 Arc 引用，批次 ID 保持不变。
            hb.retry.push_front(write.clone());
        }
    }

    /// 被淘汰批次没有迟到增量时移除空桶；seen 空壳可继续保留到统一过期清理。
    fn cleanup_dropped_retry_bucket(hb: &mut HostBuckets, dropped: &PendingWrite) {
        if hb
            .buckets
            .get(&dropped.bucket_ts)
            .is_some_and(|bucket| !bucket.dirty)
            && !hb.inflight.contains_key(&dropped.bucket_ts)
            && !hb
                .retry
                .iter()
                .any(|write| write.bucket_ts == dropped.bucket_ts)
        {
            hb.buckets.remove(&dropped.bucket_ts);
        }
    }

    /// 测试读取指定指标已接受的样本数（跨当前内存桶求和）。
    #[cfg(test)]
    pub(crate) fn metric_sample_count_for_test(&self, host_id: Uuid, metric: &str) -> u64 {
        self.hosts
            .get(&host_id)
            .map(|host| {
                host.buckets
                    .values()
                    .filter_map(|bucket| bucket.accs.get(metric))
                    .map(|acc| acc.cnt)
                    .sum()
            })
            .unwrap_or(0)
    }

    /// 是否还有未确认写入：新增量、在途批次或失败重试队列。
    pub fn has_pending_writes(&self) -> bool {
        self.hosts.iter().any(|hb| {
            !(hb.inflight.is_empty()
                && hb.retry.is_empty()
                && !hb.buckets.values().any(|bucket| bucket.dirty))
        })
    }

    /// 关闭时在 deadline 前反复全量冲刷；每轮恢复取消遗留的 inflight，
    /// Shutdown 模式忽略重试退避。返回是否已全部确认落库。
    pub async fn drain_until(&self, pool: &PgPool, deadline: tokio::time::Instant) -> bool {
        loop {
            // 单次数据库调用也受总 deadline 约束；取消后批次留在 inflight，
            // 不会从内存状态中凭空消失。
            if tokio::time::timeout_at(deadline, self.flush_all(pool, Utc::now()))
                .await
                .is_err()
            {
                // 超时取消的 future 可能已完成最后一批；按实际状态如实汇报。
                return !self.has_pending_writes();
            }
            if !self.has_pending_writes() {
                return true;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return false;
            }
            tokio::time::sleep(SHUTDOWN_RETRY_INTERVAL.min(deadline - now)).await;
        }
    }

    /// 回收过期删除墓碑，以及既无在途桶也无失败积压的长期空闲主机；
    /// 不按数据库活动状态清理，避免误删短期间歇上报的内存分桶。主机行删除后
    /// 的残留状态由 flush 的外键失败分支整体丢弃（见 [`Self::flush_cutoff`]），
    /// 不依赖删除方逐点通知。
    fn reclaim_idle(&self, now: DateTime<Utc>) {
        self.retired.retain(|_, deleted_at| {
            now - *deleted_at < chrono::Duration::seconds(RETIRED_HOST_TTL_SECS)
        });
        let seen_cutoff = now.timestamp() - BUCKET_SEEN_RETENTION_SECS;
        self.hosts.retain(|host_id, hb| {
            if self.retired.contains_key(host_id) {
                return false;
            }
            hb.buckets.retain(|bucket_ts, bucket| {
                let confirmed = !bucket.dirty
                    && !hb.inflight.contains_key(bucket_ts)
                    && !hb.retry.iter().any(|write| write.bucket_ts == *bucket_ts);
                !confirmed || *bucket_ts > seen_cutoff
            });
            let idle = (now - hb.last_seen).num_seconds() > HOST_IDLE_RECLAIM_SECS;
            !(idle && hb.buckets.is_empty() && hb.inflight.is_empty() && hb.retry.is_empty())
        });
    }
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(SHUTDOWN_DRAIN_TIMEOUT_SECS);
    if !aggregator.drain_until(&pool, deadline).await {
        log_error!(
            "log.agent.metrics_flush_failed",
            error = "shutdown drain deadline exceeded",
            timeout_secs = SHUTDOWN_DRAIN_TIMEOUT_SECS
        );
    }
}

#[cfg(test)]
mod tests;
