//! Agent 监控闭环调度任务执行器：由主程序
//! TaskRegistry 注册、系统级定时任务驱动的 agent 离线判定、历史指标分层清理、
//! 1h 桶滚降、SNMP 与 IPMI 设备轮询执行器（采集细节见 [`crate::snmp_poll`]
//! 与 [`crate::ipmi_poll`]）。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use foims_scheduler::{SchedulerError, SchedulerResult, TaskContext, TaskExecutor};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use foims_common::config::SharedConfig;
use foims_common::{AppMessage, log_debug, msg};

use crate::ipmi_poll;
use crate::metrics_aggregator::{MetricsAggregator, round4};
use crate::snmp_poll;

/// SNMP 轮询间隔缺省值（秒，调度注册侧保持一致）
const DEFAULT_SNMP_POLL_INTERVAL_SECS: u64 = 300;
/// IPMI 轮询间隔缺省值（秒，与 SNMP 同 5 分钟节奏）
const DEFAULT_IPMI_POLL_INTERVAL_SECS: u64 = 300;
/// 单轮滚降处理的小时桶数上限：每小时例行运行，积压断点顺延至下一轮
const ROLLUP_HOURS_PER_RUN: i64 = 500;

/// 读取任务自身的采集/离线宽限基准秒数；非法配置返回校验错误，不静默改变
/// 阈值。该值独立于 `scheduled_tasks.cron_expression`：Cron 只决定任务何时
/// 执行，离线判定/采集超时口径不从 Cron 周期推导，也不要求两者保持一致。
fn task_interval(config: &Value, default: u64) -> SchedulerResult<u64> {
    foims_common::db::parse_task_interval_secs(config, default).map_err(|_| {
        SchedulerError::Validation(msg("server.common.invalid_param").with(
            "param",
            format!(
                "interval_secs（独立采集/离线宽限基准，与 Cron 调度周期无关，整数范围 {}..={}）",
                foims_common::db::MIN_TASK_INTERVAL_SECS,
                foims_common::db::MAX_TASK_INTERVAL_SECS
            ),
        ))
    })
}

/// Agent 离线判定任务执行器：last_seen 超过「独立离线宽限基准 × 倍数」的
/// active agent 置为 offline（disabled 不参与判定）。
/// 仅对 source='agent' 生效：SNMP/IPMI 行由各自轮询任务按独立宽限基准 × 2
/// 判定离线。
///
/// `interval_secs` 是任务配置中的离线宽限基准，不是 Cron 调度周期，也不从
/// Cron 推导；修改任务执行频率不会自动改变离线阈值。agent 上报节奏独立，
/// 缺省固定基准为 [`AGENT_OFFLINE_BASE_INTERVAL_SECS`]；离线敏感度倍数每次
/// 执行时从共享配置读取 `agent.offline_factor`，保存后下一次任务即生效。
///
/// 系统任务只读：任务行 config 不再承载配置派生值（`factor`），只保留
/// 任务自身的 `interval_secs`，避免「展示值 ≠ 生效值」的双轨。
pub struct AgentOfflineTaskExecutor {
    /// 共享配置槽：离线倍数运行时读取
    config: SharedConfig,
    /// 默认离线宽限基准（秒），与 Cron 调度周期无关
    default_interval_secs: u64,
}

/// 离线判定间隔固定基准（秒）：agent 上报节奏 clamp 后下限 10s 批量，
/// 60s 基准容忍连续丢批不误判，保持既有判定节奏不变。
pub const AGENT_OFFLINE_BASE_INTERVAL_SECS: u64 = 60;

impl AgentOfflineTaskExecutor {
    pub fn new(config: SharedConfig, default_interval_secs: u64) -> Self {
        Self {
            config,
            default_interval_secs,
        }
    }
}

#[async_trait]
impl TaskExecutor for AgentOfflineTaskExecutor {
    fn task_type(&self) -> &str {
        "agent_offline"
    }

    /// 每分钟例行运行且多数轮次无翻转，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let interval_secs = task_interval(&ctx.config, self.default_interval_secs)?;
        let factor = u64::from(self.config.load().agent.offline_factor);
        let seconds = interval_secs.saturating_mul(factor);

