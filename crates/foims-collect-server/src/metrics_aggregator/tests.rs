use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::encode::bucket_metrics_json;
use super::json::{META_AGG, META_WRITES, merge_stored_metrics, round4};
use super::state::{Bucket, MetricAcc, PendingWrite};
use super::write::{MARK_FRAMES_AGGREGATED_SQL, is_host_missing, take_expired};
use super::{FlushMode, HostBuckets, MetricsAggregator, RETRY_MAX_PER_HOST};

fn at(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap()
}

/// 可注入 SQLSTATE 的数据库错误桩，用于构造外键失败分支
#[derive(Debug)]
struct MockDbError {
    code: Option<String>,
}

impl std::fmt::Display for MockDbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mock db error")
    }
}

impl std::error::Error for MockDbError {}

impl sqlx::error::DatabaseError for MockDbError {
    fn message(&self) -> &str {
        "mock db error"
    }

    fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.code.as_deref().map(std::borrow::Cow::Borrowed)
    }

    fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> sqlx::error::ErrorKind {
        sqlx::error::ErrorKind::Other
    }
}

fn db_err(code: &str) -> sqlx::Error {
    sqlx::Error::Database(Box::new(MockDbError {
        code: Some(code.to_string()),
    }))
}

#[test]
fn 外键失败判定为主机已删除() {
    assert!(is_host_missing(&db_err("23503")), "外键冲突即主机行已删");
    assert!(!is_host_missing(&db_err("23505")), "唯一冲突与主机删除无关");
    assert!(
        !is_host_missing(&sqlx::Error::RowNotFound),
        "非数据库错误走原有重试路径"
    );
}

fn cpu_bucket(samples: &[(i64, f64)]) -> Bucket {
    let mut bucket = Bucket::new();
    for (ts, value) in samples {
        let metrics = json!({"cpu": value});
        let obj = metrics.as_object().unwrap();
        bucket.push(*ts, format!("{ts}:{value}"), obj, None);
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
    take_expired(
        &mut hb,
        host,
        599,
        500,
        FlushMode::Scheduled,
        500,
        &mut taken,
    );
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].bucket_ts, 0);
    assert!(hb.buckets.contains_key(&600));
    assert_eq!(hb.retry.len(), 1, "退避未到不取失败队列");

    take_expired(
        &mut hb,
        host,
        599,
        1_000,
        FlushMode::Scheduled,
        500,
        &mut taken,
    );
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
    take_expired(
        &mut hb,
        host,
        300,
        500,
        FlushMode::Scheduled,
        500,
        &mut taken,
    );
    assert!(taken.is_empty(), "非 force 不取出 cutoff 之后的未来桶");

    take_expired(
        &mut hb,
        host,
        300,
        500,
        FlushMode::Shutdown,
        500,
        &mut taken,
    );
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].bucket_ts, 600);
    assert!(hb.inflight.contains_key(&600));

    let mut again = Vec::new();
    take_expired(
        &mut hb,
        host,
        300,
        500,
        FlushMode::Shutdown,
        500,
        &mut again,
    );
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
    agg.requeue_failed(host, &failed, 1_000, FlushMode::Scheduled);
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
fn 重试容量满时优先淘汰无哈希批次并保留agent() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let mut hb = HostBuckets::default();
    for ts in 0..RETRY_MAX_PER_HOST as i64 {
        let mut bucket = Bucket::new();
        bucket.frame_hashes = vec![format!("agent-{ts}").into_bytes()];
        hb.retry.push_back(PendingWrite::new(host, ts, bucket));
    }
    // 队尾放一个无哈希 SNMP 批次，验证不是简单弹出最旧 Agent。
    hb.retry
        .push_back(PendingWrite::new(host, 9_999, Bucket::new()));
    let overflow_agent = PendingWrite::new(host, 10_000, {
        let mut bucket = Bucket::new();
        bucket.frame_hashes = vec![b"overflow-agent".to_vec()];
        bucket
    });
    agg.hosts.insert(host, hb);

    agg.requeue_failed(
        host,
        std::slice::from_ref(&overflow_agent),
        1_000,
        FlushMode::Scheduled,
    );
    let hb = agg.hosts.get(&host).unwrap();
    assert_eq!(hb.retry.len(), RETRY_MAX_PER_HOST + 1);
    assert!(
        hb.retry
            .iter()
            .any(|write| write.write_id == overflow_agent.write_id)
    );
    assert!(!hb.retry.iter().any(|write| write.bucket_ts == 9_999));
    assert!(hb.retry.iter().all(|write| !write.frame_hashes.is_empty()));
}

