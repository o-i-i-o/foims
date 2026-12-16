//! 到期桶选取、事务内批量写入与失败重试。

use std::collections::BTreeMap;

use chrono::DateTime;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::encode::bucket_metrics_json;
use super::json::merge_stored_metrics;
use super::state::{Bucket, FlushMode, HostBuckets, PendingWrite};

/// DB 失败后的重试退避，避免每 30s 节拍持续重打故障库。
pub(super) const FLUSH_RETRY_BACKOFF_SECS: i64 = 30;

/// 单条 INSERT 的最大 host-bucket 行数（每行 4 个绑定参数）。
pub(super) const FLUSH_INSERT_BATCH_ROWS: usize = 200;

/// 外键约束冲突（SQLSTATE 23503）：`host_metrics_history.agent_id` 指向的
/// `monitored_hosts` 行已不存在——主机被删除、设备删除经 device_id 级联清理，
/// 或同机删除后重注册换了新 host_id。此类失败重试永远不会成功，调用方应
/// 丢弃该主机的内存状态而不是反复重试。
pub(super) fn is_host_missing(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("23503"))
}

/// 指标与 Agent 帧确认共用同一事务；测试也据此常量核对更新确实在写事务内。
pub(super) const MARK_FRAMES_AGGREGATED_SQL: &str = "UPDATE agent_report_frames SET aggregated = TRUE \
     WHERE host_id = $1 AND frame_hash = ANY($2::bytea[])";

async fn mark_frames_aggregated(
    tx: &mut PgConnection,
    writes: &[PendingWrite],
) -> Result<(), sqlx::Error> {
    let mut by_host: BTreeMap<Uuid, Vec<Vec<u8>>> = BTreeMap::new();
    for write in writes {
        if !write.frame_hashes.is_empty() {
            by_host
                .entry(write.host_id)
                .or_default()
                .extend(write.frame_hashes.iter().cloned());
        }
    }
    for (host_id, hashes) in by_host {
        sqlx::query(MARK_FRAMES_AGGREGATED_SQL)
            .bind(host_id)
            .bind(hashes)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// 多行写入。新行直接插入；冲突行在事务内锁定后合并增量。每行记录最近
/// 合并的批次 ID：若前一次实际上已提交、只是响应失败，重试不会重复累加。
pub(super) async fn insert_batch(
    pool: &PgPool,
    writes: &[PendingWrite],
) -> Result<(), sqlx::Error> {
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
    // 与指标/ dirty 同事务：提交成功才允许 complete_writes 清除内存 pending。
    // 重试同一批次时哈希更新幂等；无哈希的 SNMP/IPMI 批次不执行任何更新。
    mark_frames_aggregated(&mut tx, writes).await?;
    tx.commit().await
}

/// 取出到期桶和已到重试时间的失败桶；结果直接进入待写列表。
pub(super) fn take_expired(
    hb: &mut HostBuckets,
    host_id: Uuid,
    cutoff: i64,
    now_ts: i64,
    mode: FlushMode,
    limit: usize,
    out: &mut Vec<PendingWrite>,
) {
    let force = mode.bypass_time_gates();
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
