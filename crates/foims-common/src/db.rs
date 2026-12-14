//! 数据库连接池构建与健康管理。

use arc_swap::ArcSwap;
use serde::Serialize;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;
use tokio::time;
use tracing::debug;
use uuid::Uuid;

use crate::config::DatabaseConfig;
use crate::{AppMessage, log_error, log_info, log_warn, msg};

/// 对 PostgreSQL URL 中的用户信息与路径组件做百分号编码。
pub fn url_encode_component(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                result.push(byte as char);
            }
            _ => {
                result.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    result
}

/// 将配置中的 PostgreSQL 主机归一为 CLI 与 pgpass 使用的裸主机形式。
///
/// URL 中的 IPv6 主机需要方括号，而 `psql`/`pg_dump -h` 与 pgpass 主机
/// 字段使用裸地址；`[::1]` 直接传给后两者会导致连接或口令匹配失败。
#[must_use]
pub fn normalize_postgres_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .filter(|inner| !inner.is_empty())
        .unwrap_or(host)
}

/// 基于共享数据库配置构造唯一的 PostgreSQL 连接 URL。
///
/// `database` 允许调用方连接 `postgres` 维护库而非配置中的业务库。
/// 用户名、密码和库名按 URL 组件编码；IPv6 主机先去除配置中可能存在的
/// 方括号，再按 URL 语法统一包裹，避免重复包裹。
#[must_use]
pub fn build_postgres_url(config: &DatabaseConfig, database: &str) -> String {
    let host = normalize_postgres_host(&config.host);
    let url_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!(
        "postgres://{}:{}@{}:{}/{}",
        url_encode_component(&config.username),
        url_encode_component(&config.password),
        url_host,
        config.port,
        url_encode_component(database)
    )
}

/// 组织树、在用模板与房间组织归属的全局事务级写锁。
///
/// 组织创建原本按“父组织→模板”加行锁，房间更新按“房间→组织”加锁；
/// CSV 还会批量触碰多棵树。用一把固定咨询锁把这些低频路径统一为
/// “组织路径锁→行锁”，避免批量导入与 API 形成跨表反向等待。
pub const ORGANIZATION_PATH_WRITE_LOCK_KEY: i64 = 7_132_341_928_754_111;

