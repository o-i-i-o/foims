//! PostgreSQL 连接池生命周期、健康检查与耗尽诊断。

use arc_swap::ArcSwap;
use serde::Serialize;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::time;
use tracing::debug;

use super::build_postgres_url;
use super::config::PoolConfig;
use super::metrics::{PoolMetrics, PoolMetricsSnapshot};
use crate::config::DatabaseConfig;
use crate::{log_error, log_info, log_warn};

#[derive(Clone)]
pub struct DbPool {
    pool: Arc<ArcSwap<PgPool>>,
    pub metrics: Arc<PoolMetrics>,
    pub config: Arc<RwLock<PoolConfig>>,
    pub db_config: DatabaseConfig,
}

impl DbPool {
    pub async fn new(config: &DatabaseConfig) -> Result<Self, sqlx::Error> {
        let pool_config = PoolConfig::from(config);
        Self::new_with_config(config, pool_config).await
    }

    pub async fn new_with_config(
        config: &DatabaseConfig,
        pool_config: PoolConfig,
    ) -> Result<Self, sqlx::Error> {
        if let Err(e) = pool_config.validate() {
            return Err(sqlx::Error::Configuration(e.into()));
        }

        let url = build_postgres_url(config, &config.database);
        let pool = Self::create_pool(&url, &pool_config).await?;

        log_info!(
            "system.db_pool_created",
            max = pool_config.max_connections,
            min = pool_config.min_connections,
            acquire_timeout = pool_config.acquire_timeout_secs,
            idle_timeout = pool_config.idle_timeout_secs,
            max_lifetime = pool_config.max_lifetime_secs
        );

        Ok(Self {
            pool: Arc::new(ArcSwap::from(Arc::new(pool))),
            metrics: Arc::new(PoolMetrics::new()),
            config: Arc::new(RwLock::new(pool_config)),
            db_config: config.clone(),
        })
    }

    fn get_pool(&self) -> Arc<PgPool> {
        self.pool.load_full()
    }

    async fn create_pool(url: &str, config: &PoolConfig) -> Result<PgPool, sqlx::Error> {
        let statement_timeout_secs = config.query_timeout_secs;
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(config.max_connections)
            .min_connections(config.min_connections)
            .acquire_timeout(Duration::from_secs(config.acquire_timeout_secs))
            .idle_timeout(Some(Duration::from_secs(config.idle_timeout_secs)))
            .max_lifetime(Some(Duration::from_secs(config.max_lifetime_secs)))
            .test_before_acquire(config.test_before_acquire)
            // 每连接执行 SET statement_timeout，使「查询超时」配置真实生效
            // （服务端中断超时语句，防止慢查询长期占用连接）。
            // SET 语句不支持绑定参数；值为经 validate() 保证 > 0 的 u64，
            // 乘 1000 转毫秒后纯数字经 QueryBuilder push 拼接，无注入面
            .after_connect(move |conn, _meta| {
                Box::pin(async move {
                    sqlx::QueryBuilder::<sqlx::Postgres>::new("SET statement_timeout = ")
                        .push(statement_timeout_secs * 1000)
                        .build()
                        .execute(conn)
                        .await?;
                    Ok(())
                })
            })
            .connect(url)
            .await
    }

    #[must_use]
    pub fn get_conn(&self) -> PgPool {
        self.update_metrics();
        (*self.get_pool()).clone()
    }

    pub async fn begin(&self) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, sqlx::Error> {
        let pool = self.get_pool();
        pool.begin().await
    }

    pub async fn health_check(&self) -> Result<bool, sqlx::Error> {
        let pool = self.get_pool();
        let result = time::timeout(
            Duration::from_secs(5),
            sqlx::query("SELECT 1").execute(&*pool),
        )
        .await;
        match result {
            Ok(Ok(_)) => Ok(true),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(sqlx::Error::PoolTimedOut),
        }
    }

    fn update_metrics(&self) {
        let pool = self.get_pool();
        let total = pool.size();
        let idle = pool.num_idle() as u32;
        let active = total.saturating_sub(idle);
        self.metrics.update_connection_counts(active, idle);
    }

    fn check_connection_leak(&self) {
        let pool = self.get_pool();
        let total = pool.size();
        let idle = pool.num_idle() as u32;
        let active = total.saturating_sub(idle);

        if total == 0 {
            return;
        }

        let utilization = active as f32 / total as f32;
        let config = self.config.try_read();
        let threshold = config
            .as_ref()
            .map(|c| c.leak_detection_threshold)
            .unwrap_or(0.9);

        if utilization >= threshold {
            self.metrics.record_leak_warning();
            log_warn!(
                "log.db.pool_near_exhausted",
                active = active,
                total = total,
                utilization = format!("{:.1}", utilization * 100.0),
                threshold = format!("{:.1}", threshold * 100.0)
            );
        }

        if active == total && total > 0 {
            log_error!(
                "log.db.pool_exhausted",
                total = total,
                waiting = self.metrics.inflight_requests.load(Ordering::Relaxed)
            );
        }
    }

    #[must_use]
    pub fn get_metrics(&self) -> PoolMetricsSnapshot {
        self.metrics.snapshot()
    }

    #[must_use]
    pub fn get_pool_status(&self) -> PoolStatus {
        let pool = self.get_pool();
        PoolStatus {
            size: pool.size(),
            num_idle: pool.num_idle() as u32,
            is_closed: pool.is_closed(),
        }
    }

    pub fn start_health_check_task(
        &self,
        interval_seconds: u64,
        mut shutdown_rx: tokio::sync::broadcast::Receiver<()>,
    ) {
        let pool_clone = self.clone();
        tokio::spawn(async move {
            let mut interval = time::interval(Duration::from_secs(interval_seconds));
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        let check_result = pool_clone.health_check().await;
                        match check_result {
                            Ok(_) => debug!("db pool health check passed"),
                            Err(e) => {
                                let metrics = pool_clone.get_metrics();
                                let status = pool_clone.get_pool_status();
                                log_error!(
                                    "log.db.health_check_failed",
                                    error = e,
                                    active = metrics.active_connections,
                                    idle = metrics.idle_connections,
                                    waiting = metrics.inflight_requests,
                                    size = status.size
                                );
                            }
                        }

                        pool_clone.update_metrics();
                        pool_clone.check_connection_leak();

                        let metrics = pool_clone.get_metrics();
                        let status = pool_clone.get_pool_status();
                        if metrics.inflight_requests > 0 || (status.size > 0 && metrics.active_connections as f32 / status.size as f32 > 0.8) {
                            log_info!(
                                "log.db.pool_status",
                                active = metrics.active_connections,
                                idle = metrics.idle_connections,
                                waiting = metrics.inflight_requests,
                                size = status.size
                            );
                        }
                    }
                    _ = shutdown_rx.recv() => {
                        log_info!("log.db.health_check_stopped");
                        break;
                    }
                }
            }
        });
    }

    pub async fn close(&self) {
        let pool = self.get_pool();
        pool.close().await;
        log_info!("log.db.pool_closed");
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PoolStatus {
    pub size: u32,
    pub num_idle: u32,
    pub is_closed: bool,
}
