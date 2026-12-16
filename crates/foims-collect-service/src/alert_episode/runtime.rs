//! `AlertRuntime` 定义、策略缓存与单次评估主流程。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use chrono::Utc;
use dashmap::DashMap;
use foims_notify::notification_rows_for_recipients;
use sqlx::PgPool;
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::alerts::{self, MetricValues, NOTIFICATION_TITLE_KEY, NOTIFICATION_TYPE};

use super::consts::{EpisodeKey, POLICY_TTL_SECS};
use super::message::host_alert_message;
use super::model::{
    CachedPolicy, EmailAlert, EpisodeRow, HostRef, IpmiAlertCoverage, MetricEvaluation,
    SnmpAlertCoverage, alert_content,
};
use super::state::{AlertWindows, Effects, Episode};

/// 读取告警运行时的 AppState 能力（避免 collect-service 反向依赖主 crate）。
///
/// 返回 None 表示本进程未启用告警评估（初始化模式无连接池），调用方据此跳过
/// 评估与配置补扫。
pub trait AlertProvider {
    fn alert_runtime(&self) -> Option<Arc<AlertRuntime>>;
}

/// 告警评估运行时：阈值缓存 + 内存 episode 表 + episode 持久化与通知。
///
/// 进程内单实例（由 main.rs 构造，经 [`AlertProvider`] 与各采集上下文共享）。
/// 初始化模式无数据库连接池时不构造，评估路径缺席。
pub struct AlertRuntime {
    pub(super) pool: PgPool,
    /// 已评估的 episode（含 Pending/Resolved，规模受告警数约束）
    pub(super) episodes: DashMap<EpisodeKey, Episode>,
    /// 每 host+metric 一把异步锁，串行化评估中的 await 副作用与周期刷盘。
    pub(super) episode_locks: DashMap<EpisodeKey, Weak<tokio::sync::Mutex<()>>>,
    policy: RwLock<Option<CachedPolicy>>,
    /// 配置保存后置位：下一轮评估强制重载阈值与收件人
    policy_stale: AtomicBool,
    /// 首次成功恢复后完成；失败自动保持未初始化，由 sweeper 周期重试。
    hydrated: tokio::sync::OnceCell<()>,
    /// SNMP 主机的指标覆盖来源：实时路径负责 cpu/mem/temp 时，兜底扫描保留
    /// source='snmp' 行但只投影 disk_pct，避免旧快照干扰实时指标，同时让
    /// 没有秒级来源的磁盘告警继续由 5 分钟快照维护。
    pub(super) snmp_coverage: SnmpAlertCoverage,
    /// IPMI 主机的指标覆盖来源：实时路径负责温度时，兜底扫描跳过
    /// source='ipmi' 行；未覆盖时仍使用带外轮询快照。
    pub(super) ipmi_coverage: IpmiAlertCoverage,
}

impl AlertRuntime {
    pub fn new(
        pool: PgPool,
        snmp_coverage: SnmpAlertCoverage,
        ipmi_coverage: IpmiAlertCoverage,
    ) -> Self {
        Self {
            pool,
            episodes: DashMap::new(),
            episode_locks: DashMap::new(),
            policy: RwLock::new(None),
            policy_stale: AtomicBool::new(true),
            hydrated: tokio::sync::OnceCell::new(),
            snmp_coverage,
            ipmi_coverage,
        }
    }

    /// 阈值配置变更：作废缓存，下一轮评估重新读取。
    pub fn invalidate_policy(&self) {
        self.policy_stale.store(true, Ordering::Relaxed);
    }

    /// 启动时恢复既有 episode；失败由 sweeper 下一轮重试，不阻塞采集启动。
    pub async fn hydrate(&self) {
        if let Err(error) = self.try_hydrate().await {
            foims_common::log_error!("log.agent.episode_hydrate_failed", error = error);
        }
    }