        let result = sqlx::query(
            r"UPDATE monitored_hosts SET status = 'offline'
               WHERE status = 'active'
                 AND source = 'agent'
                 AND last_seen IS NOT NULL
                 AND last_seen < NOW() - make_interval(secs => $1)",
        )
        .bind(seconds as f64)
        .execute(&ctx.pool)
        .await
        .map_err(|e| {
            SchedulerError::Execution(msg("server.task.agent_offline_failed").with("error", e))
        })?;

        log_debug!(
            "log.task.agent_offline_completed",
            count = result.rows_affected()
        );
        Ok(msg("server.task.agent_offline_completed").with("count", result.rows_affected()))
    }
}

/// 未知设备登记保留期（天）：超过该时长未被再次识别的证据自动清理。
const UNKNOWN_DEVICE_RETENTION_DAYS: i32 = 180;

/// Agent 历史指标分层清理任务执行器：按 granularity 分层删除超过保留期的
/// host_metrics_history 行（5min 桶/1h 桶保留期独立可配），并同轮清理
/// snmp_events。
///
/// 保留期每次执行时从共享配置读取，保存后下一轮即生效；任务行 config 不再
/// 承载配置派生值（避免展示值与生效值双轨）。
pub struct AgentHistoryCleanupTaskExecutor {
    config: SharedConfig,
}

impl AgentHistoryCleanupTaskExecutor {
    pub fn new(config: SharedConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl TaskExecutor for AgentHistoryCleanupTaskExecutor {
    fn task_type(&self) -> &str {
        "agent_history_cleanup"
    }

    /// 每日例行运行，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let agent = self.config.load().agent.clone();
        // 两层保留期：5min 桶层与 1h 桶层（长期趋势）独立可配
        let layers: [(&str, u32, i32); 2] = [
            ("archive_retention_days", agent.archive_retention_days, 5),
            ("rollup_retention_days", agent.rollup_retention_days, 60),
        ];
        let mut total = 0u64;
        for (name, days, granularity) in layers {
            let days = i32::try_from(days).map_err(|e| {
                SchedulerError::Execution(
                    msg("server.task.agent_history_cleanup_failed")
                        .with("error", format!("{name} 越界: {e}")),
                )
            })?;
            if granularity == 5 {
                // 清理前将受影响小时标为源不完整，避免后续 dirty 重滚用剩余
                // 子集覆盖 1h 汇总；只更新确有将被删除源桶的 1h 行。
                sqlx::query(
                    r"UPDATE host_metrics_history r
                       SET metrics = jsonb_set(
                           jsonb_set(r.metrics, '{_complete}', 'false'::jsonb, true),
                           '{_dirty}', 'false'::jsonb, true)
                      WHERE r.granularity = 60
                        AND EXISTS (
                            SELECT 1 FROM host_metrics_history s
                             WHERE s.agent_id = r.agent_id AND s.granularity = 5
                               AND to_timestamp(floor(extract(epoch FROM s.collected_at) / 3600) * 3600)
                                   = r.collected_at
                               AND s.collected_at < NOW() - make_interval(days => $1)
                        )",
                )
                .bind(days)
                .execute(&ctx.pool)
                .await
                .map_err(|e| {
                    SchedulerError::Execution(
                        msg("server.task.agent_history_cleanup_failed").with("error", e),
                    )
                })?;
            }
            let result = sqlx::query(
                r"DELETE FROM host_metrics_history
                   WHERE granularity = $1
                     AND collected_at < NOW() - make_interval(days => $2)",
            )
            .bind(granularity)
            .bind(days)
            .execute(&ctx.pool)
            .await
            .map_err(|e| {
                SchedulerError::Execution(
                    msg("server.task.agent_history_cleanup_failed").with("error", e),
                )
            })?;
            total += result.rows_affected();
        }

        log_debug!("log.task.agent_history_cleanup_completed", count = total);

        // 同任务内追加清理 snmp_events，保留天数同属 Agent 配置段
        let snmp_days = i32::try_from(agent.snmp_event_retention_days).map_err(|e| {
            SchedulerError::Execution(
                msg("server.task.agent_history_cleanup_failed")
                    .with("error", format!("snmp_event_retention_days 越界: {e}")),
            )
        })?;
        let snmp_result = sqlx::query(
            r"DELETE FROM snmp_events
               WHERE occurred_at < NOW() - make_interval(days => $1)",
        )
        .bind(snmp_days)
        .execute(&ctx.pool)
        .await
        .map_err(|e| {
            SchedulerError::Execution(
                msg("server.task.agent_history_cleanup_failed").with("error", e),
            )
        })?;
        log_debug!(
            "log.snmp.events_cleanup_completed",
            count = snmp_result.rows_affected()
        );

        // 未知设备证据：仅清理长期未再出现且未人工忽略的记录；已忽略/已处理
        // 的记录保留到人工删除，避免处置结论被自动任务抹掉。
        let unknown_result = sqlx::query(
            r"DELETE FROM snmp_unknown_devices
               WHERE last_seen < NOW() - make_interval(days => $1)
                 AND NOT ignored",
        )
        .bind(UNKNOWN_DEVICE_RETENTION_DAYS)
        .execute(&ctx.pool)
        .await
        .map_err(|e| {
            SchedulerError::Execution(
                msg("server.task.agent_history_cleanup_failed").with("error", e),
            )
        })?;
        log_debug!(
            "log.snmp.unknown_devices_cleanup_completed",
            count = unknown_result.rows_affected()
        );

        Ok(msg("server.task.agent_history_cleanup_completed").with("count", total))
    }
}

/// SNMP 设备轮询任务执行器：采集已配置 SNMP 的设备（MIB-II 系统组），
/// 结果以 source='snmp' 的 monitored_hosts 行呈现于主机监控页，并按
/// 轮询间隔 × 2 翻转连续失联设备为 offline。
pub struct AgentSnmpPollTaskExecutor {
    /// 降采样聚合器喂料口：趋势存储统一经聚合器落库，本路径始终喂入
    metrics: Arc<MetricsAggregator>,
}

impl AgentSnmpPollTaskExecutor {
    pub fn new(metrics: Arc<MetricsAggregator>) -> Self {
        Self { metrics }
    }
}

#[async_trait]
impl TaskExecutor for AgentSnmpPollTaskExecutor {
    fn task_type(&self) -> &str {
        "agent_snmp_poll"
    }

