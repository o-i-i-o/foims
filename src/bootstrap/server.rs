//! HTTP 服务装配、UDS 单实例保护与优雅关闭。

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use foims_common::config::{Config, get_config_file_path};
use foims_common::rate_limit::{RateLimitState, rate_limit_middleware};
use foims_init::{InitContext, InitMode};

use foims::app_state::AppState;
use foims::routes::{get_init_status, init_routes};
use foims::shutdown::{ShutdownSignal, wait_for_shutdown_signal};

use super::middleware::{
    build_cors_layer, db_pool_metrics_middleware, security_headers_middleware,
};
use super::uds::{UdsBindError, create_uds_listener};

/// 组装 Router：初始化模式只挂 `/api/init*`（限本机），正常模式挂全量 API；
/// 两种模式共用限流、CORS、指标与安全头等中间件链。
pub(crate) fn configure_app_services(
    app_state: Arc<AppState>,
    init_mode: InitMode,
    rate_limit_state: RateLimitState,
) -> Router {
    let config = app_state.config_snapshot();
    let cors_layer = build_cors_layer(&config);

    let router = if init_mode == InitMode::Enabled {
        let init_context = Arc::new(InitContext::new(
            config.database.clone(),
            get_config_file_path(),
            init_mode,
            Arc::new(|| {
                Box::pin(async move {
                    // 未注册 systemd 单元：程序并非以服务方式运行，属于
                    // 生产部署异常，不下发重启，交由前端按错误态提示。
                    if foims_services::ManagedService::Foims
                        .unit_file()
                        .await
                        .is_none()
                    {
                        return Ok(foims_init::context::RestartMode::Manual);
                    }
                    // 自退出重启：延迟退出后由单元的 Restart=always 拉起新进程。
                    // 不走 systemctl restart——它受 polkit auth_admin 管控，
                    // headless 服务器（服务进程无会话）下必然被拒，桌面环境
                    // 则会在初始化完成时弹出系统认证窗口。
                    tokio::spawn(async {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        foims_common::log_info!("log.init.restart_self_exit");
                        std::process::exit(0);
                    });
                    Ok(foims_init::context::RestartMode::Systemd)
                })
            }),
        ));

        let init_router = Router::new()
            .route("/api/init", post(foims_init::init_system))
            .route("/api/init/db", post(foims_init::init_db))
            .route("/api/init/db/clear", post(foims_init::clear_database))
            .route("/api/init/db/create", post(foims_init::create_database_api))
            // 数据库配置页（第 2 步）：连接测试充当下一步（通过后写盘
            // 并切换内存连接）；建库/建账号由部署脚本 init-pgsql.sh
            // 手动完成，向导不提供建库入口。
            .route(
                "/api/init/db/test-connection",
                post(foims_init::test_db_connection),
            )
            // import（无文件）与 create 共用同一 handler：原 import_database_api
            // 是 create 的逐行重复且无任何导入动作。
            .route("/api/init/db/import", post(foims_init::create_database_api))
            .route(
                "/api/init/db/import-file",
                post(foims_init::import_database_from_file)
                    .layer(DefaultBodyLimit::max(50 * 1024 * 1024)),
            )
            .route("/api/init/restart", post(foims_init::restart_program))
            .route("/api/init/status", get(foims_init::check_init_status))
            .route("/api/init/db-status", get(foims_init::check_db_status))
            .route(
                "/api/init/verification-code",
                get(foims_init::get_verification_code),
            )
            .route("/api/init/check-pgsql", get(foims_init::check_pgsql))
            .route_layer(axum::middleware::from_fn(
                foims_auth::login::localhost_only_middleware::<AppState>,
            ))
            .with_state(init_context);

        Router::new().merge(init_router)
    } else {
        // API 路由：静态资源由 nginx 托管，axum 仅服务 API。
        let api_router = init_routes(Arc::clone(&app_state)).with_state(Arc::clone(&app_state));
        Router::new().merge(api_router)
    };

    // 登录页需据此判断是否跳转初始化向导，故初始化模式也必须可用。
    let always_on_routes = Router::new()
        .route("/api/auth/init-status", get(get_init_status))
        .with_state(Arc::clone(&app_state));

    router
        .merge(always_on_routes)
        .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .layer(cors_layer)
        .layer(axum::middleware::from_fn_with_state(
            rate_limit_state,
            rate_limit_middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&app_state),
            db_pool_metrics_middleware,
        ))
        .layer(axum::middleware::from_fn(security_headers_middleware))
}