    /// 实际恢复尝试：成功后不再全量覆盖运行中的内存状态，失败保持未完成。
    pub(super) async fn try_hydrate(&self) -> Result<(), sqlx::Error> {
        self.hydrate_with(|| {
            sqlx::query_as::<_, EpisodeRow>(
                "SELECT host_id, metric, status, started_at, opened_at, resolved_at, \
                        last_exceed_at, last_notified_at, last_value, threshold, \
                        exceed_count, notify_ids, resolved_notify_pending \
                 FROM host_alert_episodes",
            )
            .fetch_all(&self.pool)
        })
        .await
    }

    /// 加载函数可注入，用于在无真实 PostgreSQL 时验证失败重试状态机。
    pub(super) async fn hydrate_with<F, Fut>(&self, load: F) -> Result<(), sqlx::Error>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Vec<EpisodeRow>, sqlx::Error>>,
    {
        self.hydrated
            .get_or_try_init(|| async {
                let rows = load().await?;
                let mut loaded = 0usize;
                for row in rows {
                    let Some(episode) = row.into_episode() else {
                        continue;
                    };
                    let key = (episode.host_id, episode.metric);
                    // 失败重试窗口内可能已有新状态；vacant 插入不覆盖它。
                    if let dashmap::mapref::entry::Entry::Vacant(entry) = self.episodes.entry(key)
                    {
                        entry.insert(episode);
                        loaded += 1;
                    }
                }
                if loaded > 0 {
                    foims_common::log_info!("log.agent.episode_hydrated", episodes = loaded);
                }
                Ok::<(), sqlx::Error>(())
            })
            .await?;
        Ok(())
    }

    pub(super) fn hydration_pending(&self) -> bool {
        !self.hydrated.initialized()
    }

    /// 取评估策略：缓存有效期内直接复用；阈值或收件人查询失败返回 Err，
    /// 调用方跳过本轮且不写失败缓存，下一次评估立即重试。
    pub(super) async fn policy(&self) -> Result<CachedPolicy, sqlx::Error> {
        let stale = self.policy_stale.load(Ordering::Relaxed);
        {
            let cached = self.policy.read().await;
            if let Some(policy) = cached.as_ref()
                && !stale
                && (Utc::now() - policy.loaded_at).num_seconds() < POLICY_TTL_SECS
            {
                return Ok(policy.clone());
            }
        }
        let thresholds = alerts::load_thresholds(&self.pool).await?;
        let recipients = alerts::admin_recipient_ids(&self.pool).await?;
        let policy = CachedPolicy {
            thresholds,
            recipients,
            loaded_at: Utc::now(),
        };
        *self.policy.write().await = Some(policy.clone());
        self.policy_stale.store(false, Ordering::Relaxed);
        Ok(policy)
    }

    /// 单台主机一轮评估（实时与上报路径入口）。DB 错误记录后跳过本轮，
    /// 不向上影响指标采集与上报响应。
    pub async fn evaluate_host(&self, host: &HostRef, values: MetricValues) {
        // 首次 hydrate 失败时内存不是完整事实源，直接评估可能重开已通知的
        // episode。恢复成功前只跳过告警，不影响采集、快照与趋势聚合。
        if self.hydration_pending() {
            return;
        }
        let policy = match self.policy().await {
            Ok(policy) => policy,
            Err(e) => {
                foims_common::log_error!("log.agent.alert_policy_query_failed", error = e);
                return;
            }
        };
        if !policy.thresholds.enabled {
            return;
        }
        self.evaluate_with_policy(host, values, &policy).await;
    }

