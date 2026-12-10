//! 程序入口：配置加载、服务启动与优雅退出。

use std::panic;
use std::path::Path;
use std::sync::Arc;
use tracing::error;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, Method, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

use foims::app_state::AppState;
use foims::routes::get_init_status;
use foims::routes::init_routes;
use foims::shutdown::{ShutdownSignal, wait_for_shutdown_signal};
use foims::system::config::record_start_time;
use foims::system::task_executors::{
    BackupTaskExecutor, IpStatusSyncTaskExecutor, LogCleanupTaskExecutor, MacSyncTaskExecutor,
    PasswordExpirySyncTaskExecutor, SnmpInventorySyncTaskExecutor, TokenCleanupTaskExecutor,
};
use foims_collect_service::tasks::{
    AGENT_OFFLINE_BASE_INTERVAL_SECS, AgentHistoryCleanupTaskExecutor, AgentIpmiPollTaskExecutor,
    AgentMetricsRollupTaskExecutor, AgentOfflineTaskExecutor, AgentSnmpPollTaskExecutor,
};
use foims_common::config::{ArcSwap, Config, ConfigNotifier, SharedConfig};
use foims_common::db::DbPool;
use foims_common::rate_limit::{
    RateLimitState, RateLimiter, rate_limit_middleware, start_cleanup_task,
};
use foims_init::InitContext;
use foims_scheduler::{RunningScheduler, SchedulerState, TaskRegistry};

/// 安装全局 panic 钩子：位置 + 消息 + 堆栈一次性写入 error 日志，
/// 避免 tokio 任务 panic 后只剩一条无上下文的 abort 记录
fn setup_panic_handler() {
    panic::set_hook(Box::new(|panic_info| {
        let backtrace = std::backtrace::Backtrace::capture();
        let msg = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic".to_string()
        };

        let location = panic_info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());

        error!(
            "程序发生严重panic!\n\
             位置: {}\n\
             消息: {}\n\
             堆栈追踪:\n{}",
            location, msg, backtrace
        );
    }));
}

/// 全局安全响应头：点击劫持（CSP + X-Frame-Options）、MIME 嗅探、引用来源
async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;

    // frame-ancestors 只能通过 HTTP 头设置，不能通过 <meta> 元素传递
    res.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
    );
    res.headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );

    res
}

/// 数据库连接池请求指标接线：/api 请求经此写入 `DbPool::metrics`
/// （总请求数/等待数/失败数/平均耗时），使系统信息展示的池指标与
/// 「等待请求 > 0」告警不再是恒 0 的假数据
async fn db_pool_metrics_middleware(
    State(app_state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    // 初始化模式无连接池（或非 API 路径）：不计数直接放行
    let Some(db_pool) = app_state.pool.as_ref() else {
        return next.run(req).await;
    };
    if !req.uri().path().starts_with("/api") {
        return next.run(req).await;
    }

    // begin_request 返回守卫：handler panic 展开时经 Drop 兜底回退等待计数
    let guard = db_pool.metrics.begin_request();
    let res = next.run(req).await;
    guard.finish(!res.status().is_server_error());
    res
}

/// CORS 白名单：配置项 cors_allowed_origins + 由 public_url 推导的同源地址
fn build_cors_layer(config: &Config) -> CorsLayer {
    let mut allowed_origins = config.server.cors_allowed_origins.clone();

    let public_url = config
        .server
        .public_url
        .trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    allowed_origins.push(format!("http://{}", public_url));
    allowed_origins.push(format!("https://{}", public_url));

    let allowed_origins = Arc::new(allowed_origins);

    let allow_origin = AllowOrigin::predicate(
        move |origin: &HeaderValue, _parts: &axum::http::request::Parts| {
            let Some(origin_str) = origin.to_str().ok() else {
                return false;
            };
            // 仅精确匹配（含可选的显式 :80/:443 端口写法）。
            // 此前用 starts_with 前缀匹配，http://localhost.evil.com:80 这类
            // 后缀域名可绕过且 allow_credentials(true)（见 security-review A-10）
            allowed_origins.iter().any(|allowed| {
                let base = allowed.trim_end_matches('/');
                if origin_str == allowed || origin_str == base {
                    return true;
                }
                // 允许显式补写默认端口（http→:80 / https→:443）
                let with_port = if base.starts_with("https://") {
                    format!("{base}:443")
                } else {
                    format!("{base}:80")
                };
                origin_str == with_port
            })
        },
    );

    CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::ACCEPT,
            header::ACCEPT_LANGUAGE,
            header::ORIGIN,
        ])
        .allow_credentials(true)
        .max_age(std::time::Duration::from_secs(3600))
        .allow_origin(allow_origin)
}

