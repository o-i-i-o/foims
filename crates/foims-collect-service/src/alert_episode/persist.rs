//! episode 落盘、刷盘、兜底扫描与常驻调度。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::consts::{
    ACTIVE_HOST_SQL, EpisodeKey, FLUSH_INTERVAL_SECS, RESOLVED_KEEP_SECS, SWEEP_INTERVAL_SECS,
    SWEEP_SQL_PREFIX,
};
use super::model::{MetricEvaluation, SweepHost};
use super::runtime::AlertRuntime;
use super::state::{Effects, Episode, EpisodeStatus};

impl AlertRuntime {
    /// 静默窗口内累计：就地改写同一批通知的文案（不新增行、不改时间，
    /// 通知中心的条目数与已读状态都不被持续告警刷新）。
    pub(super) async fn refresh_notifications(
        &self,
        ids: &[Uuid],
        content: &str,
    ) -> Result<(), sqlx::Error> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query("UPDATE notifications SET content = $2 WHERE id = ANY($1::uuid[])")
            .bind(ids)
            .bind(content)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(super) async fn upsert(&self, episode: &Episode) -> Result<(), sqlx::Error> {
        let notify_ids = episode
            .notify_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        sqlx::query(
            r"INSERT INTO host_alert_episodes (host_id, metric, status, started_at, opened_at,
                                               resolved_at, last_exceed_at, last_notified_at,
                                               last_value, threshold, exceed_count, notify_ids,
                                               resolved_notify_pending, updated_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NOW())
               ON CONFLICT (host_id, metric) DO UPDATE SET
                   status = EXCLUDED.status,
                   started_at = EXCLUDED.started_at,
                   opened_at = EXCLUDED.opened_at,
                   resolved_at = EXCLUDED.resolved_at,
                   last_exceed_at = EXCLUDED.last_exceed_at,
                   last_notified_at = EXCLUDED.last_notified_at,
                   last_value = EXCLUDED.last_value,
                   threshold = EXCLUDED.threshold,
                   exceed_count = EXCLUDED.exceed_count,
                   notify_ids = EXCLUDED.notify_ids,
                   resolved_notify_pending = EXCLUDED.resolved_notify_pending,
                   updated_at = NOW()",
        )
        .bind(episode.host_id)
        .bind(episode.metric)
        .bind(episode.status.as_str())
        .bind(episode.started_at)
        .bind(episode.opened_at)
        .bind(episode.resolved_at)
        .bind(episode.last_exceed_at)
        .bind(episode.last_notified_at)
        .bind(episode.last_value)
        .bind(i16::from(episode.threshold))
        .bind(episode.exceed_count)
        .bind(notify_ids)
        .bind(episode.resolved_notify_pending)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(super) async fn delete_row(&self, host_id: Uuid, metric: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM host_alert_episodes WHERE host_id = $1 AND metric = $2")
            .bind(host_id)
            .bind(metric)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 周期刷盘：逐 episode 持同一把评估锁，写库成功后只清除仍与库内快照
    /// 相同的 dirty 标记，避免 await 期间的新计数被旧快照清掉。
    pub async fn flush_dirty(&self) {
        let targets: Vec<EpisodeKey> = self
            .episodes
            .iter()
            .filter(|entry| entry.value().dirty || !entry.value().persisted)
            .map(|entry| *entry.key())
            .collect();
        for key in targets {
            let lock = self.episode_lock(key);
            let _guard = lock.lock().await;
            let Some(mut episode) = self.episodes.get(&key).map(|entry| entry.clone()) else {
                continue;
            };
            if let Err(e) = self.upsert(&episode).await {
                foims_common::log_error!("log.agent.episode_persist_failed", error = e);
                continue;
            }
            episode.dirty = false;
            episode.persisted = true;
            self.episodes.insert(key, episode);
        }
    }

    /// 兜底扫描：用 monitored_hosts 快照列评估一轮（复位停止上报的主机告警），
    /// 清理主机已不在 active 集合的 episode，回收过期 resolved，最后刷盘。
    pub async fn sweep_once(&self) {
        // 启动恢复失败时不能只扫空内存：先重试 hydrate，成功后才执行常规
        // sweep。成功标记后此调用立即返回，不会每轮全量覆盖内存状态。
        if let Err(e) = self.try_hydrate().await {
            foims_common::log_error!("log.agent.episode_hydrate_failed", error = e);
            return;
        }
        let policy = match self.policy().await {
            Ok(policy) => policy,
            Err(e) => {
                foims_common::log_error!("log.agent.alert_policy_query_failed", error = e);
                return;
            }
        };
        let hosts = match self.load_hosts().await {
            Ok(hosts) => hosts,
            Err(e) => {
                foims_common::log_error!("log.agent.episode_sweep_load_failed", error = e);
                return;
            }
        };
        if policy.thresholds.enabled {
            for host in &hosts {
                self.evaluate_with_policy(
                    &host.reference(),
                    host.values(self.snmp_coverage),
                    &policy,
                )
                .await;
            }
        }
        // 阈值停用或对应指标取消后，已确认恢复但未发出的通知仍须补偿；
        // 仅处理本轮仍存在的活动主机，删除/禁用沿用静默清理策略。
        self.retry_resolved_notifications(&hosts, &policy).await;
        self.cleanup_missing().await;
        self.purge_resolved().await;
        self.flush_dirty().await;
    }

    /// 补偿已停用指标的恢复通知。启用指标已在上面的正常评估中重试，
    /// 这里跳过以免同一轮重复发送；无读数/阈值关闭都不能吞掉 pending。
    async fn retry_resolved_notifications(
        &self,
        hosts: &[SweepHost],
        policy: &super::model::CachedPolicy,
    ) {
        let pending: Vec<EpisodeKey> = self
            .episodes
            .iter()
            .filter(|entry| entry.value().resolved_notify_pending)
            .map(|entry| *entry.key())
            .collect();
        if pending.is_empty() {
            return;
        }
        // 正常评估已尝试过的键不重复发送；未启用指标、全局停用和未纳入
        // 本轮扫描的来源（如实时 IPMI）都在下面补偿。
        let mut attempted = HashSet::new();
        if policy.thresholds.enabled {
            for host in hosts {
                for metric in ["cpu", "mem", "disk", "temp"] {
                    if crate::alerts::threshold_for_metric(&policy.thresholds, metric).is_some() {
                        attempted.insert((host.id, metric));
                    }
                }
            }
        }
        let rows = sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
            "SELECT id, hostname, ip FROM monitored_hosts WHERE status = 'active'",
        )
        .fetch_all(&self.pool)
        .await;
        let hosts: HashMap<Uuid, super::model::HostRef> = match rows {
            Ok(rows) => rows
                .into_iter()
                .map(|(id, hostname, ip)| {
                    (
                        id,
                        super::model::HostRef {
                            id,
                            hostname: hostname.unwrap_or_else(|| "-".to_string()),
                            ip: ip.unwrap_or_else(|| "-".to_string()),
                        },
                    )
                })
                .collect(),
            Err(e) => {
                foims_common::log_error!("log.agent.episode_sweep_load_failed", error = e);
                return;
            }
        };
        for key in pending {
            if attempted.contains(&key) {
                continue;
            }
            let Some(host) = hosts.get(&key.0) else {
                continue;
            };
            let lock = self.episode_lock(key);
            let _guard = lock.lock().await;
            let Some(mut episode) = self.episodes.get(&key).map(|entry| entry.clone()) else {
                continue;
            };
            if !episode.resolved_notify_pending {
                continue;
            }
            let (body_key, resolved_key) = crate::alerts::message_keys(episode.metric);
            let evaluation = MetricEvaluation {
                host,
                metric: episode.metric,
                threshold: episode.threshold,
                value: None,
                body_key,
                resolved_key,
                now: Utc::now(),
            };
            let effects = Effects {
                notify_resolved: true,
                ..Effects::default()
            };
            self.apply_effects(&mut episode, effects, &evaluation, &policy.recipients)
                .await;
            self.episodes.insert(key, episode);
        }
    }