/// 获取组织路径/模板写锁；必须在事务内调用，随提交或回滚自动释放。
pub async fn acquire_organization_path_write_lock(
    conn: &mut sqlx::PgConnection,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ORGANIZATION_PATH_WRITE_LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// 天数类定时任务（日志清理、IP 状态同步）的默认保留/判停天数。
pub const DEFAULT_TASK_DAYS: i32 = 30;
/// 天数类定时任务允许的最小整数天数。
pub const MIN_TASK_DAYS: i64 = 1;
/// 天数类定时任务允许的最大整数天数（约 10 年）。
pub const MAX_TASK_DAYS: i64 = 3650;

/// 严格解析定时任务配置中的 `days`。
///
/// 只有键完全缺失时才使用 [`DEFAULT_TASK_DAYS`]；显式 null、字符串、
/// 布尔、小数和越界整数都必须拒绝，不能静默回落为 30 后误删数据。
/// 创建、更新与执行器共用此入口，确保落库前和运行时口径一致。
pub fn parse_task_days_config(config: &serde_json::Value) -> Result<i32, AppMessage> {
    let invalid = || msg("server.common.invalid_param").with("param", "days (integer in 1..=3650)");
    // 配置根必须是对象；只有对象中缺少 days 键才允许默认值。
    let Some(object) = config.as_object() else {
        return Err(invalid());
    };
    let Some(value) = object.get("days") else {
        return Ok(DEFAULT_TASK_DAYS);
    };
    let days = value.as_i64().ok_or_else(invalid)?;
    if !(MIN_TASK_DAYS..=MAX_TASK_DAYS).contains(&days) {
        return Err(invalid());
    }
    i32::try_from(days).map_err(|_| invalid())
}

/// 采集/离线判定类任务的间隔下限（秒），与任务类型目录保持一致。
pub const MIN_TASK_INTERVAL_SECS: u64 = 60;
/// 采集/离线判定类任务的间隔上限（秒，一天）。
pub const MAX_TASK_INTERVAL_SECS: u64 = 86_400;

/// 严格读取任务自身的 `interval_secs`；缺失时使用代码默认值。
///
/// 与旧的“非法值静默回退”不同，已持久化的非法配置必须让本轮失败并提示
/// 管理员修复，避免页面和离线判定/采集阈值实际行为不一致。
pub fn parse_task_interval_secs(
    config: &serde_json::Value,
    default: u64,
) -> Result<u64, AppMessage> {
    let invalid = || {
        msg("server.common.invalid_param").with(
            "param",
            format!(
                "interval_secs (integer in {MIN_TASK_INTERVAL_SECS}..={MAX_TASK_INTERVAL_SECS})"
            ),
        )
    };
    let object = config.as_object().ok_or_else(invalid)?;
    let Some(value) = object.get("interval_secs") else {
        return Ok(default);
    };
    let interval = value.as_u64().ok_or_else(invalid)?;
    if !(MIN_TASK_INTERVAL_SECS..=MAX_TASK_INTERVAL_SECS).contains(&interval) {
        return Err(invalid());
    }
    Ok(interval)
}

/// 设备探测用 IP：该设备网口的 IP 按 `created_at` 升序取首个（多地址时
/// 口径固定为最早登记的一条，`id` 作确定性 tiebreaker），未登记返回 None。
///
/// SNMP / IPMI 等带外探测共用同一口径，避免各域各写一份 SQL 出现排序差异。
pub async fn device_probe_ip(
    pool: &PgPool,
    device_id: &Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let ip_address: Option<String> = sqlx::query_scalar(
        r"SELECT host(i.ip_address) FROM interface_ips i
           JOIN device_interfaces di ON i.device_interface_id = di.id
           WHERE di.device_id = $1
           ORDER BY i.created_at, i.id LIMIT 1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await?
    .flatten();

    Ok(ip_address.filter(|ip| !ip.is_empty()))
}

#[derive(Debug, Default)]
pub struct PoolMetrics {
    pub active_connections: AtomicU32,
    pub idle_connections: AtomicU32,
    pub inflight_requests: AtomicU32,
    pub total_requests: AtomicU64,
    pub failed_requests: AtomicU64,
    pub avg_request_time_ms: AtomicU64,
    pub last_updated: AtomicU64,
    pub leak_warning_count: AtomicU32,
}

impl PoolMetrics {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_connections: AtomicU32::new(0),
            idle_connections: AtomicU32::new(0),
            inflight_requests: AtomicU32::new(0),
            total_requests: AtomicU64::new(0),
            failed_requests: AtomicU64::new(0),
            avg_request_time_ms: AtomicU64::new(0),
            last_updated: AtomicU64::new(0),
            leak_warning_count: AtomicU32::new(0),
        }
    }

    pub fn record_request_start(&self) {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        self.inflight_requests.fetch_add(1, Ordering::Relaxed);
    }

    /// API 在途请求计数守卫：`record_request_start` 的配对封装。
    /// 正常路径调用 [`RequestMetricGuard::finish`] 记账整个 handler 耗时并消费守卫；
    /// handler panic 展开时经 [`Drop`] 兜底回退 inflight_requests，避免指标单调虚高。
    pub fn begin_request(&self) -> RequestMetricGuard<'_> {
        self.record_request_start();
        RequestMetricGuard {
            metrics: Some(self),
            start: std::time::Instant::now(),
        }
    }

    pub fn record_request_complete(&self, wait_time_ms: u64, success: bool) {
        self.inflight_requests.fetch_sub(1, Ordering::Relaxed);

        if !success {
            self.failed_requests.fetch_add(1, Ordering::Relaxed);
        }

        self.update_avg_request_time(wait_time_ms);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_else(|e| {
                log_warn!("log.db.system_time_abnormal", error = e);
                0
            });
        self.last_updated.store(now, Ordering::Relaxed);
    }

    fn update_avg_request_time(&self, wait_time_ms: u64) {
        let mut current = self.avg_request_time_ms.load(Ordering::Relaxed);
        loop {
            let new_avg = if current == 0 {
                wait_time_ms
            } else {
                (current * 9 + wait_time_ms) / 10
            };
            match self.avg_request_time_ms.compare_exchange_weak(
                current,
                new_avg,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    pub fn update_connection_counts(&self, active: u32, idle: u32) {
        self.active_connections.store(active, Ordering::Relaxed);
        self.idle_connections.store(idle, Ordering::Relaxed);
    }

    pub fn record_leak_warning(&self) {
        self.leak_warning_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> PoolMetricsSnapshot {
        PoolMetricsSnapshot {
            active_connections: self.active_connections.load(Ordering::Relaxed),
            idle_connections: self.idle_connections.load(Ordering::Relaxed),
            inflight_requests: self.inflight_requests.load(Ordering::Relaxed),
            total_requests: self.total_requests.load(Ordering::Relaxed),
            failed_requests: self.failed_requests.load(Ordering::Relaxed),
            avg_request_time_ms: self.avg_request_time_ms.load(Ordering::Relaxed),
            last_updated: self.last_updated.load(Ordering::Relaxed),
            leak_warning_count: self.leak_warning_count.load(Ordering::Relaxed),
        }
    }
}

/// [`PoolMetrics::begin_request`] 返回的 API 请求计数与总耗时守卫。
/// `metrics` 为 `None` 表示已完成记账（finish 消费），Drop 时不再重复回退。
pub struct RequestMetricGuard<'a> {
    metrics: Option<&'a PoolMetrics>,
    start: std::time::Instant,
}

impl RequestMetricGuard<'_> {
    /// 正常路径完成记账：回退在途计数并累计 API 总耗时/成败，随后消费守卫。
    pub fn finish(mut self, success: bool) {
        if let Some(metrics) = self.metrics.take() {
            metrics.record_request_complete(
                u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX),
                success,
            );
        }
    }
}