    /// 5 分钟例行运行，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let interval_secs = task_interval(&ctx.config, DEFAULT_SNMP_POLL_INTERVAL_SECS)?;
        let (ok, fail) = snmp_poll::poll_all(&ctx.pool, interval_secs, self.metrics.clone()).await;
        log_debug!("log.task.agent_snmp_poll_completed", ok = ok, fail = fail);
        Ok(msg("server.task.agent_snmp_poll_completed")
            .with("ok", ok)
            .with("fail", fail))
    }
}

/// IPMI 设备带外轮询任务执行器：采集已配置 IPMI 凭据的设备（Get Device ID +
/// Chassis Status + SDR 传感器），结果以 source='ipmi' 的 monitored_hosts 行
/// 呈现于主机监控页，并按轮询间隔 × 2 翻转连续失联设备为 offline
/// （采集细节见 [`crate::ipmi_poll`]）。
pub struct AgentIpmiPollTaskExecutor {
    /// 降采样聚合器喂料口：趋势存储统一经聚合器落库，本路径始终喂入
    metrics: Arc<MetricsAggregator>,
}

impl AgentIpmiPollTaskExecutor {
    pub fn new(metrics: Arc<MetricsAggregator>) -> Self {
        Self { metrics }
    }
}

#[async_trait]
impl TaskExecutor for AgentIpmiPollTaskExecutor {
    fn task_type(&self) -> &str {
        "agent_ipmi_poll"
    }

    /// 5 分钟例行运行，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let interval_secs = task_interval(&ctx.config, DEFAULT_IPMI_POLL_INTERVAL_SECS)?;
        let (ok, fail) = ipmi_poll::poll_all(&ctx.pool, interval_secs, self.metrics.clone()).await;
        log_debug!("log.task.agent_ipmi_poll_completed", ok = ok, fail = fail);
        Ok(msg("server.task.agent_ipmi_poll_completed")
            .with("ok", ok)
            .with("fail", fail))
    }
}