    async fn load_hosts(&self) -> Result<Vec<SweepHost>, sqlx::Error> {
        // agent 与 SNMP 始终纳入：SNMP 开启实时覆盖时仅使用磁盘列（见
        // SweepHost::values），其余指标不能用旧快照参与状态机；IPMI 没有
        // 磁盘指标，开启实时路径后仍整来源排除。source 均为固定字面量。
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(SWEEP_SQL_PREFIX);
        qb.push("'agent', 'snmp'");
        if self.ipmi_coverage == super::IpmiAlertCoverage::PollingSnapshot {
            qb.push(", 'ipmi'");
        }
        qb.push(")");
        qb.build_query_as::<SweepHost>().fetch_all(&self.pool).await
    }

    /// 主机行被删除/禁用/离线后其 episode 不再有意义：静默清理
    /// （失联不等于恢复，不发恢复通知）。口径取全量 active 主机，不能复用
    /// 兜底扫描的结果集——IPMI 开启实时覆盖后整来源不参与兜底扫描。
    /// 查询失败时跳过清理，避免把仍在告警的 episode 误删后重复通知。
    async fn cleanup_missing(&self) {
        let active = match sqlx::query_scalar::<_, Uuid>(ACTIVE_HOST_SQL)
            .fetch_all(&self.pool)
            .await
        {
            Ok(rows) => rows,
            Err(e) => {
                foims_common::log_error!("log.agent.episode_active_hosts_load_failed", error = e);
                return;
            }
        };
        let active: HashSet<Uuid> = active.into_iter().collect();
        let stale: Vec<EpisodeKey> = self
            .episodes
            .iter()
            .filter(|entry| !active.contains(&entry.key().0))
            .map(|entry| *entry.key())
            .collect();
        for key in stale {
            let lock = self.episode_lock(key);
            let _guard = lock.lock().await;
            self.episodes.remove(&key);
            if let Err(e) = self.delete_row(key.0, key.1).await {
                foims_common::log_error!("log.agent.episode_delete_failed", error = e);
            }
        }
        // 只回收已无任何持有者/等待者的弱锁；活跃锁的 strong_count > 0。
        self.episode_locks.retain(|_, lock| lock.strong_count() > 0);
    }