impl std::ops::Drop for RequestMetricGuard<'_> {
    fn drop(&mut self) {
        // panic 展开路径：完整指标无从判定，仅回退等待计数防止单调虚高
        if let Some(metrics) = self.metrics.take() {
            metrics.inflight_requests.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// 连接池指标快照（GET /api/system/info 的 pool_metrics 载荷）
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct PoolMetricsSnapshot {
    pub active_connections: u32,
    pub idle_connections: u32,
    pub inflight_requests: u32,
    pub total_requests: u64,
    pub failed_requests: u64,
    pub avg_request_time_ms: u64,
    pub last_updated: u64,
    pub leak_warning_count: u32,
}

#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    pub test_before_acquire: bool,
    pub health_check_interval_secs: u64,
    pub query_timeout_secs: u64,
    pub leak_detection_threshold: f32,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            test_before_acquire: true,
            health_check_interval_secs: 30,
            query_timeout_secs: 30,
            leak_detection_threshold: 0.9,
        }
    }
}

impl PoolConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_connections == 0 {
            return Err("max_connections must be greater than 0".to_string());
        }
        if self.min_connections > self.max_connections {
            return Err(format!(
                "min_connections ({}) must be less than or equal to max_connections ({})",
                self.min_connections, self.max_connections
            ));
        }
        if self.acquire_timeout_secs == 0 {
            return Err("acquire_timeout_secs must be greater than 0".to_string());
        }
        if self.idle_timeout_secs == 0 {
            return Err("idle_timeout_secs must be greater than 0".to_string());
        }
        if self.max_lifetime_secs == 0 {
            return Err("max_lifetime_secs must be greater than 0".to_string());
        }
        if self.max_lifetime_secs < self.idle_timeout_secs {
            return Err(format!(
                "max_lifetime_secs ({}) should be greater than or equal to idle_timeout_secs ({})",
                self.max_lifetime_secs, self.idle_timeout_secs
            ));
        }
        if self.query_timeout_secs == 0 {
            return Err("query_timeout_secs must be greater than 0".to_string());
        }
        if self.leak_detection_threshold <= 0.0 || self.leak_detection_threshold > 1.0 {
            return Err(format!(
                "leak_detection_threshold ({}) must be in range (0.0, 1.0]",
                self.leak_detection_threshold
            ));
        }
        Ok(())
    }
}