/// UDS 监听器创建失败原因
enum UdsBindError {
    /// socket 文件已被占用（含陈旧残留文件导致 bind 失败），
    /// 由调用方连接探测后决定退出或清理重试
    AddressInUse,
    /// 其他 IO 错误
    Io(std::io::Error),
}

/// 创建 UDS 监听器
///
/// - 自动创建父目录
/// - 先直接 bind（内核保证独占），不再预删 socket 文件：原「检测存在→删除→
///   bind」顺序在检测与删除之间存在 TOCTOU 窗口，可能偷删正在服务的 socket；
///   bind 报 AddrInUse 时由调用方探测区分活跃实例与陈旧残留
/// - 设置 socket 文件权限 0660 并将属组设为反代进程组（默认 www-data）：
///   仅允许属主（服务账户）与反代访问。此前为 0666，本机任意进程均可
///   直连并伪造 X-Real-IP 头，绕过初始化接口的 localhost 限制与限流/
///   fail2ban（见 security-review I-1/A-1）。非 root 运行无法改属组时
///   保持 0660 仅属主可用（fail-closed），记录告警由运维调整属组。
fn create_uds_listener(path: &str, group: &str) -> Result<tokio::net::UnixListener, UdsBindError> {
    let socket_path = Path::new(path);

    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent).map_err(UdsBindError::Io)?;
    }

    let listener = match tokio::net::UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(UdsBindError::AddressInUse);
        }
        Err(e) => return Err(UdsBindError::Io(e)),
    };

    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    {
        match lookup_group_gid(group) {
            Ok(Some(gid)) => {
                if let Err(e) = std::os::unix::fs::chown(path, None, Some(gid)) {
                    tracing::warn!(
                        "设置 UDS socket 属组为 {group} 失败（非 root 运行？），保持仅属主可访问: {e}"
                    );
                }
            }
            Ok(None) => {
                tracing::warn!("用户组 {group} 不存在，UDS socket 保持仅属主可访问");
            }
            Err(e) => {
                tracing::warn!("解析用户组 {group} 失败，UDS socket 保持仅属主可访问: {e}");
            }
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))
        .map_err(UdsBindError::Io)?;

    Ok(listener)
}

/// 从 /etc/group 解析组名对应的 GID（避免引入额外 crate）。
/// /etc/group 字段序为「组名:口令:GID:成员」，GID 是第 3 列。
/// 返回 Ok(None) 表示组不存在。
fn lookup_group_gid(group: &str) -> std::io::Result<Option<u32>> {
    let content = std::fs::read_to_string("/etc/group")?;
    for line in content.lines() {
        let mut fields = line.split(':');
        if fields.next() == Some(group)
            && let Some(gid) = fields.nth(1) // 跳过口令列，取 GID 列
            && let Ok(gid) = gid.parse::<u32>()
        {
            return Ok(Some(gid));
        }
    }
    Ok(None)
}

/// 系统任务定义：名称、执行器类型、cron、任务配置（由主程序按代码与配置算出）。
type SystemTaskSeed<'a> = (&'a str, &'a str, &'a str, serde_json::Value);

