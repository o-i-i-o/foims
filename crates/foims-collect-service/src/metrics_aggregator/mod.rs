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

    /// 仅回收既无在途桶也无失败积压的长期空闲主机，本方法不按数据库活动主机
    /// 误删短期间歇上报的状态。主机行删除后的残留状态由 flush 的外键失败分支
    /// 整体丢弃（见 [`Self::flush_cutoff`]），不依赖删除方逐点通知。
    fn reclaim_idle(&self, now: DateTime<Utc>) {
        self.hosts.retain(|_, hb| {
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
    aggregator.flush_all(&pool, Utc::now()).await;
}

#[cfg(test)]
mod tests;