impl From<&DatabaseConfig> for PoolConfig {
    fn from(config: &DatabaseConfig) -> Self {
        Self {
            max_connections: config.max_connections,
            // 保持纯转换：不静默钳制 min；min > max 由 PoolConfig::validate 拒绝，
            // 避免配置错误被隐藏且校验分支对 From 入口不可达。
            min_connections: config.min_connections,
            acquire_timeout_secs: config.acquire_timeout_secs,
            idle_timeout_secs: config.idle_timeout_secs,
            max_lifetime_secs: config.max_lifetime_secs,
            test_before_acquire: true,
            health_check_interval_secs: config.health_check_interval_secs,
            query_timeout_secs: config.query_timeout_secs,
            leak_detection_threshold: 0.9,
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_database_config() -> DatabaseConfig {
        DatabaseConfig {
            host: "localhost".to_string(),
            port: 5432,
            database: "test".to_string(),
            username: "user".to_string(),
            password: "pass".to_string(),
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            query_timeout_secs: 30,
            health_check_interval_secs: 30,
        }
    }

    #[tokio::test]
    async fn test_pool_metrics() {
        let metrics = PoolMetrics::new();

        metrics.record_request_start();
        assert_eq!(metrics.total_requests.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.inflight_requests.load(Ordering::Relaxed), 1);

        metrics.record_request_complete(100, true);
        assert_eq!(metrics.inflight_requests.load(Ordering::Relaxed), 0);
        assert_eq!(metrics.avg_request_time_ms.load(Ordering::Relaxed), 100);

        metrics.update_connection_counts(5, 3);
        assert_eq!(metrics.active_connections.load(Ordering::Relaxed), 5);
        assert_eq!(metrics.idle_connections.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn test_pool_config_default() {
        let config = PoolConfig::default();
        assert_eq!(config.max_connections, 10);
        assert_eq!(config.min_connections, 5);
        assert_eq!(config.acquire_timeout_secs, 15);
        assert_eq!(config.health_check_interval_secs, 30);
    }

    #[test]
    fn test_pool_config_validation() {
        let valid_config = PoolConfig::default();
        assert!(valid_config.validate().is_ok());

        let invalid_config = PoolConfig {
            max_connections: 0,
            ..Default::default()
        };
        assert!(invalid_config.validate().is_err());

        let invalid_config2 = PoolConfig {
            min_connections: 100,
            max_connections: 10,
            ..Default::default()
        };
        assert!(invalid_config2.validate().is_err());

        let invalid_config3 = PoolConfig {
            max_lifetime_secs: 60,
            idle_timeout_secs: 120,
            ..Default::default()
        };
        assert!(invalid_config3.validate().is_err());
    }

    #[test]
    fn test_pool_config_min_connections_validation() {
        let db_config = test_database_config();
        let pool_config = PoolConfig::from(&db_config);
        assert_eq!(pool_config.min_connections, 5);
        assert!(pool_config.min_connections <= pool_config.max_connections);

        let mut invalid_db_config = db_config;
        invalid_db_config.min_connections = 20;
        let invalid_pool_config = PoolConfig::from(&invalid_db_config);
        assert_eq!(
            invalid_pool_config.min_connections, 20,
            "From 应保留原始值而不是静默钳制"
        );
        assert!(
            invalid_pool_config.validate().is_err(),
            "min > max 必须由 validate 显式拒绝"
        );
    }

    #[test]
    fn postgres_url_编码用户名密码和库名() {
        let mut config = test_database_config();
        config.username = "u@ser".to_string();
        config.password = r"p:ss/w\?".to_string();

        assert_eq!(
            build_postgres_url(&config, "my/db"),
            "postgres://u%40ser:p%3Ass%2Fw%5C%3F@localhost:5432/my%2Fdb"
        );
    }

    #[test]
    fn postgres_url_正确处理_ipv6方括号() {
        let mut config = test_database_config();
        for host in ["2001:db8::1", "[2001:db8::1]", "::1", "[::1]"] {
            config.host = host.to_string();
            let expected = if host.contains("2001") {
                "postgres://user:pass@[2001:db8::1]:5432/postgres"
            } else {
                "postgres://user:pass@[::1]:5432/postgres"
            };
            assert_eq!(build_postgres_url(&config, "postgres"), expected);
        }
    }

    #[test]
    fn postgres_cli主机_统一为裸地址() {
        assert_eq!(normalize_postgres_host("localhost"), "localhost");
        assert_eq!(normalize_postgres_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(normalize_postgres_host("2001:db8::1"), "2001:db8::1");
        assert_eq!(normalize_postgres_host("[2001:db8::1]"), "2001:db8::1");
        assert_eq!(normalize_postgres_host("[::1]"), "::1");
        // 不完整或空括号不是合法 IPv6 字面量，交给连接层报错，避免改写用户输入。
        assert_eq!(normalize_postgres_host("["), "[");
        assert_eq!(normalize_postgres_host("[]"), "[]");
    }

    #[test]
    fn 定时任务days_仅缺失时默认30() {
        assert_eq!(
            parse_task_days_config(&serde_json::json!({})).map_err(|e| e.key().to_string()),
            Ok(30)
        );
        assert_eq!(
            parse_task_days_config(&serde_json::json!({"other": 1}))
                .map_err(|e| e.key().to_string()),
            Ok(30)
        );
        for days in [1, 30, 3650] {
            assert_eq!(
                parse_task_days_config(&serde_json::json!({"days": days}))
                    .map_err(|e| e.key().to_string()),
                Ok(days)
            );
        }
    }

    #[test]
    fn 定时任务days_配置根必须是对象() {
        assert!(parse_task_days_config(&serde_json::Value::Null).is_err());
        assert!(parse_task_days_config(&serde_json::json!(30)).is_err());
        assert!(parse_task_days_config(&serde_json::json!([])).is_err());
    }

    #[test]
    fn 定时任务days_显式非法值全部拒绝() {
        let invalid = [
            serde_json::Value::Null,
            serde_json::json!("30"),
            serde_json::json!(true),
            serde_json::json!(false),
            serde_json::json!(1.5),
            serde_json::json!(30.0),
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(3651),
            serde_json::json!(i64::MAX),
            serde_json::json!([]),
            serde_json::json!({}),
        ];
        for value in invalid {
            assert!(
                parse_task_days_config(&serde_json::json!({"days": value})).is_err(),
                "非法 days 必须拒绝：{value}"
            );
        }
    }
}
