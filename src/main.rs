//! 程序入口：配置加载、服务装配与优雅退出。

mod bootstrap;

use std::sync::Arc;

use foims::app_state::AppState;
use foims::shutdown::ShutdownSignal;
use foims::system::config::record_start_time;
use foims_common::config::{ArcSwap, Config, ConfigNotifier, SharedConfig};
use foims_common::db::DbPool;
use foims_common::rate_limit::{RateLimitMode, RateLimitState, RateLimiter, start_cleanup_task};

use crate::bootstrap::collect::start_collect_runtime;
use crate::bootstrap::middleware::setup_panic_handler;
use crate::bootstrap::server::{
    bind_uds_with_single_instance_guard, configure_app_services, init_mode, serve_until_shutdown,
    shutdown_background_services,
};
use crate::bootstrap::tasks::{build_task_registry, start_database_tasks};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    setup_panic_handler();

    // 先加载配置：日志语言依赖配置。加载失败时尚无订阅器，先以默认英文
    // 初始化日志系统，记录错误后退出。
    let mut config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            let _ = tokio::task::block_in_place(|| foims::log::setup_logging(None));
            foims_common::log_error!("system.config_load_failed", error = error);
            std::process::exit(1);
        }
    };

    // SNMP 超时/重试在启动早期注入进程级参数：周期轮询任务在 AppState
    // 构造前即可能启动；配置热更新经 AppState::store_config 同步刷新。
    foims_snmp::core::set_snmp_tuning(foims_snmp::core::SnmpTuning::from_config(&config.snmp));

    // 日志初始化含目录创建和文件打开，与其他启动期文件操作一样移到
    // 阻塞线程上下文，避免占用 async worker。
    let log_files = tokio::task::block_in_place(|| foims::log::setup_logging(config.i18n.as_ref()));

    foims_common::log_info!("log.output_to", path = log_files.join(", "));
    foims_common::log_info!("system.start");

    // rustls CryptoProvider 必须在任何 TLS 配置构建前确定，避免依赖图同时
    // 启用 ring 与 aws-lc-rs 时自动判定 panic；已安装时沿用既有提供者。
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        tracing::warn!("rustls CryptoProvider 已被抢先安装，沿用既有提供者");
    }

    foims_common::log_info!("system.config_loaded");

    // profile 含现场 TOML 与继承关系；在任何采集任务启动前完成解析，
    // 避免配置错误延迟到首台设备识别时才暴露。
    if let Err(error) = tokio::task::block_in_place(foims_snmp::vendor::preflight) {
        tracing::error!("SNMP profile 启动预检失败: {error}");
        return Err(std::io::Error::other(error));
    }

    if let Err(error) = foims_common::crypto::check_key_integrity() {
        foims_common::log_error!("system.key_integrity_check_failed", error = error);
        // 密钥不可用时存量密文无法解密，带病运行只会产生不可恢复的数据错误。
        return Err(std::io::Error::other(error));
    }

    let shutdown = ShutdownSignal::new();
    let pool_mode = init_mode(&config);

    // 初始化模式不建池；此后所有 pool.as_ref() 分支统一跳过。
    let pool = if pool_mode == foims_init::InitMode::Enabled {
        foims_common::log_info!("system.init_mode_enabled");
        None
    } else {
        match DbPool::new(&config.database).await {
            Ok(pool) => Some(pool),
            Err(error) => {
                foims_common::log_error!("system.db_pool_create_failed", error = error);
                std::process::exit(1);
            }
        }
    };

    // Trap/Agent 配置以数据库为唯一事实源：启动时把 DB 值合并进配置
    // （首次启动从 config.toml 一次性导入旧段）。失败即退出，避免监听器
    // 按错误凭据静默失效。
    if let Some(db_pool) = pool.as_ref()
        && let Err(error) =
            foims_collect_service::config_store::load_into(&mut config, &db_pool.get_conn()).await
    {
        foims_common::log_error!("system.config_db_load_failed", error = error);
        std::process::exit(1);
    }

    // 路由模式使用数据库配置合并后的最终快照，与原启动流程一致。
    let route_mode = init_mode(&config);
    let shared_config: SharedConfig = Arc::new(ArcSwap::from_pointee(config.clone()));
    let config_notifier = Arc::new(ConfigNotifier::new());
    let reload_status = Arc::new(foims_collect_service::ServiceReloadStatus::new());

    record_start_time();
    foims_common::log_info!("system.start_time_initialized");

    // 操作日志 syslog 外发钩子；foims-auth 经此调用主 crate 的日志实现。
    foims_auth::meta::set_forward_hook(|pool, message| {
        foims::log::forwarding::spawn_forward(pool, message);
    });

    if let Some(db_pool) = pool.as_ref() {
        foims_auth::app_fail2ban::start_fail2ban_cleanup_task(db_pool.get_conn());
    }
    foims_common::log_info!("system.fail2ban_cleanup_started");

    // Trap/Inform 监督任务常驻（未启用也运行），保存配置后经变更信号
    // 即时开启、关闭或重建监听。
    if let Some(db_pool) = pool.as_ref() {
        foims_collect_service::start_trap_receiver(
            db_pool.get_conn(),
            Arc::clone(&shared_config),
            config_notifier.subscribe(),
            Arc::clone(&reload_status),
            shutdown.subscribe(),
        );
    }

    let collect = start_collect_runtime(&config, pool.as_ref(), &shutdown).await;

    let task_registry = build_task_registry(&shared_config, &collect.metrics);
    let mut metrics_flush_handle = None;
    let mut running_scheduler = None;
    if let Some(db_pool) = pool.as_ref() {
        running_scheduler =
            start_database_tasks(db_pool, Arc::clone(&task_registry), &shutdown).await?;
    }

    let rate_limiter = RateLimiter::new(
        config.rate_limit.ip_limit,
        config.rate_limit.user_limit,
        config.rate_limit.login_limit,
        config.rate_limit.window_secs,
    )
    .with_email_limit(
        config.rate_limit.email_limit,
        config.rate_limit.email_window_secs,
    );
    let rate_limit_enabled = config.rate_limit.enabled;

    if rate_limit_enabled {
        start_cleanup_task(rate_limiter.clone(), shutdown.subscribe());
        foims_common::log_info!("system.rate_limit_enabled");
        foims_common::log_info!(
            "system.rate_limit_ip",
            limit = config.rate_limit.ip_limit,
            window = config.rate_limit.window_secs
        );
        foims_common::log_info!(
            "system.rate_limit_user",
            limit = config.rate_limit.user_limit,
            window = config.rate_limit.window_secs
        );
        foims_common::log_info!(
            "system.rate_limit_login",
            limit = config.rate_limit.login_limit,
            window = config.rate_limit.window_secs
        );
        foims_common::log_info!(
            "system.rate_limit_email",
            limit = config.rate_limit.email_limit,
            window = config.rate_limit.email_window_secs
        );
    }

    let uds_listen = config.server.listen.clone();
    if route_mode == foims_init::InitMode::Enabled {
        foims_common::log_info!("system.init_mode_enabled");
    } else {
        foims_common::log_info!("system.init_mode_disabled");
    }
    foims_common::log_info!("system.listening_uds", path = uds_listen.uds_path);

    let app_state = Arc::new(
        AppState::new(
            config,
            Arc::clone(&shared_config),
            Arc::clone(&config_notifier),
            Arc::clone(&reload_status),
            pool,
            Arc::clone(&task_registry),
            running_scheduler.clone(),
            collect.live_registry,
            collect.ipmi_live_registry,
            Arc::clone(&collect.agent_live_registry),
            Arc::clone(&collect.metrics),
            collect.alerts,
            collect.live_interest,
            shutdown.clone(),
            rate_limiter.clone(),
        )
        .map_err(std::io::Error::other)?,
    );

    app_state
        .jwt_utils
        .start_cache_cleanup_task(shutdown.subscribe());

    // Agent QUIC mTLS 上报服务：证书或端口失败只在任务内记录，不阻塞主服务。
    // 上报间隔与注册令牌从共享配置读取，配置页修改后即时生效。
    if let (Some(db_pool), Some(runtime)) = (app_state.pool.as_ref(), app_state.alerts.as_ref()) {
        foims_collect_service::report_server::spawn_report_server_task(
            db_pool.get_conn(),
            Arc::clone(&app_state.config),
            config_notifier.subscribe(),
            reload_status,
            Arc::clone(runtime),
            collect.agent_live_registry,
            Arc::clone(&collect.metrics),
            shutdown.subscribe(),
        );

        // 5 分钟桶落库：30 秒节拍冲刷到期桶，关闭时先冲刷一次再退出。
        metrics_flush_handle = Some(tokio::spawn(foims_collect_service::run_metrics_flush_loop(
            Arc::clone(&collect.metrics),
            db_pool.get_conn(),
            shutdown.subscribe(),
        )));
    }

    let rate_limit_mode = if rate_limit_enabled {
        RateLimitMode::Enforce
    } else {
        RateLimitMode::Bypass
    };
    let rate_limit_state = RateLimitState::new(rate_limiter, rate_limit_mode);
    let uds_listener =
        bind_uds_with_single_instance_guard(&uds_listen.uds_path, &uds_listen.uds_group).await?;
    let app = configure_app_services(Arc::clone(&app_state), route_mode, rate_limit_state);

    foims_common::log_info!("system.uds_server_started", path = uds_listen.uds_path);
    foims_common::log_info!("system.ready");

    let force_shutdown_handle = serve_until_shutdown(uds_listener, app, &shutdown).await;
    shutdown_background_services(
        &shutdown,
        running_scheduler,
        metrics_flush_handle,
        app_state,
        force_shutdown_handle,
    )
    .await;

    Ok(())
}
