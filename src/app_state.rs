//! 应用共享状态（数据库连接池、配置、JWT 工具等）。

use std::sync::Arc;

use async_trait::async_trait;

use foims_auth::jwt::JwtUtils;
use foims_auth::provider::AuthProvider;
use foims_common::SharedConfig;
use foims_common::config::DatabaseConfig;
use foims_common::config::{Config, ConfigNotifier};
use foims_common::crypto::encrypt_password_async;
use foims_common::db::DbPool;
use foims_common::rate_limit::RateLimiter;
use foims_common::{AppError, DbProvider, msg};
use foims_data_management::{DataError, DataProvider, DataResult};
use foims_scheduler::{RunningScheduler, TaskRegistry};
use sqlx::PgPool;

use crate::shutdown::ShutdownSignal;

#[derive(Clone)]
pub struct AppState {
    /// 共享配置槽：写库端点成功落盘后刷新（store），GET 类端点与
    /// src 侧读取一律经 `config_snapshot()` 取最新值，消除启动快照陈旧问题。
    pub config: SharedConfig,
    /// 配置变更通知器：Trap/Agent 监督任务据此重建一次性构建的监听器。
    pub config_notifier: Arc<ConfigNotifier>,
    /// Trap/Agent 配置热重载状态（GET /api/system/config 只读展示）。
    pub reload_status: Arc<foims_collect_service::ServiceReloadStatus>,
    /// 进程启动时的配置快照。供 `AuthProvider::config()` trait 实现及
    /// 需与启动期保持一致的限流开关读取；可热更新配置应走共享槽。
    startup_config: Config,
    pub pool: Option<DbPool>,
    pub jwt_utils: JwtUtils,
    pub task_registry: Arc<TaskRegistry>,
    /// 已启动的调度器句柄；初始化模式或调度器启动失败时为 None。
    /// 句柄只负责唤醒，不持有后台任务的所有权。
    pub scheduler: Option<Arc<RunningScheduler>>,
    /// SNMP 实时快照注册表（只驻内存；实时列表与 SSE 端点读取，
    /// 写入方为 collect-service 的实时采集 worker）。
    pub live_registry: Arc<foims_collect_service::LiveRegistry>,
    /// 实时观察订阅表：SSE 连接登记观察范围，采集 worker 据此切换档位。
    pub live_interest: Arc<foims_collect_service::LiveInterest>,
    /// IPMI 实时快照注册表（结构对齐 `live_registry`，按 device_id 键）。
    pub ipmi_live_registry: Arc<foims_collect_service::IpmiLiveRegistry>,
    /// Agent 上报实时快照注册表（按 machine_id 键，ingest 入库成功后写入）。
    pub agent_live_registry: Arc<foims_collect_service::AgentLiveRegistry>,
    /// 与上报/采集路径共享的趋势聚合器；删除主机时清理其内存桶。
    pub metrics: Arc<foims_collect_service::MetricsAggregator>,
    /// 告警 episode 运行时（阈值缓存 + 状态机 + 落库通知）：初始化模式无
    /// 连接池时为 None，告警评估与配置补扫随之缺席。
    pub alerts: Option<Arc<foims_collect_service::AlertRuntime>>,
    /// 优雅关闭信号：serve 失败等进程内业务路径可请求本进程优雅退出，
    /// 与 OS 信号共用同一关闭流程。
    pub shutdown: ShutdownSignal,
    /// 请求限流器：预鉴权中间件按 IP 计数；已认证请求由鉴权中间件之后
    /// 的钩子经 `charge_user` 补记用户维度桶（见 routes/mod.rs）。
    pub rate_limiter: RateLimiter,
    /// 配置文件写锁：config.toml 的「读-改-写盘」端点（系统配置/关闭
    /// 初始化模式/语言/会话与页面超时/恢复配置）必须互斥执行，防止
    /// 并发写盘互相覆盖。
    /// 经 Arc 共享，Clone 后各实例指向同一把锁。
    pub config_write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    #[expect(
        clippy::too_many_arguments,
        reason = "应用状态装配入参天然较多，聚合结构体反增样板"
    )]
    pub fn new(
        config: Config,
        shared_config: SharedConfig,
        config_notifier: Arc<ConfigNotifier>,
        reload_status: Arc<foims_collect_service::ServiceReloadStatus>,
        pool: Option<DbPool>,
        task_registry: Arc<TaskRegistry>,
        scheduler: Option<Arc<RunningScheduler>>,
        live_registry: Arc<foims_collect_service::LiveRegistry>,
        ipmi_live_registry: Arc<foims_collect_service::IpmiLiveRegistry>,
        agent_live_registry: Arc<foims_collect_service::AgentLiveRegistry>,
        metrics: Arc<foims_collect_service::MetricsAggregator>,
        alerts: Option<Arc<foims_collect_service::AlertRuntime>>,
        live_interest: Arc<foims_collect_service::LiveInterest>,
        shutdown: ShutdownSignal,
        rate_limiter: RateLimiter,
    ) -> Result<Self, String> {
        let jwt_utils = JwtUtils::new(&config)?;
        Ok(Self {
            config: shared_config,
            config_notifier,
            reload_status,
            startup_config: config,
            pool,
            jwt_utils,
            task_registry,
            scheduler,
            live_registry,
            ipmi_live_registry,
            agent_live_registry,
            metrics,
            alerts,
            live_interest,
            shutdown,
            rate_limiter,
            config_write_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    #[must_use]
    pub fn config_snapshot(&self) -> Arc<Config> {
        self.config.load_full()
    }

    /// 限流配置标注为重启生效，用户桶补记必须与预鉴权中间件使用同一启动值。
    #[must_use]
    pub fn rate_limit_enabled(&self) -> bool {
        self.startup_config.rate_limit.enabled
    }

    /// 刷新共享配置槽，并同步进程级 SNMP 超时/重试参数。
    ///
    /// 所有写盘端点在落盘成功后必须经本方法更新内存配置，否则
    /// `[snmp].timeout_secs/retries` 的修改要到重启后才生效。
    pub fn store_config(&self, config: Arc<Config>) {
        foims_snmp::core::set_snmp_tuning(foims_snmp::core::SnmpTuning::from_config(&config.snmp));
        self.config.store(config);
        // 唤醒 Trap/Agent 监督任务：二者按配置指纹决定是否重建监听器
        self.config_notifier.bump();
    }

    /// 借用连接池；仅初始化模式不建池（见 main.rs），此时转为统一错误。
    pub fn pool(&self) -> Result<&DbPool, AppError> {
        self.pool
            .as_ref()
            .ok_or_else(|| AppError::Internal(msg("server.db.not_initialized")))
    }
}

impl DbProvider for AppState {
    fn pool(&self) -> Result<&DbPool, AppError> {
        AppState::pool(self)
    }
}

impl foims_common::ConfigProvider for AppState {
    fn config(&self) -> Arc<Config> {
        self.config_snapshot()
    }
}

impl foims_collect_service::MetricsProvider for AppState {
    fn metrics_aggregator(&self) -> Arc<foims_collect_service::MetricsAggregator> {
        Arc::clone(&self.metrics)
    }
}

impl foims_collect_service::AlertProvider for AppState {
    fn alert_runtime(&self) -> Option<Arc<foims_collect_service::AlertRuntime>> {
        self.alerts.clone()
    }
}

impl foims_collect_service::LiveProvider for AppState {
    fn live_registry(&self) -> Arc<foims_collect_service::LiveRegistry> {
        self.live_registry.clone()
    }

    fn ipmi_live_registry(&self) -> Arc<foims_collect_service::IpmiLiveRegistry> {
        self.ipmi_live_registry.clone()
    }

    fn agent_live_registry(&self) -> Arc<foims_collect_service::AgentLiveRegistry> {
        self.agent_live_registry.clone()
    }

    fn live_interest(&self) -> Arc<foims_collect_service::LiveInterest> {
        self.live_interest.clone()
    }

    fn live_shutdown(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.shutdown.subscribe()
    }
}

impl AuthProvider for AppState {
    fn jwt_utils(&self) -> &JwtUtils {
        &self.jwt_utils
    }

    fn config(&self) -> &Config {
        &self.startup_config
    }
}

#[async_trait]
impl DataProvider for AppState {
    fn pool(&self) -> DataResult<PgPool> {
        self.pool
            .as_ref()
            .map(|p| p.get_conn())
            .ok_or_else(|| DataError::Internal(msg("server.db.not_initialized")))
    }

    fn database_config(&self) -> DatabaseConfig {
        self.config_snapshot().database.clone()
    }

    async fn encrypt_password(&self, plain: &str) -> DataResult<String> {
        encrypt_password_async(plain.to_string())
            .await
            .map_err(|e| DataError::Internal(msg("server.common.encrypt_failed").with("error", e)))
    }
}