/// 1h 桶滚降任务执行器：把已完结小时的 granularity=5 行按 (agent_id, 小时)
/// 内存合并为 granularity=60 行（avg 按样本数 cnt 加权、min/max 取极值、last
/// 取末桶、cnt 累加）。1h 行 JSONB 内嵌 `_src_buckets`（已纳入的源桶时间）、
/// `_complete`（源桶是否仍齐全）与 `_dirty`（是否有新源桶需要重滚），不再
/// 使用会被清理删除的 `max(id)` 判断完整性。
pub struct AgentMetricsRollupTaskExecutor;

#[async_trait]
impl TaskExecutor for AgentMetricsRollupTaskExecutor {
    fn task_type(&self) -> &str {
        "agent_metrics_rollup"
    }

    /// 每小时例行运行，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        // 新源桶写入时由聚合器标记对应小时 dirty；这里只选缺失或 dirty 的
        // 1h 行。_complete=false 的小时在再次收到源桶后会重新置 dirty，
        // 重滚函数会在源集合不完整时拒绝用子集覆盖。
        let pending = sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(
            r"SELECT DISTINCT h.agent_id,
                      to_timestamp(floor(extract(epoch FROM h.collected_at) / 3600) * 3600)
                          AS hour_bucket
               FROM host_metrics_history h
               LEFT JOIN host_metrics_history r
                 ON r.agent_id = h.agent_id AND r.granularity = 60
                AND r.collected_at =
                    to_timestamp(floor(extract(epoch FROM h.collected_at) / 3600) * 3600)
               WHERE h.granularity = 5
                 AND to_timestamp(floor(extract(epoch FROM h.collected_at) / 3600) * 3600)
                     + INTERVAL '1 hour' <= NOW() - INTERVAL '15 minutes'
                 AND (r.id IS NULL OR COALESCE((r.metrics ->> '_dirty')::boolean, TRUE))
               ORDER BY hour_bucket
               LIMIT $1",
        )
        .bind(ROLLUP_HOURS_PER_RUN)
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| {
            SchedulerError::Execution(
                msg("server.task.agent_metrics_rollup_failed").with("error", e),
            )
        })?;

        let mut rolled_up = 0usize;
        for &(agent_id, hour) in &pending {
            rollup_hour(&ctx.pool, agent_id, hour).await.map_err(|e| {
                SchedulerError::Execution(
                    msg("server.task.agent_metrics_rollup_failed").with("error", e),
                )
            })?;
            rolled_up += 1;
        }

        log_debug!("log.task.agent_metrics_rollup_completed", count = rolled_up);
        Ok(msg("server.task.agent_metrics_rollup_completed").with("count", rolled_up))
    }
}

/// 重滚单个小时。锁内读取 1h 元数据与当前全部源桶：
/// - 没有历史 1h 行：首次滚降，现有源集合视为完整；
/// - 已有记录且全部仍存在：只允许源时间集合新增，合并后写完整标记；
/// - 已记录源桶被清理：不再用剩余子集覆盖，写 `_complete=false` 并保留原值。
async fn rollup_hour(
    pool: &PgPool,
    agent_id: Uuid,
    hour: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("metrics-rollup:{agent_id}:{}", hour.timestamp()))
        .execute(&mut *tx)
        .await?;

    let previous: Option<Value> = sqlx::query_scalar::<_, Value>(
        "SELECT metrics FROM host_metrics_history
         WHERE agent_id = $1 AND granularity = 60 AND collected_at = $2
         FOR UPDATE",
    )
    .bind(agent_id)
    .bind(hour)
    .fetch_optional(&mut *tx)
    .await?;

    let hour_end = hour + chrono::Duration::hours(1);
    let rows: Vec<(DateTime<Utc>, Value)> = sqlx::query_as(
        r"SELECT collected_at, metrics FROM host_metrics_history
           WHERE agent_id = $1 AND granularity = 5
             AND collected_at >= $2 AND collected_at < $3
           ORDER BY collected_at",
    )
    .bind(agent_id)
    .bind(hour)
    .bind(hour_end)
    .fetch_all(&mut *tx)
    .await?;
    let current: BTreeMap<i64, Value> = rows
        .into_iter()
        .map(|(at, metrics)| (at.timestamp(), metrics))
        .collect();

    if !recorded_sources_complete(previous.as_ref(), &current) {
        sqlx::query(
            "UPDATE host_metrics_history
             SET metrics = jsonb_set(
                 jsonb_set(metrics, '{_complete}', 'false'::jsonb, true),
                 '{_dirty}', 'false'::jsonb, true)
             WHERE agent_id = $1 AND granularity = 60 AND collected_at = $2",
        )
        .bind(agent_id)
        .bind(hour)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(());
    }

    let rows: Vec<(i64, Value)> = current
        .iter()
        .map(|(ts, metrics)| (*ts, metrics.clone()))
        .collect();
    let metrics = rollup_metrics(&rows);
    sqlx::query(
        r"INSERT INTO host_metrics_history (agent_id, granularity, collected_at, metrics)
          VALUES ($1, 60, $2, $3)
          ON CONFLICT (agent_id, granularity, collected_at)
          DO UPDATE SET metrics = EXCLUDED.metrics",
    )
    .bind(agent_id)
    .bind(hour)
    .bind(&metrics)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// 判断已有 1h 行记录的源桶是否全部仍在。无历史行（首次滚降）返回 true；