#[test]
fn 全agent队列满时允许超限且不丢弃含哈希当前批次() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let mut hb = HostBuckets::default();
    for ts in 0..RETRY_MAX_PER_HOST as i64 {
        let mut bucket = Bucket::new();
        bucket.frame_hashes = vec![format!("agent-{ts}").into_bytes()];
        hb.retry.push_back(PendingWrite::new(host, ts, bucket));
    }
    let overflow_agent = PendingWrite::new(host, 20_000, {
        let mut bucket = Bucket::new();
        bucket.frame_hashes = vec![b"must-keep".to_vec()];
        bucket
    });
    let overflow_snmp = PendingWrite::new(host, 20_001, Bucket::new());
    agg.hosts.insert(host, hb);

    agg.requeue_failed(
        host,
        &[overflow_agent.clone(), overflow_snmp],
        1_000,
        FlushMode::Scheduled,
    );
    let hb = agg.hosts.get(&host).unwrap();
    assert_eq!(hb.retry.len(), RETRY_MAX_PER_HOST + 1);
    assert!(
        hb.retry
            .iter()
            .any(|write| write.write_id == overflow_agent.write_id)
    );
    assert!(!hb.retry.iter().any(|write| write.bucket_ts == 20_001));
    assert_eq!(
        hb.retry.back().unwrap().bucket_ts,
        RETRY_MAX_PER_HOST as i64 - 1
    );
}

#[test]
fn 失败重试期间迟到样本独立且同桶不并发() {
    let agg = MetricsAggregator::new();
    let host = Uuid::nil();
    agg.ingest(host, at(400), &json!({"cpu": 10.0}));
    let mut first = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut first,
        );
    }
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].bucket.accs["cpu"].cnt, 1);
    let original_id = first[0].write_id;

    // 第一批已取出后的重放被指纹空壳吸收；新晚到样本进入新增量。
    agg.ingest(host, at(400), &json!({"cpu": 10.0}));
    agg.ingest(host, at(350), &json!({"cpu": 3.0}));
    agg.requeue_failed(host, &first, 500, FlushMode::Scheduled);
    let mut retry = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        assert_eq!(hb.buckets[&300].accs["cpu"].cnt, 1);
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Scheduled,
            500,
            &mut retry,
        );
        assert!(retry.is_empty(), "退避未到不能取旧重试或同桶新增量");
        take_expired(
            &mut hb,
            host,
            300,
            530,
            FlushMode::Scheduled,
            500,
            &mut retry,
        );
    }
    assert_eq!(retry.len(), 1, "只取旧批次，不与同桶新增量并发");
    assert_eq!(retry[0].write_id, original_id);
    assert_eq!(retry[0].bucket.accs["cpu"].cnt, 1);

    // 旧批次成功；新增量仍保留，下一轮以新 ID 单独写出。
    agg.complete_writes(host, &retry);
    assert!(agg.hosts.get(&host).is_some_and(|hb| {
        let bucket = &hb.buckets[&300];
        bucket.dirty && bucket.seen.len() == 2 && bucket.accs["cpu"].cnt == 1
    }));
    // complete 后同帧重放仍被保留的 seen 吸收，不增加既有迟到增量。
    agg.ingest(host, at(350), &json!({"cpu": 3.0}));
    assert!(agg.hosts.get(&host).is_some_and(|hb| {
        hb.buckets[&300].accs["cpu"].cnt == 1 && hb.buckets[&300].seen.len() == 2
    }));
    let mut next = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(&mut hb, host, 300, 530, FlushMode::Shutdown, 500, &mut next);
    }
    assert_eq!(next.len(), 1);
    assert_ne!(next[0].write_id, original_id);
    assert_eq!(next[0].bucket.accs["cpu"].cnt, 1);
    assert!((next[0].bucket.accs["cpu"].sum - 3.0).abs() < 1e-9);
}