/// bind-first 单实例保护：活跃 socket 拒绝启动；无人监听的陈旧 socket
/// 经 Tokio 删除后只重试绑定一次。
pub(crate) async fn bind_uds_with_single_instance_guard(
    path: &str,
    group: &str,
) -> std::io::Result<tokio::net::UnixListener> {
    match tokio::task::block_in_place(|| create_uds_listener(path, group)) {
        Ok(listener) => Ok(listener),
        Err(UdsBindError::AddressInUse) => match tokio::net::UnixStream::connect(path).await {
            Ok(_) => {
                foims_common::log_error!("system.uds_in_use", path = path);
                std::process::exit(1);
            }
            Err(_) => {
                foims_common::log_info!("system.uds_stale_cleaned", path = path);
                tokio::fs::remove_file(path).await?;
                match tokio::task::block_in_place(|| create_uds_listener(path, group)) {
                    Ok(listener) => Ok(listener),
                    Err(UdsBindError::AddressInUse) => {
                        foims_common::log_error!("system.uds_in_use", path = path);
                        Err(std::io::Error::new(
                            std::io::ErrorKind::AddrInUse,
                            format!("UDS {path} 重试绑定仍被占用"),
                        ))
                    }
                    Err(UdsBindError::Io(error)) => Err(error),
                }
            }
        },
        Err(UdsBindError::Io(error)) => Err(error),
    }
}

/// 运行 HTTP 服务直到主关闭流程结束；服务异常时广播关闭信号，避免后台
/// 任务因主 future 提前返回而继续空转。
pub(crate) async fn serve_until_shutdown(
    listener: tokio::net::UnixListener,
    app: Router,
    shutdown: &ShutdownSignal,
) -> tokio::task::JoinHandle<()> {
    let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_for_signal = shutdown.clone();
    let graceful_shutdown = async move {
        wait_for_shutdown_signal(&shutdown_for_signal).await;
        let Ok(()) = signal_tx.send(()) else {
            // 接收端关闭表示主流程已离开等待，可能正在收尾或服务器已提前结束；
            // 该信号只用于触发 axum 停止，因此不重试、不告警。
            return;
        };
    };

    // axum 0.8 启用 http2 feature 后，serve() 自动检测 HTTP/1 和 h2c。
    let serve = axum::serve(listener, app);
    let shutdown_for_server = shutdown.clone();
    let server_task = tokio::spawn(async move {
        if let Err(error) = serve.with_graceful_shutdown(graceful_shutdown).await {
            foims_common::log_error!("system.server_run_error", error = error);
            shutdown_for_server.request_shutdown();
        }
    });

    // 服务器提前结束会使发送端随 graceful_shutdown 丢弃；RecvError 只表示
    // 正常关闭竞态，显式继续统一清理流程。
    signal_rx.await.unwrap_or_default();

    // 第二次 Ctrl-C 直接终止进程，不再等待优雅关闭。
    let force_shutdown_handle = tokio::spawn(async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            foims_common::log_warn!("system.force_exit_register_failed", error = error);
        }
        foims_common::log_warn!("system.force_exit");
        std::process::exit(1);
    });

    foims_common::log_info!("system.shutdown_step_connections");
    if let Err(error) = tokio::time::timeout(Duration::from_secs(10), server_task).await {
        foims_common::log_warn!("system.graceful_shutdown_timeout", error = error);
    }
    foims_common::log_info!("system.shutdown_connections_closed");
    force_shutdown_handle
}

/// 按既有顺序停止后台任务、调度器和数据库池。AppState 必须在调度器停止
/// 后由调用方释放，确保不再接受新的管理请求。
pub(crate) async fn shutdown_background_services(
    shutdown: &ShutdownSignal,
    scheduler: Option<Arc<foims_scheduler::RunningScheduler>>,
    metrics_flush_handle: Option<tokio::task::JoinHandle<()>>,
    app_state: Arc<AppState>,
    force_shutdown_handle: tokio::task::JoinHandle<()>,
) {
    // 连接池在 AppState 释放后仍需保留到 close 完成；此处只克隆句柄，
    // 不复制连接或配置。
    let pool = app_state.pool.clone();
    foims_common::log_info!("system.shutdown_step_server");
    foims_common::log_info!("system.shutdown_server_done");

    foims_common::log_info!("system.shutdown_step_background");
    shutdown.request_shutdown();
    tokio::time::sleep(Duration::from_secs(1)).await;
    foims_common::log_info!("system.shutdown_background_signaled");

    foims_common::log_info!("system.shutdown_step_scheduler");
    if let Some(scheduler) = scheduler
        && let Err(error) = tokio::time::timeout(Duration::from_secs(5), scheduler.shutdown()).await
    {
        foims_common::log_warn!("system.scheduler_shutdown_timeout", error = error);
    }
    if let Some(handle) = metrics_flush_handle {
        match tokio::time::timeout(Duration::from_secs(15), handle).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                foims_common::log_warn!("system.metrics_flush_task_failed", error = error);
            }
            Err(_) => foims_common::log_warn!("system.metrics_flush_shutdown_timeout"),
        }
    }
    drop(app_state);

    foims_common::log_info!("system.shutdown_step_db");
    if let Some(db_pool) = pool
        && let Err(error) = tokio::time::timeout(Duration::from_secs(5), db_pool.close()).await
    {
        foims_common::log_warn!("system.db_pool_close_timeout", error = error);
    }

    force_shutdown_handle.abort();
    foims_common::log_info!("system.shutdown_complete");
}

/// 从配置布尔边界转换为初始化业务模式；线上 TOML 表示不变。
pub(crate) const fn init_mode(config: &Config) -> InitMode {
    if config.init.enabled {
        InitMode::Enabled
    } else {
        InitMode::Disabled
    }
}