    /// 回收过期 resolved：内存与库同步（超期条目按已清理对待，
    /// 此后再次超标视为全新告警，不再受旧冷却约束）。
    async fn purge_resolved(&self) {
        let cutoff = Utc::now() - chrono::Duration::seconds(RESOLVED_KEEP_SECS);
        self.episodes.retain(|_, episode| {
            // 恢复通知仍未成功时不能被保留期回收，否则长时间 DB/通知故障
            // 会让 pending 重试随条目消失；DB 旧 resolved 行可照常清理，
            // 下一次重试成功后的 upsert 会重新写入该行。
            episode.resolved_notify_pending
                || episode.status != EpisodeStatus::Resolved
                || episode.resolved_at.is_none_or(|at| at >= cutoff)
        });
        let result = sqlx::query(
            "DELETE FROM host_alert_episodes WHERE status = 'resolved' \
             AND NOT resolved_notify_pending \
             AND resolved_at < NOW() - make_interval(secs => $1)",
        )
        .bind(RESOLVED_KEEP_SECS as f64)
        .execute(&self.pool)
        .await;
        if let Err(e) = result {
            foims_common::log_error!("log.agent.episode_purge_failed", error = e);
        }
    }

    /// 常驻调度：每 [`FLUSH_INTERVAL_SECS`] 刷一次计数，每
    /// [`SWEEP_INTERVAL_SECS`] 做一轮兜底扫描；关闭信号到达即退出。
    pub fn start_sweeper(self: Arc<Self>, mut shutdown: ShutdownReceiver<()>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let sweeps_per_tick = (SWEEP_INTERVAL_SECS / FLUSH_INTERVAL_SECS).max(1);
            let mut ticks = 0u64;
            loop {
                tokio::select! {
                    _ = shutdown.recv() => break,
                    _ = tokio::time::sleep(Duration::from_secs(FLUSH_INTERVAL_SECS)) => {}
                }
                ticks += 1;
                if self.hydration_pending() {
                    // 首次 hydrate 失败后每个刷盘节拍都重试；失败时跳过
                    // flush/sweep，避免把尚未恢复的旧状态误清理或覆盖。
                    self.sweep_once().await;
                } else if ticks.is_multiple_of(sweeps_per_tick) {
                    self.sweep_once().await;
                } else {
                    self.flush_dirty().await;
                }
            }
            foims_common::log_info!("log.agent.episode_sweeper_stopped");
        })
    }
}