/// 旧版 `_src_max_id` 行没有完整清单，返回 false，避免清理后用子集覆盖。
fn recorded_sources_complete(previous: Option<&Value>, current: &BTreeMap<i64, Value>) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    let Some(recorded) = previous.get("_src_buckets").and_then(Value::as_array) else {
        return false;
    };
    recorded
        .iter()
        .all(|ts| ts.as_i64().is_some_and(|ts| current.contains_key(&ts)))
}

/// 5min 桶指标展开（聚合层行内 JSONB 单键）。
struct BucketSample {
    avg: f64,
    min: f64,
    max: f64,
    last: f64,
    cnt: u64,
}

/// 5min 桶 JSONB 单键 → 指标展开（任一字段缺失/类型不符返回 None）。
fn parse_bucket_sample(spec: &Value) -> Option<BucketSample> {
    Some(BucketSample {
        avg: spec.get("avg").and_then(Value::as_f64)?,
        min: spec.get("min").and_then(Value::as_f64)?,
        max: spec.get("max").and_then(Value::as_f64)?,
        last: spec.get("last").and_then(Value::as_f64)?,
        cnt: spec.get("cnt").and_then(Value::as_u64)?,
    })
}

/// 1h 滚降累加器：avg 按 cnt 加权（Σ(avg×cnt)/Σcnt），min/max 取极值，
/// last 逐桶覆盖（行按 collected_at 升序，后到即最新），cnt 累加。
#[derive(Default)]
struct RollupAcc {
    sum_weighted: f64,
    min: Option<f64>,
    max: Option<f64>,
    last: f64,
    cnt: u64,
}

impl RollupAcc {
    fn push(&mut self, s: &BucketSample) {
        self.sum_weighted += s.avg * s.cnt as f64;
        self.min = Some(self.min.map_or(s.min, |m| m.min(s.min)));
        self.max = Some(self.max.map_or(s.max, |m| m.max(s.max)));
        self.last = s.last;
        self.cnt += s.cnt;
    }
}