#[test]
fn agent帧哈希随写批次冻结且successor不继承() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let metrics = json!({"cpu": 10.0});
    agg.ingest_agent_frame(host, at(400), &metrics, b"frame-a".to_vec());
    agg.ingest_agent_frame(host, at(400), &metrics, b"frame-a".to_vec());
    agg.ingest_agent_frame(host, at(400), &metrics, b"frame-b".to_vec());

    let mut writes = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut writes,
        );
        let successor = &hb.buckets[&300];
        assert!(
            successor.frame_hashes.is_empty(),
            "successor 不继承已取出哈希"
        );
        assert_eq!(successor.seen.len(), 2, "两个不同帧哈希各有独立指纹");
        assert!(successor.seen.iter().all(|(ts, _)| *ts == 400));
    }
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].bucket.accs["cpu"].cnt, 2);
    assert_eq!(
        writes[0].frame_hashes,
        vec![b"frame-a".to_vec(), b"frame-b".to_vec()]
    );

    // 冻结快照不受后续 retry clone 影响；无哈希的 SNMP/IPMI 批次保持空。
    let retry = writes[0].clone();
    assert_eq!(retry.frame_hashes, writes[0].frame_hashes);
    let snmp = PendingWrite::new(host, 600, Bucket::new());
    assert!(snmp.frame_hashes.is_empty());
}

#[test]
fn complete后agent同帧再喂不增加cnt和hash() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let metrics = json!({"cpu": 10.0});
    agg.ingest_agent_frame(host, at(400), &metrics, b"frame-a".to_vec());
    let mut writes = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut writes,
        );
    }
    agg.complete_writes(host, &writes);
    agg.ingest_agent_frame(host, at(400), &metrics, b"frame-a".to_vec());

    let hb = agg.hosts.get(&host).unwrap();
    let bucket = &hb.buckets[&300];
    assert!(!bucket.dirty);
    assert!(bucket.frame_hashes.is_empty());
    assert_eq!(bucket.seen.len(), 1);
    assert_eq!(writes[0].bucket.accs["cpu"].cnt, 1);
}

#[test]
fn 过期清理删除已确认空壳但保留未确认桶() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let old_ts = 0;
    let fresh_ts = 2 * 86_400 - 300;
    let mut hb = HostBuckets::default();
    hb.buckets.insert(old_ts, Bucket::successor(HashSet::new()));
    hb.buckets
        .insert(fresh_ts, Bucket::successor(HashSet::new()));
    let mut pending = Bucket::successor(HashSet::new());
    pending.dirty = true;
    hb.buckets.insert(300, pending);
    let retry_write = PendingWrite::new(host, 600, Bucket::new());
    hb.retry.push_back(retry_write);
    hb.buckets.insert(600, Bucket::successor(HashSet::new()));
    agg.hosts.insert(host, hb);

    let now = at(2 * 86_400);
    agg.reclaim_idle(now);
    let hb = agg.hosts.get(&host).unwrap();
    assert!(!hb.buckets.contains_key(&0), "两天前的已确认桶应清理");
    assert!(hb.buckets.contains_key(&fresh_ts), "未过保留期的桶保留");
    assert!(hb.buckets.contains_key(&300), "dirty 桶不能清理");
    assert!(hb.buckets.contains_key(&600), "retry 对应桶不能清理");
}

#[test]
fn 帧状态更新与指标提交共用写事务() {
    assert!(MARK_FRAMES_AGGREGATED_SQL.contains("UPDATE agent_report_frames"));
    assert!(MARK_FRAMES_AGGREGATED_SQL.contains("aggregated = TRUE"));
    assert!(MARK_FRAMES_AGGREGATED_SQL.contains("frame_hash = ANY($2::bytea[])"));
    // insert_batch 中该调用位于 tx.commit 之前；这里固定关键调用顺序，
    // 防止以后把帧确认重新挪到进入内存或独立连接上提前提交。
    let source = include_str!("write.rs");
    let mark = source.find("mark_frames_aggregated(&mut tx, writes)");
    let commit = source.find("tx.commit().await");
    assert!(mark.is_some() && commit.is_some());
    assert!(mark < commit);
}

