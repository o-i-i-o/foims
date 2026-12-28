//! 聚合桶、主机重试队列与冻结写批次的内存状态。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

/// 落库时机：定时任务遵守迟到滞留与失败退避；进程关闭时绕过时间门，
/// 尽量写出全部在途桶，包括时钟略超前的未来桶。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FlushMode {
    Scheduled,
    Shutdown,
}

impl FlushMode {
    pub(super) fn bypass_time_gates(self) -> bool {
        self == Self::Shutdown
    }
}

/// 单指标键在桶内的累加器（avg 落库时由 sum/cnt 求得）。
#[derive(Debug, Clone)]
pub(super) struct MetricAcc {
    pub(super) sum: f64,
    pub(super) min: f64,
    pub(super) max: f64,
    /// 桶内最大采集时刻对应的样本值；同秒后到样本覆盖，乱序旧帧不回退
    pub(super) last: f64,
    /// last 对应样本的采集秒数；同秒后到覆盖，乱序旧帧不回退
    pub(super) last_ts: i64,
    pub(super) cnt: u64,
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
pub(super) struct Bucket {
    pub(super) accs: BTreeMap<String, MetricAcc>,
    pub(super) seen: HashSet<(i64, String)>,
    /// 尚未随写批次确认的 agent 帧哈希；与内容指纹独立，重复内容也须标记。
    pub(super) frame_hashes: Vec<Vec<u8>>,
    /// 是否有尚未交给写批次的新帧；仅保留旧指纹的空壳不会被再次取出。
    pub(super) dirty: bool,
}

impl Bucket {
    pub(super) fn new() -> Self {
        Self {
            accs: BTreeMap::new(),
            seen: HashSet::new(),
            frame_hashes: Vec::new(),
            // 新建后马上会 push 首帧；空壳仅由 successor 显式创建。
            dirty: true,
        }
    }

    /// 取出旧批次后保留指纹空壳；写完成后也不清除 seen，直到桶过期清理。
    pub(super) fn successor(seen: HashSet<(i64, String)>) -> Self {
        Self {
            accs: BTreeMap::new(),
            seen,
            // 已取出的哈希属于冻结写批次；successor 只继承内容 seen。
            frame_hashes: Vec::new(),
            dirty: false,
        }
    }

    pub(super) fn push(
        &mut self,
        ts: i64,
        fingerprint: String,
        obj: &Map<String, Value>,
        frame_hash: Option<Vec<u8>>,
    ) {
        if !self.seen.insert((ts, fingerprint)) {
            // 重复帧不产生指标 delta，也不把已冻结的哈希挂到新批次。
            return;
        }
        if let Some(frame_hash) = frame_hash {
            self.frame_hashes.push(frame_hash);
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
pub(super) struct HostBuckets {
    /// bucket_ts（epoch 秒，按 BUCKET_SPAN_SECS 对齐）→ 尚未写入的新增量。
    /// 不同顶层键集合并入同一 JSONB，避免唯一索引令其中一种口径整行丢失。
    pub(super) buckets: HashMap<i64, Bucket>,
    /// 已取出、正在写库的批次；flush future 被取消时保留到下一轮恢复。
    pub(super) inflight: HashMap<i64, PendingWrite>,
    /// 落库失败后的有界重试队列。旧批次成功前，同桶新增量不得并发写库。
    pub(super) retry: VecDeque<PendingWrite>,
    /// 最近一次接受样本的服务端时刻，用于回收长期无写入的主机状态。
    pub(super) last_seen: DateTime<Utc>,
    /// 失败重试的最早 epoch 秒；退避期间只保留新到期桶，避免每拍重打 DB。
    pub(super) retry_after: i64,
}

impl HostBuckets {
    pub(super) fn new(now: DateTime<Utc>) -> Self {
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
pub(super) struct PendingWrite {
    pub(super) host_id: Uuid,
    pub(super) bucket_ts: i64,
    pub(super) write_id: Uuid,
    pub(super) bucket: Arc<Bucket>,
    /// 从 Bucket 冻结的 agent 帧哈希；重试和成功确认都以该快照为准。
    pub(super) frame_hashes: Vec<Vec<u8>>,
}

impl PendingWrite {
    pub(super) fn new(host_id: Uuid, bucket_ts: i64, bucket: Bucket) -> Self {
        Self {
            host_id,
            bucket_ts,
            write_id: Uuid::new_v4(),
            frame_hashes: bucket.frame_hashes.clone(),
            bucket: Arc::new(bucket),
        }
    }
}