/// 5min 桶行 (collected_at epoch 秒, metrics) 合并为 1h 桶 metrics：按键加权
/// 均值/极值/末值/计数重组（纯函数，便于单测），并内嵌源桶时间数组、完整
/// 标记与待重滚标记；结构不合法的指标键跳过，但源桶时间仍纳入完整性记录。
fn rollup_metrics(rows: &[(i64, Value)]) -> Value {
    let mut accs: BTreeMap<String, RollupAcc> = BTreeMap::new();
    let mut src_buckets = Vec::with_capacity(rows.len());
    for (bucket_ts, row) in rows {
        src_buckets.push(json!(bucket_ts));
        let Some(obj) = row.as_object() else {
            continue;
        };
        for (key, spec) in obj {
            let Some(sample) = parse_bucket_sample(spec) else {
                continue;
            };
            accs.entry(key.clone()).or_default().push(&sample);
        }
    }
    let mut out = serde_json::Map::with_capacity(accs.len() + 3);
    for (key, acc) in &accs {
        if acc.cnt == 0 {
            continue;
        }
        let (Some(min), Some(max)) = (acc.min, acc.max) else {
            continue;
        };
        out.insert(
            key.clone(),
            json!({
                "avg": round4(acc.sum_weighted / acc.cnt as f64),
                "min": min,
                "max": max,
                "last": acc.last,
                "cnt": acc.cnt,
            }),
        );
    }
    out.insert("_src_buckets".to_string(), json!(src_buckets));
    out.insert("_complete".to_string(), json!(true));
    out.insert("_dirty".to_string(), json!(false));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 读取采集间隔_缺失默认且非法拒绝() {
        assert_eq!(
            task_interval(&json!({}), 300).unwrap_or_else(|e| panic!("{e}")),
            300
        );
        assert_eq!(
            task_interval(&json!({"interval_secs": 60}), 300).unwrap_or_else(|e| panic!("{e}")),
            60
        );
        for invalid in [
            json!({"interval_secs": 0}),
            json!({"interval_secs": 30}),
            json!({"interval_secs": 86401}),
            json!({"interval_secs": "300"}),
            json!({"interval_secs": -1}),
        ] {
            assert!(task_interval(&invalid, 300).is_err(), "{invalid}");
        }
    }

    #[test]
    fn 一小时滚降按键加权合并() {
        // 两个 5min 桶：cpu 均值按 cnt 加权（(10×4 + 20×6)/10 = 16），
        // min/max 取极值，last 取末桶，cnt 累加
        let rows = vec![
            (
                11i64,
                json!({"cpu": {"avg": 10.0, "min": 8.0, "max": 12.0, "last": 11.0, "cnt": 4},
                       "temp": {"avg": 30.0, "min": 30.0, "max": 30.0, "last": 30.0, "cnt": 4}}),
            ),
            (
                12i64,
                json!({"cpu": {"avg": 20.0, "min": 15.0, "max": 25.0, "last": 22.0, "cnt": 6}}),
            ),
        ];
        let out = rollup_metrics(&rows);
        let cpu = out["cpu"].as_object().unwrap();
        assert_eq!(cpu["avg"], json!(16.0));
        assert_eq!(cpu["min"], json!(8.0));
        assert_eq!(cpu["max"], json!(25.0));
        assert_eq!(cpu["last"], json!(22.0));
        assert_eq!(cpu["cnt"], json!(10));
        // 仅首桶存在的键原样合并
        assert_eq!(out["temp"]["cnt"], json!(4));
        // 内嵌源桶时间，供清理后的完整性核对
        assert_eq!(out["_src_buckets"], json!([11, 12]));
        assert_eq!(out["_complete"], json!(true));
        assert_eq!(out["_dirty"], json!(false));
    }

    #[test]
    fn 滚降跳过结构不合法的键() {
        let rows = vec![(
            7i64,
            json!({
                "cpu": {"avg": 10.0, "min": 8.0, "max": 12.0, "last": 11.0, "cnt": 4},
                "bad": {"avg": "x"},
                "worse": "scalar",
            }),
        )];
        let out = rollup_metrics(&rows);
        let obj = out.as_object().unwrap();
        assert_eq!(obj.len(), 4);
        assert!(obj.contains_key("cpu"));
        assert_eq!(out["_src_buckets"], json!([7]));
    }

    #[test]
    fn 源清单完整才允许重滚_清理后子集拒绝覆盖() {
        let mut current = BTreeMap::new();
        current.insert(0, json!({}));
        current.insert(300, json!({}));
        let previous = json!({"_src_buckets": [0, 300], "_complete": true});
        assert!(recorded_sources_complete(Some(&previous), &current));

        // 新增晚到桶不影响完整性，滚降可合并新集合。
        current.insert(600, json!({}));
        assert!(recorded_sources_complete(Some(&previous), &current));

        current.remove(&300);
        assert!(!recorded_sources_complete(Some(&previous), &current));
        // 旧版只有 max(id)，没有可核对清单，不能拿剩余子集覆盖。
        let legacy = json!({"_src_max_id": 300});
        assert!(!recorded_sources_complete(Some(&legacy), &current));
        // 首次滚降没有 1h 前行，按当前源集合建立清单。
        assert!(recorded_sources_complete(None, &current));
    }
}