#[test]
fn 删除主机后迟到agent与普通读数均不重建状态() {
    let agg = MetricsAggregator::new();
    let host = Uuid::new_v4();
    let metrics = json!({"cpu": 10.0});
    agg.ingest_agent_frame(host, at(400), &metrics, b"before-delete".to_vec());
    let mut writes = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut writes,
        );
    }
    agg.requeue_failed(host, &writes, 500, FlushMode::Scheduled);
    assert!(agg.has_pending_writes(), "删除前存在失败重试批次");

    agg.remove_host(host);
    assert!(!agg.has_pending_writes(), "旧桶/inflight/retry 一并清空");
    assert!(agg.retired.contains_key(&host));

    agg.ingest_agent_frame(host, at(401), &metrics, b"late-agent".to_vec());
    agg.ingest(host, at(402), &metrics);
    assert!(agg.hosts.get(&host).is_none(), "迟到帧不能重建 hosts 状态");
    assert!(!agg.has_pending_writes());

    // 墓碑到期后回收；正常未删除主机的空闲回收逻辑不变。
    agg.reclaim_idle(Utc::now() + chrono::Duration::hours(25));
    assert!(!agg.retired.contains_key(&host));
}

#[test]
fn 未写状态覆盖脏桶在途和失败重试() {
    let agg = MetricsAggregator::new();
    let host = Uuid::nil();
    assert!(!agg.has_pending_writes());
    agg.ingest(host, at(400), &json!({"cpu": 10.0}));
    assert!(agg.has_pending_writes(), "脏桶尚未写出");

    let mut writes = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut writes,
        );
    }
    assert!(agg.has_pending_writes(), "在途批次尚未确认");
    agg.complete_writes(host, &writes);
    assert!(!agg.has_pending_writes(), "确认后无 dirty/inflight/retry");
    assert!(
        agg.hosts
            .get(&host)
            .is_some_and(|hb| hb.buckets.contains_key(&300)),
        "complete 后保留 seen 空壳"
    );

    let failed = vec![PendingWrite::new(host, 600, Bucket::new())];
    agg.requeue_failed(host, &failed, 500, FlushMode::Shutdown);
    assert!(agg.has_pending_writes(), "失败重试队列未排空");
}

#[tokio::test]
async fn 空聚合器排空立即成功且故障库在deadline返回未完成() {
    let options = "postgres://127.0.0.1:1/foims_test"
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(30))
        .connect_lazy_with(options);
    let empty = MetricsAggregator::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    assert!(empty.drain_until(&pool, deadline).await);

    let agg = MetricsAggregator::new();
    agg.ingest(Uuid::nil(), at(400), &json!({"cpu": 10.0}));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
    assert!(!agg.drain_until(&pool, deadline).await);
    assert!(agg.has_pending_writes());
    pool.close().await;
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
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut retry,
        );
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
        merge_stored_metrics(&merged, &cpu_bucket(&[(460, 40.0)]).accs, second_id, 300).unwrap();
    let retried_first = merge_stored_metrics(&second, &delta.accs, merge_id, 300).unwrap();
    assert_eq!(retried_first, second);
    assert_eq!(retried_first["cpu"]["cnt"], json!(4));

    // 旧格式没有精确总和/last_ts，仍可按 cnt 加权合并。
    let mut legacy = first_json.clone();
    let legacy_obj = legacy.as_object_mut().unwrap();
    legacy_obj.remove(META_AGG);
    legacy_obj.remove(META_WRITES);
    let merged_legacy = merge_stored_metrics(&legacy, &delta.accs, Uuid::new_v4(), 300).unwrap();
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
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut first,
        );
    }
    let original_id = first[0].write_id;
    agg.recover_inflight();
    let mut retry = Vec::new();
    {
        let mut hb = agg.hosts.get_mut(&host).unwrap();
        take_expired(
            &mut hb,
            host,
            300,
            500,
            FlushMode::Shutdown,
            500,
            &mut retry,
        );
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