/// 播种系统任务（is_system = true）并回读注册所需的调度三元组。
///
/// 播种写入是单向投影：已存在则覆盖 task_type/cron/config/enabled 并
/// 保留 last_run_at 等运行痕迹，使任务管理页展示的定义与实际调度同源；
/// 播种失败时调用方不注册任何系统任务（宁可暴露启动错误，也不让展示与
/// 调度各说各话）。
async fn seed_system_tasks(
    pool: &sqlx::PgPool,
    seeds: &[SystemTaskSeed<'_>],
) -> Result<Vec<(String, String, String, serde_json::Value)>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    for (name, task_type, cron, config) in seeds {
        sqlx::query(
            r"INSERT INTO scheduled_tasks (name, task_type, cron_expression, enabled, config, is_system)
               VALUES ($1, $2, $3, TRUE, $4, TRUE)
               ON CONFLICT (name) DO UPDATE SET
                 task_type = EXCLUDED.task_type,
                 cron_expression = EXCLUDED.cron_expression,
                 enabled = TRUE,
                 config = EXCLUDED.config,
                 is_system = TRUE,
                 updated_at = NOW()",
        )
        .bind(name)
        .bind(task_type)
        .bind(cron)
        .bind(config)
        .execute(&mut *tx)
        .await?;
    }
    // 回读而非直接用内存中的 seeds：注册口径以 DB 当前行为准，
    // 手工插入的其他 is_system 行也能被承载
    let rows = sqlx::query_as::<_, (String, String, String, serde_json::Value)>(
        "SELECT name, task_type, cron_expression, config FROM scheduled_tasks WHERE is_system ORDER BY name",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

/// 组装 Router：初始化模式只挂 `/api/init*`（限本机），正常模式挂全量 API；
/// 两种模式共用限流、CORS、指标与安全头等中间件链
fn configure_app_services(
    app_state: Arc<AppState>,
    init_enabled: bool,
    rate_limit_state: RateLimitState,
) -> Router {
    let config = app_state.config_snapshot();
    let cors_layer = build_cors_layer(&config);

    let router = if init_enabled {
        let init_context = Arc::new(InitContext::new(
            config.database.clone(),
            foims_common::config::get_config_file_path(),
            config.init.enabled,
            Arc::new(|| {
                Box::pin(async move {
                    // 未注册 systemd 单元：程序并非以服务方式运行，属于
                    // 生产部署异常，不下发重启，交由前端按错误态提示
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
                    // 则会在初始化完成时弹出系统认证窗口
                    tokio::spawn(async {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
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
            // 手动完成，向导不提供建库入口
            .route(
                "/api/init/db/test-connection",
                post(foims_init::test_db_connection),
            )
            // import（无文件）与 create 共用同一 handler：原 import_database_api
            //             是 create 的逐行重复且无任何导入动作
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
            .route_layer(middleware::from_fn(
                foims_auth::login::localhost_only_middleware::<AppState>,
            ))
            .with_state(init_context);

        Router::new().merge(init_router)
    } else {
        // API 路由：静态资源由 nginx 托管，axum 仅服务 API
        let api_router = init_routes(app_state.clone()).with_state(app_state.clone());

        Router::new().merge(api_router)
    };

    // 登录页需据此判断是否跳转初始化向导，故初始化模式也必须可用
    let always_on_routes = Router::new()
        .route("/api/auth/init-status", get(get_init_status))
        .with_state(app_state.clone());

    router
        .merge(always_on_routes)
        .layer(DefaultBodyLimit::max(10 * 1024 * 1024))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .layer(cors_layer)
        .layer(middleware::from_fn_with_state(
            rate_limit_state,
            rate_limit_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            app_state.clone(),
            db_pool_metrics_middleware,
        ))
        .layer(middleware::from_fn(security_headers_middleware))
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    setup_panic_handler();

    // 先加载配置：日志系统的语言（log_language / logfiles_i18n_out）依赖配置。
    // 配置加载失败时尚无订阅器，先以默认英文初始化日志系统，记录错误后退出
    let mut config = match Config::load() {
        Ok(cfg) => cfg,
        Err(e) => {
            let _ = tokio::task::block_in_place(|| foims::log::setup_logging(None));
            foims_common::log_error!("system.config_load_failed", error = e);
            std::process::exit(1);
        }
    };

    // SNMP 超时/重试在启动早期注入进程级参数：周期轮询任务在 AppState
    // 构造前即可能启动，必须在此之前完成初始化；配置热更新经
    // `AppState::store_config` 同步刷新
    foims_snmp::core::set_snmp_tuning(foims_snmp::core::SnmpTuning::from_config(&config.snmp));

    // 日志系统初始化含同步文件 IO（目录创建/文件打开），与其他同步
    // 文件操作同口径移出 async 上下文
    let log_files = tokio::task::block_in_place(|| foims::log::setup_logging(config.i18n.as_ref()));

    foims_common::log_info!("log.output_to", path = log_files.join(", "));
    foims_common::log_info!("system.start");

    // rustls 进程级 CryptoProvider 必须在任何 TLS 配置构建（ServerConfig::builder
    // / ClientConfig::builder）之前确定：若依赖图同时启用 ring 与 aws-lc-rs 两个
    // 特性，builder 的自动判定会直接 panic（Agent QUIC mTLS 报告服务曾因此启动
    // 即崩）。启动早期显式安装 ring 提供者，QUIC mTLS/sqlx/LDAP/reqwest 等全部
    // TLS 消费方统一走 ring；已被抢先安装时保留既有提供者，不阻断启动
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        tracing::warn!("rustls CryptoProvider 已被抢先安装，沿用既有提供者");
    }

    foims_common::log_info!("system.config_loaded");

    if let Err(e) = foims_common::crypto::check_key_integrity() {
        foims_common::log_error!("system.key_integrity_check_failed", error = e);
        // 密钥不可用（加载/校验失败）时以错误退出：存量密文将无法解密，
        // 带病运行只会产生不可恢复的数据错误
        return Err(std::io::Error::other(e));
    }

    let shutdown = ShutdownSignal::new();

    // 初始化模式不建池：此后所有 `pool.as_ref()` 分支（fail2ban、Trap、实时采集、
    // episode 运行时、调度器）在初始化模式下统一跳过，不再逐处说明
    let pool = if config.init.enabled {
        foims_common::log_info!("system.init_mode_enabled");
        None
    } else {
        match DbPool::new(&config.database).await {
            // 池创建成功的日志（含全部参数）由 DbPool::new_with_config 统一记录
            Ok(p) => Some(p),
            Err(e) => {
                foims_common::log_error!("system.db_pool_create_failed", error = e);
                std::process::exit(1);
            }
        }
    };

    // Trap/Agent 服务配置以数据库为唯一事实源：启动时把 DB 值合并进配置
    // （首次启动从 config.toml 一次性导入旧段）。失败即退出——带病运行
    // 会让监听器按错误凭据静默失效。
    if let Some(db_pool) = pool.as_ref() {
        let conn = db_pool.get_conn();
        if let Err(e) = foims_collect_service::config_store::load_into(&mut config, &conn).await {
            foims_common::log_error!("system.config_db_load_failed", error = e);
            std::process::exit(1);
        }
    }

    // 共享配置槽与变更通知器：Trap/Agent 监督任务按变更信号重建监听器，
    // 所有写盘端点经 `AppState::store_config` 刷新后唤醒。
    let shared_config: SharedConfig = Arc::new(ArcSwap::from_pointee(config.clone()));
    let config_notifier = Arc::new(ConfigNotifier::new());
    let reload_status = Arc::new(foims_collect_service::ServiceReloadStatus::new());

    record_start_time();
    foims_common::log_info!("system.start_time_initialized");

    // 审计外发钩子：操作日志的 syslog 外发由 log 模块实现（foims-auth 经钩子调用）
    foims_auth::meta::set_forward_hook(|pool, message| {
        foims::log::forwarding::spawn_forward(pool, message);
    });

    // 启动应用层 fail2ban 清理任务（先加载持久化配置）
    if let Some(db_pool) = pool.as_ref() {
        foims_auth::app_fail2ban::start_fail2ban_cleanup_task(db_pool.get_conn());
    }
    foims_common::log_info!("system.fail2ban_cleanup_started");

    // SNMP Trap/Inform 接收：监督任务常驻（当前未启用也运行），配置页保存
    // 后经变更信号即时开启/关闭/重建监听，无需重启
    if let Some(db_pool) = pool.as_ref() {
        foims_collect_service::start_trap_receiver(
            db_pool.get_conn(),
            shared_config.clone(),
            config_notifier.subscribe(),
            reload_status.clone(),
            shutdown.subscribe(),
        );
    }

    // SNMP 实时采集：秒级定向 GET 维持内存快照（不落库），供实时展示与
    // Top 榜；趋势仍由 5 分钟全量轮询落库。注册表由 AppState 共享给
    // 实时列表与 SSE 端点
    let live_registry = Arc::new(foims_collect_service::LiveRegistry::new());
    let live_config = config.snmp.live.clone().filter(|live| live.enabled);
    // 观察订阅表：前端 SSE 按 scope 登记「当前在看哪些设备」，采集 worker
    // 据此在基线/仪表盘/列表/详情档位之间切换。TTL 由配置控制，连接断开
    // 或心跳停止后自动回落基线。
    let live_interest = Arc::new(foims_collect_service::LiveInterest::new(
        std::time::Duration::from_secs(
            config
                .snmp
                .live
                .as_ref()
                .map(|live| live.interest_ttl_secs)
                .unwrap_or(15),
        ),
    ));

    // IPMI 实时采集：与 SNMP 双路径同构（内存快照，不落库）；秒级读数供实时
    // 展示与 Top 榜，趋势仍由 5 分钟带外轮询落库。注册表按 device_id 与
    // SNMP 同一 SSE/列表载荷中按 source 区分
    let ipmi_live_registry = Arc::new(foims_collect_service::IpmiLiveRegistry::new());
    let ipmi_live_config = config.ipmi.live.clone().filter(|live| live.enabled);

    // Agent 上报实时注册表：无 worker，ingest 入库成功后覆盖（不落库），
    // 与 SNMP/IPMI 快照并入同一 SSE/列表载荷按 source 区分
    let agent_live_registry = Arc::new(foims_collect_service::AgentLiveRegistry::new());

    // 指标降采样聚合器：三来源秒级读数内存分桶 → 5min 桶（granularity=5）
    // 落库（flush 循环见数据库可用分支），1h 桶由定时任务滚降生成
    let metrics_aggregator = Arc::new(foims_collect_service::MetricsAggregator::new());

    // 告警 episode 运行时：实时采集、agent 上报、常驻兜底扫描三条路径共用的
    // 单实例（阈值缓存 + 状态机 + 落库与通知）。某来源实时采集开启时该来源
    // 主机的秒级读数归实时路径，兜底扫描不再包含，避免 5 分钟前的
    // 快照把刚恢复的告警拖回待决。
    let alert_runtime = pool.as_ref().map(|db_pool| {
        Arc::new(foims_collect_service::AlertRuntime::new(
            db_pool.get_conn(),
            live_config.is_some(),
            ipmi_live_config.is_some(),
        ))
    });
    if let Some(runtime) = alert_runtime.as_ref() {
        // 重启恢复既有 episode：内存清空会把仍在进行的告警重开一次
        runtime.hydrate().await;
        // 常驻调度（计数刷盘 + 兜底扫描）：句柄丢弃，随关闭信号自行退出
        Arc::clone(runtime).start_sweeper(shutdown.subscribe());
    }

    // 轮询路径喂料口径：趋势存储统一经降采样聚合器，轮询任务始终持有
    // 喂料口（实时开启时秒级路径与本路径共用同一键集指纹，见 live_poll
    // 与 snmp_poll 注释）

    if let Some(live) = live_config
        && let Some(db_pool) = pool.as_ref()
        && let Some(runtime) = alert_runtime.clone()
    {
        foims_collect_service::start_live_poller(
            db_pool.get_conn(),
            live,
            live_registry.clone(),
            runtime,
            metrics_aggregator.clone(),
            live_interest.clone(),
            shutdown.subscribe(),
        );
    }

    if let Some(live) = ipmi_live_config
        && let Some(db_pool) = pool.as_ref()
        && let Some(runtime) = alert_runtime.clone()
    {
        foims_collect_service::start_ipmi_live_poller(
            db_pool.get_conn(),
            live,
            ipmi_live_registry.clone(),
            runtime,
            metrics_aggregator.clone(),
            shutdown.subscribe(),
        );
    }

    let mut running_scheduler: Option<RunningScheduler> = None;

    let task_registry = Arc::new({
        let mut registry = TaskRegistry::new();
        registry.register(Box::new(BackupTaskExecutor));
        registry.register(Box::new(TokenCleanupTaskExecutor));
        registry.register(Box::new(LogCleanupTaskExecutor));
        registry.register(Box::new(MacSyncTaskExecutor));
        registry.register(Box::new(IpStatusSyncTaskExecutor));
        registry.register(Box::new(PasswordExpirySyncTaskExecutor));
        // SNMP 台账自动同步：间隔/并发/抖动由执行器每次运行从共享配置读取，
        // 配置页保存后下一轮即生效（任务行不承载派生值）
        registry.register(Box::new(SnmpInventorySyncTaskExecutor::new(
            shared_config.clone(),
        )));
        // 离线判定：固定基准间隔；离线倍数每次执行从共享配置读取，
        // 配置页保存后下一轮即生效（任务行不再承载派生值）
        registry.register(Box::new(AgentOfflineTaskExecutor::new(
            shared_config.clone(),
            AGENT_OFFLINE_BASE_INTERVAL_SECS,
        )));
        // 历史清理：保留期每次执行从共享配置读取
        registry.register(Box::new(AgentHistoryCleanupTaskExecutor::new(
            shared_config.clone(),
        )));
        // 轮询路径喂料口：趋势存储统一经降采样聚合器（实时开启时秒级
        // 路径与本路径共用同一键集指纹，见 live_poll/snmp_poll 注释）
        registry.register(Box::new(AgentSnmpPollTaskExecutor::new(
            metrics_aggregator.clone(),
        )));
        registry.register(Box::new(AgentIpmiPollTaskExecutor::new(
            metrics_aggregator.clone(),
        )));
        registry.register(Box::new(AgentMetricsRollupTaskExecutor));
        registry
    });

    if let Some(ref db_pool) = pool {
        let scheduler_db_config = db_pool.db_config.clone();

        match SchedulerState::new(
            db_pool.get_conn(),
            scheduler_db_config,
            task_registry.clone(),
        )
        .await
        {
            Ok(mut state) => {
                // 系统任务统一「启动播种 + 按库注册」：scheduled_tasks 中的
                // is_system 行是当前代码与配置的投影（任务管理页只读展示），
                // cron/config 每次启动重算回写，避免代码与 DB 两份定义漂移
                // 台账自动同步的 cron 按当前配置间隔推导（间隔调整随重启生效）
                let inventory_cron = config.snmp.inventory.cron_expression();
                let seeds: [SystemTaskSeed<'_>; 10] = [
                    (
                        "system_backup",
                        "backup",
                        "0 0 0 * * *",
                        serde_json::json!({}),
                    ),
                    (
                        "system_token_cleanup",
                        "token_cleanup",
                        "0 0 * * * *",
                        serde_json::json!({}),
                    ),
                    // IP 状态按 last_seen 新鲜度自动翻转（默认判停阈值 30 天），支撑仪表盘活性分布
                    (
                        "system_ip_status_sync",
                        "ip_status_sync",
                        "0 30 3 * * *",
                        serde_json::json!({ "days": 30 }),
                    ),
                    // 密码有效期到期账户自动禁用（每小时 20 分扫描，认证路径另有即时触发兜底）
                    (
                        "system_password_expiry_sync",
                        "password_expiry_sync",
                        "0 20 * * * *",
                        serde_json::json!({}),
                    ),
                    // Agent 离线判定（每分钟）：last_seen 超过固定基准 × 倍数置
                    // offline；倍数由执行器运行时读取，任务配置只承载本任务
                    // 真正拥有的 interval_secs
                    (
                        "system_agent_offline",
                        "agent_offline",
                        "0 * * * * *",
                        serde_json::json!({
                            "interval_secs": AGENT_OFFLINE_BASE_INTERVAL_SECS
                        }),
                    ),
                    // Agent 历史指标分层清理（每日 03:40）：5min 桶/1h 桶保留期
                    // 与 SNMP 事件保留期均由执行器运行时读取，任务配置无派生值
                    (
                        "system_agent_history_cleanup",
                        "agent_history_cleanup",
                        "0 40 3 * * *",
                        serde_json::json!({}),
                    ),
                    // SNMP 设备轮询（每 5 分钟）：已配置 SNMP 的设备以 source='snmp'
                    // 呈现于主机监控页，连续两轮失败置 offline（snmp_poll 自行判定）
                    (
                        "system_agent_snmp_poll",
                        "agent_snmp_poll",
                        "0 */5 * * * *",
                        serde_json::json!({ "interval_secs": 300 }),
                    ),
                    // IPMI 带外设备轮询（每 5 分钟）：已配置 IPMI 凭据的设备以
                    // source='ipmi' 呈现于主机监控页，连续两轮失败置 offline
                    // （ipmi_poll 自行判定）
                    (
                        "system_agent_ipmi_poll",
                        "agent_ipmi_poll",
                        "0 */5 * * * *",
                        serde_json::json!({ "interval_secs": 300 }),
                    ),
                    // 5min 桶 → 1h 桶滚降（每小时 10 分）：补断点漏滚，仅处理
                    // 已完结且未滚降的小时桶
                    (
                        "system_agent_metrics_rollup",
                        "agent_metrics_rollup",
                        "0 10 * * * *",
                        serde_json::json!({}),
                    ),
                    // SNMP 台账自动同步：cron 按配置间隔推导（[snmp.inventory]），
                    // 开关关闭时执行器 no-op，任务行仅承载调度定义
                    (
                        "system_snmp_inventory_sync",
                        "snmp_inventory_sync",
                        &inventory_cron,
                        serde_json::json!({}),
                    ),
                ];

                // 播种失败则不注册：任务定义在 DB 中不可见即视为启动异常，
                // 不能退回硬编码调度（那正是双轨不一致的源头）
                match seed_system_tasks(&db_pool.get_conn(), &seeds).await {
                    Ok(rows) => {
                        for (name, task_type, cron, task_config) in rows {
                            if let Err(e) = state
                                .add_system_job(&name, &cron, &task_type, task_config)
                                .await
                            {
                                foims_common::log_error!(
                                    "system.register_system_job_failed",
                                    name = name,
                                    error = e
                                );
                                return Err(std::io::Error::other(format!(
                                    "系统任务 {name} 注册失败，终止启动: {e}"
                                )));
                            }
                        }
                    }
                    Err(e) => {
                        foims_common::log_error!("system.seed_system_tasks_failed", error = e);
                        return Err(std::io::Error::other(format!(
                            "系统任务播种失败，终止启动: {e}"
                        )));
                    }
                }

                match state.start().await {
                    Ok(running) => {
                        running_scheduler = Some(running);
                        foims_common::log_info!("system.scheduler_started");
                    }
                    Err(e) => {
                        foims_common::log_error!("system.scheduler_start_failed", error = e);
                    }
                }
            }
            Err(e) => {
                foims_common::log_error!("system.scheduler_create_failed", error = e);
            }
        }

        let health_interval = config.database.health_check_interval_secs.max(1) as u64;
        db_pool.start_health_check_task(health_interval, shutdown.subscribe());
        foims_common::log_info!("system.db_health_check_started", interval = health_interval);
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

    let uds_path = config.server.listen.uds_path.clone();

    let init_enabled = config.init.enabled;

    if init_enabled {
        foims_common::log_info!("system.init_mode_enabled");
    } else {
        foims_common::log_info!("system.init_mode_disabled");
    }

    foims_common::log_info!("system.listening_uds", path = uds_path);

    let app_state = Arc::new(
        AppState::new(
            config.clone(),
            shared_config,
            config_notifier.clone(),
            reload_status.clone(),
            pool.clone(),
            task_registry.clone(),
            live_registry,
            ipmi_live_registry,
            agent_live_registry.clone(),
            alert_runtime.clone(),
            live_interest,
            shutdown.clone(),
            rate_limiter.clone(),
        )
        .map_err(std::io::Error::other)?,
    );

    app_state
        .jwt_utils
        .start_cache_cleanup_task(shutdown.subscribe());

    // Agent 监控上报服务（QUIC mTLS，UDP 9100）：数据库可用且配置启用时后台启动；
    // 证书签发或端口绑定失败仅在任务内记录日志，不阻塞主服务进程。
    // 传共享配置槽：注册令牌/上报间隔每请求读取，配置页修改即时生效。
    // 报告路径的告警评估经同一个 episode 运行时（与实时采集、兜底扫描共享状态）
    if let Some(db_pool) = pool.as_ref()
        && let Some(runtime) = alert_runtime.clone()
    {
        foims_collect_service::report_server::spawn_report_server_task(
            db_pool.get_conn(),
            app_state.config.clone(),
            config_notifier.subscribe(),
            reload_status,
            runtime,
            agent_live_registry,
            metrics_aggregator.clone(),
            shutdown.subscribe(),
        );

        // 5min 桶降采样聚合器落库循环：30s 节拍冲刷到期桶，关闭信号到达时
        // 先冲刷一次再退出
        tokio::spawn(foims_collect_service::run_metrics_flush_loop(
            metrics_aggregator,
            db_pool.get_conn(),
            shutdown.subscribe(),
        ));
    }

    let rate_limit_state = RateLimitState::new(rate_limiter.clone(), rate_limit_enabled);

    // 单实例保护（bind-first，消除 TOCTOU）：
    // 1) 先直接 bind，成功即内核级独占；
    // 2) AddrInUse 时 connect 探测：连得上 → 有活跃实例，拒绝启动退出；
    //    连不上 → 陈旧 socket 残留（上次异常退出），删除后重 bind 一次。
    let uds_group = app_state.config_snapshot().server.listen.uds_group.clone();
    let uds_listener = match tokio::task::block_in_place(|| {
        create_uds_listener(&uds_path, &uds_group)
    }) {
        Ok(listener) => listener,
        Err(UdsBindError::AddressInUse) => {
            match tokio::net::UnixStream::connect(&uds_path).await {
                Ok(_) => {
                    foims_common::log_error!("system.uds_in_use", path = uds_path);
                    std::process::exit(1);
                }
                Err(_) => {
                    // 文件存在但无人监听 → 安全清理后重试一次
                    foims_common::log_info!("system.uds_stale_cleaned", path = uds_path);
                    tokio::fs::remove_file(&uds_path).await?;
                    match tokio::task::block_in_place(|| create_uds_listener(&uds_path, &uds_group))
                    {
                        Ok(listener) => listener,
                        // 重试仍被占用（清理与 bind 之间被并发抢占）或 IO 错误：直接失败
                        Err(UdsBindError::AddressInUse) => {
                            foims_common::log_error!("system.uds_in_use", path = uds_path);
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::AddrInUse,
                                format!("UDS {uds_path} 重试绑定仍被占用"),
                            ));
                        }
                        Err(UdsBindError::Io(e)) => return Err(e),
                    }
                }
            }
        }
        Err(UdsBindError::Io(e)) => return Err(e),
    };

    let app = configure_app_services(app_state.clone(), init_enabled, rate_limit_state);

    foims_common::log_info!("system.uds_server_started", path = uds_path);
    foims_common::log_info!("system.ready");

    let (signal_tx, signal_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_for_signal = shutdown.clone();
    let graceful_shutdown = async move {
        wait_for_shutdown_signal(&shutdown_for_signal).await;
        let _ = signal_tx.send(());
    };

    // axum 0.8 启用 http2 feature 后，serve() 内部使用 auto::Builder 自动检测 HTTP/1 和 h2c
    let serve = axum::serve(uds_listener, app);
    let shutdown_for_server = shutdown.clone();
    let server_task = tokio::spawn(async move {
        if let Err(e) = serve.with_graceful_shutdown(graceful_shutdown).await {
            foims_common::log_error!("system.server_run_error", error = e);
            // serve 失败时主动广播关闭信号：graceful_shutdown（持有 oneshot
            // 发送端）随 serve 结束被丢弃也会唤醒主流程，此处显式触发保证
            // 后台任务同样收到关闭通知，进程不空转
            shutdown_for_server.request_shutdown();
        }
    });

    let _ = signal_rx.await;

    // 第二次 Ctrl-C 直接终止进程，不再等待优雅关闭
    let force_shutdown_handle = tokio::spawn(async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            foims_common::log_warn!("system.force_exit_register_failed", error = e);
        }
        foims_common::log_warn!("system.force_exit");
        std::process::exit(1);
    });

    foims_common::log_info!("system.shutdown_step_connections");
    let server_stop_timeout = tokio::time::Duration::from_secs(10);
    if let Err(e) = tokio::time::timeout(server_stop_timeout, server_task).await {
        foims_common::log_warn!("system.graceful_shutdown_timeout", error = e);
    }
    foims_common::log_info!("system.shutdown_connections_closed");

    foims_common::log_info!("system.shutdown_step_server");
    foims_common::log_info!("system.shutdown_server_done");

    foims_common::log_info!("system.shutdown_step_background");
    shutdown.request_shutdown();
    tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
    foims_common::log_info!("system.shutdown_background_signaled");

    foims_common::log_info!("system.shutdown_step_scheduler");
    if let Some(scheduler) = running_scheduler
        && let Err(e) =
            tokio::time::timeout(tokio::time::Duration::from_secs(5), scheduler.shutdown()).await
    {
        foims_common::log_warn!("system.scheduler_shutdown_timeout", error = e);
    }

    foims_common::log_info!("system.shutdown_step_db");
    if let Some(db_pool) = pool
        && let Err(e) =
            tokio::time::timeout(tokio::time::Duration::from_secs(5), db_pool.close()).await
    {
        foims_common::log_warn!("system.db_pool_close_timeout", error = e);
    }

    force_shutdown_handle.abort();

    foims_common::log_info!("system.shutdown_complete");

    Ok(())
}