    /// 获取单个 episode 的串行锁。锁表只保存 Weak：调用方和等待者持有 Arc，
    /// 无引用后可由清理流程回收，避免删除主机后锁键永久增长。
    pub(super) fn episode_lock(&self, key: EpisodeKey) -> Arc<tokio::sync::Mutex<()>> {
        let mut entry = self.episode_locks.entry(key).or_default();
        if let Some(lock) = entry.upgrade() {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
    }

    pub(super) async fn evaluate_with_policy(
        &self,
        host: &HostRef,
        values: MetricValues,
        policy: &CachedPolicy,
    ) {
        let windows = AlertWindows::from_thresholds(&policy.thresholds);
        let now = Utc::now();
        for spec in alerts::metric_specs(&policy.thresholds, values) {
            let Some(threshold) = spec.threshold else {
                continue;
            };
            let evaluation = MetricEvaluation {
                host,
                metric: spec.metric,
                threshold,
                value: spec.value,
                body_key: spec.body_key,
                resolved_key: spec.resolved_key,
                now,
            };
            self.evaluate_metric(&evaluation, &windows, policy).await;
        }
    }

    /// 单指标评估：先在内存里推进状态（无副作用时不留痕），再执行副作用。
    async fn evaluate_metric(
        &self,
        ev: &MetricEvaluation<'_>,
        windows: &AlertWindows,
        policy: &CachedPolicy,
    ) {
        let key = (ev.host.id, ev.metric);
        // 锁必须覆盖状态推进、通知 await 与最终回插；否则并发评估会用旧克隆
        // 覆盖计数和通知 ID，并重复触发 open/renotify。
        let lock = self.episode_lock(key);
        let _guard = lock.lock().await;
        // 常见路径快进：没有进行中的 episode 且本次未超标，不建条目也不写库
        let exceeding = ev.value.is_some_and(|v| v > f64::from(ev.threshold));
        if !exceeding && !self.episodes.contains_key(&key) {
            return;
        }

        let (mut episode, effects) = match self.episodes.get(&key) {
            Some(existing) => {
                let mut episode = existing.clone();
                let effects = episode.step(ev.value, ev.threshold, windows, ev.now);
                if episode.is_placeholder() {
                    self.episodes.remove(&key);
                    return;
                }
                (episode, effects)
            }
            None => {
                let mut episode = Episode::pristine(ev.host.id, ev.metric, ev.threshold, ev.now);
                let effects = episode.step(ev.value, ev.threshold, windows, ev.now);
                if episode.is_placeholder() {
                    return;
                }
                (episode, effects)
            }
        };

        if effects.delete {
            self.episodes.remove(&key);
            if episode.persisted
                && let Err(e) = self.delete_row(ev.host.id, ev.metric).await
            {
                foims_common::log_error!("log.agent.episode_delete_failed", error = e);
            }
            return;
        }
        if effects.is_none() {
            // step 可能只增加了 dirty 计数而无需立即落库/通知，仍须回插。
            self.episodes.insert(key, episode);
            return;
        }
        self.apply_effects(&mut episode, effects, ev, &policy.recipients)
            .await;
        self.episodes.insert(key, episode);
    }

    /// 执行 [`Effects`]：发通知 + 落盘。任一步失败只记日志并保持「未通知」态，
    /// 由下一轮观测重试（宁可重复，不遗漏告警）。
    pub(super) async fn apply_effects(
        &self,
        episode: &mut Episode,
        effects: Effects,
        ev: &MetricEvaluation<'_>,
        recipients: &[Uuid],
    ) {
        if effects.notify_open || effects.renotify {
            let content = alert_content(ev.host, episode, ev.body_key);
            let email = effects.notify_open.then_some(EmailAlert {
                metric: episode.metric,
                value: episode.last_value,
                threshold: episode.threshold,
            });
            match self
                .notify(ev.host, episode, &content, email, recipients)
                .await
            {
                Ok(ids) => {
                    episode.notify_ids = ids;
                    episode.last_notified_at = Some(ev.now);
                }
                Err(e) => foims_common::log_error!("log.agent.alert_notify_failed", error = e),
            }
            episode.persisted = true;
            if let Err(e) = self.upsert(episode).await {
                foims_common::log_error!("log.agent.episode_persist_failed", error = e);
            }
            return;
        }

        if effects.notify_resolved {
            // 先把 pending=true 落库再发送；若进程在发送/清除之间退出，
            // hydrate 后仍可补偿。首次落库失败则不发送，等待下轮重试。
            if let Err(e) = self.upsert(episode).await {
                episode.persisted = false;
                episode.dirty = true;
                foims_common::log_error!("log.agent.episode_persist_failed", error = e);
                return;
            }
            episode.persisted = true;
            episode.dirty = false;
            let content = alert_content(ev.host, episode, ev.resolved_key);
            match self
                .notify(ev.host, episode, &content, None, recipients)
                .await
            {
                Ok(_) => {
                    episode.notify_ids.clear();
                    episode.resolved_notify_pending = false;
                }
                // 保留 pending=true，后续评估与 sweep 继续重试。
                Err(e) => foims_common::log_error!("log.agent.alert_notify_failed", error = e),
            }
            if let Err(e) = self.upsert(episode).await {
                // 通知可能已成功但 pending 清除未提交；保留 dirty，重启前由
                // 周期刷盘补发清除，崩溃后则按至少一次语义允许重复通知。
                episode.dirty = true;
                foims_common::log_error!("log.agent.episode_persist_failed", error = e);
            } else {
                episode.dirty = false;
            }
            return;
        }

        if effects.refresh {
            let content = alert_content(ev.host, episode, ev.body_key);
            if let Err(e) = self
                .refresh_notifications(&episode.notify_ids, &content)
                .await
            {
                foims_common::log_error!("log.agent.alert_accumulate_failed", error = e);
            }
            return;
        }

        if effects.persist {
            episode.persisted = true;
            if let Err(e) = self.upsert(episode).await {
                foims_common::log_error!("log.agent.episode_persist_failed", error = e);
            }
        }
    }

    /// 批量写入全部管理员的站内通知，返回新行 ID（静默窗口内就地刷新按 ID 更新）。
    async fn notify(
        &self,
        host: &HostRef,
        episode: &Episode,
        content: &str,
        email: Option<EmailAlert<'_>>,
        recipients: &[Uuid],
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let rows = notification_rows_for_recipients(
            NOTIFICATION_TITLE_KEY,
            content,
            NOTIFICATION_TYPE,
            recipients,
        );
        let ids = if rows.is_empty() {
            Vec::new()
        } else {
            let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new(
                "INSERT INTO notifications \
                 (id, user_id, title, content, notification_type, read, created_at) ",
            );
            let created_at = Utc::now();
            builder.push_values(&rows, |mut row, notification| {
                row.push_bind(Uuid::new_v4())
                    .push_bind(notification.3)
                    .push_bind(&notification.0)
                    .push_bind(&notification.1)
                    .push_bind(&notification.2)
                    .push_bind(false)
                    .push_bind(created_at);
            });
            builder.push(" RETURNING id, user_id");
            let inserted = builder
                .build_query_as::<(Uuid, Uuid)>()
                .fetch_all(&self.pool)
                .await?;
            // RETURNING 不保证顺序，按 user_id 与本轮收件人对齐，避免丢失 ID。
            let mut ids_by_user = inserted
                .into_iter()
                .map(|(id, user_id)| (user_id, id))
                .collect::<std::collections::HashMap<_, _>>();
            recipients
                .iter()
                .map(|user_id| ids_by_user.remove(user_id).ok_or(sqlx::Error::RowNotFound))
                .collect::<Result<Vec<_>, _>>()?
        };
        foims_common::log_info!(
            "log.agent.episode_notified",
            hostname = host.hostname.as_str(),
            metric = episode.metric,
            recipients = recipients.len()
        );

        // 邮件 + Webhook 双渠道按订阅过滤外发：邮件发送失败只记日志——邮件
        // 丢失可接受，站内通知失败才保持未通知态重试；Webhook 内部按各目标
        // 订阅过滤逐条尽力推送
        if let Some(email) = &email {
            let (title, body) = host_alert_message(
                &host.hostname,
                &host.ip,
                email.metric,
                email.value,
                email.threshold,
            );
            if let Err(e) = foims_notify::push(
                &self.pool,
                foims_notify::NotifyKind::AgentAlert,
                &title,
                &body,
            )
            .await
            {
                foims_common::log_error!(
                    "log.agent.alert_email_send_failed",
                    hostname = host.hostname.as_str(),
                    metric = email.metric,
                    error = e
                );
            }
        }
        Ok(ids)
    }
}
