use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::encode::bucket_metrics_json;
use super::json::{META_AGG, META_WRITES, merge_stored_metrics, round4};
use super::state::{Bucket, MetricAcc, PendingWrite};
use super::write::{is_host_missing, take_expired};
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
