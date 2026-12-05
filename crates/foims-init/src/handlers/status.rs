//! 初始化状态与数据库检查接口。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use foims_common::msg;
use sqlx::PgPool;

use crate::check::{check_has_data, check_required_tables_exist, validate_table_columns};
use crate::context::InitContext;
use crate::error::InitError;

fn json_ok(value: serde_json::Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

/// GET /api/init/db-status：探测数据库连通性与结构（只读无副作用；连接
/// 失败不报错，返回 connected=false 与错误 key；目标库存在时再查
/// schema 与数据，has_data 查询失败 500）。
pub async fn check_db_status(State(ctx): State<Arc<InitContext>>) -> Result<Response, InitError> {
    // 纯只读探测：GET 状态端点不携带建库/建 schema 副作用（与
    // check_init_status 口径一致）。先连 postgres 库判断目标库是否存在，
    // 目标库存在时再直连目标库做只读 schema 检查
    let cfg = ctx.db_config();
    let postgres_url = crate::utils::build_pg_url(&cfg, "postgres");

    let not_connected = || {
        // 错误详情（含连接 host/user）只入日志，不回传客户端（I-7）
        json_ok(serde_json::json!({
            "success": true,
            "data": {
                "connected": false,
                "has_tables": false,
                "required_tables_exist": false,
                "has_data": false,
                "error": "server.init.db.connect_failed"
            }
        }))
    };

    let postgres_pool = match PgPool::connect(&postgres_url).await {
        Ok(p) => p,
        Err(e) => {
            foims_common::log_warn!(
                "log.init.db.status_check_failed",
                error = msg("server.init.db.connect_failed")
                    .with("error", e)
                    .log_string()
            );
            return Ok(not_connected());
        }
    };

    // 目标库存在性只读检查（pg_database 系统目录查询，无副作用）
    let db_exists: bool =
        match sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(&cfg.database)
            .fetch_one(&postgres_pool)
            .await
        {
            Ok(exists) => exists,
            Err(e) => {
                postgres_pool.close().await;
                foims_common::log_warn!(
                    "log.init.db.status_check_failed",
                    error = msg("server.init.db.check_failed")
                        .with("error", e)
                        .log_string()
                );
                return Ok(not_connected());
            }
        };

    postgres_pool.close().await;

    if !db_exists {
        // 目标库尚不存在：返回未连接状态，由初始化页提示"将自动创建数据库"
        return Ok(not_connected());
    }

    // 目标库存在：直连目标库做只读 schema 检查（连接串密码已 URL 编码）
    let db_url = crate::utils::build_pg_url(&cfg, &cfg.database);
    let pool = match PgPool::connect(&db_url).await {
        Ok(p) => p,
        Err(e) => {
            foims_common::log_warn!(
                "log.init.db.status_check_failed",
                error = msg("server.init.db.connect_failed")
                    .with("error", e)
                    .log_string()
            );
            return Ok(not_connected());
        }
    };

    let has_tables = match sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
    )
    .fetch_one(&pool)
    .await
    {
        Ok(count) => count > 0,
        Err(_) => false,
    };

    // 复用既有 required_tables_exist 表达“结构完整”，避免新增前端字段：
    // 表/视图/必需索引缺失时检查为 false；它们齐全时再只读核对必需列、
    // 列宽与非空契约，任一不符同样视为未完成。查询细节仅入服务端日志。
    let mut required_tables_exist = check_required_tables_exist(&pool).await;
    if required_tables_exist && let Err(error) = validate_table_columns(&pool).await {
        foims_common::log_warn!(
            "log.init.db.status_check_failed",
            error = error.log_string()
        );
        required_tables_exist = false;
    }

    // 查询失败向上传播：状态探测不应把数据库故障误报成"无数据"
    let has_data = if required_tables_exist {
        check_has_data(&pool).await?
    } else {
        false
    };

    Ok(json_ok(serde_json::json!({
        "success": true,
        "data": {
            "connected": true,
            "has_tables": has_tables,
            "required_tables_exist": required_tables_exist,
            "has_data": has_data
        }
    })))
}

/// GET /api/init/status：初始化状态探测（只读无副作用；initialized 以库
/// 里是否存在数据判定，init_in_progress 为初始化开关的实时值）。
pub async fn check_init_status(State(ctx): State<Arc<InitContext>>) -> Result<Response, InitError> {
    // 只读探测：GET 状态端点不得携带建库/建 schema 的副作用，
    // 因此不再调用 ensure_database_and_schema
    //
    // 状态机以「数据探测」为准而非 init_enabled 开关：初始化完成后
    // 开关已翻转（init_enabled=false），但库里已有数据、服务尚未重启，
    // 若此时按开关短路返回 initialized=false，重启轮询方会把已完成
    // 初始化的系统误判为未初始化（状态机卡死）。init_enabled 仅作
    // 附加字段透出，供调用方区分「初始化进行中」与「已完成等待重启」
    let cfg = ctx.db_config();
    let db_url = crate::utils::build_pg_url(&cfg, &cfg.database);

    let initialized = match PgPool::connect(&db_url).await {
        // 状态探测保持宽容语义：users 表查询失败视为未初始化
        Ok(pool) => check_has_data(&pool).await.unwrap_or_default(),
        Err(_) => false,
    };

    Ok(json_ok(serde_json::json!({
        "initialized": initialized,
        "init_in_progress": ctx.init_enabled(),
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

/// POST /api/init/restart：重启程序以切入正常模式（仅 init 刚完成后的
/// 一次性许可有效，其余情形 403；下发失败 500 并恢复许可；未注册
/// systemd 单元属部署异常，返回 manual 由前端按错误态提示）。
pub async fn restart_program(State(ctx): State<Arc<InitContext>>) -> Result<Response, InitError> {
    // 重启端点仅在「初始化刚完成」后放行一次：init 模式开启期间与关闭后
    // 均拒绝，避免被滥用为任意重启入口
    if !ctx.consume_restart_arm() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }
    foims_common::log_info!("log.init.restart_requested");
    // 下发失败时恢复一次性重启许可：许可已被消费、init 模式也已关闭，
    // 若不恢复，后续重启请求将永久被拒（状态机卡在「初始化完成但
    // 无法重启」），用户只能手动重启进程
    let mode = match (ctx.restart_fn)().await {
        Ok(mode) => mode,
        Err(e) => {
            ctx.arm_restart();
            foims_common::log_warn!("log.init.restart_arm_restored", error = e);
            return Err(InitError::Internal(
                msg("server.init.restart_failed").with("error", e),
            ));
        }
    };

    // 纯 systemd 重启；未注册单元（程序并非以服务运行）属于部署异常，
    // 不下发重启，由前端展示错误态并提示检查部署
    let (message, restart_mode) = match mode {
        crate::context::RestartMode::Systemd => ("server.init.restart_command_sent", "systemd"),
        crate::context::RestartMode::Manual => ("server.init.manual_restart_required", "manual"),
    };
    Ok(json_ok(serde_json::json!({
        "success": true,
        "message": message,
        "data": { "restart_mode": restart_mode },
    })))
}

/// GET /api/init/check-pgsql：探测 PostgreSQL 客户端与服务状态（仅查
/// psql 是否安装与 pg_isready 是否监听，不做凭据连接；结果经 installed/
/// running 字段与错误 key 返回）。
pub async fn check_pgsql(State(ctx): State<Arc<InitContext>>) -> Result<Response, InitError> {
    // 第一步仅探测「客户端已安装 + 服务已监听」：凭据级连接测试属于
    // 第二步「数据库配置」的连接测试（db_config::test_db_connection），
    // 此处携带凭据连接会在初始化场景（用户/库尚未就绪）误报未运行
    let installed = match tokio::process::Command::new("which")
        .arg("psql")
        .status()
        .await
    {
        Ok(s) => s.success(),
        Err(e) => {
            foims_common::log_warn!("log.init.psql_check_failed", error = e);
            false
        }
    };

    if !installed {
        return Ok(json_ok(serde_json::json!({
            "installed": false,
            "running": false,
            "error": "server.init.pgsql_not_installed"
        })));
    }

    // pg_isready 与 psql 同属 postgresql-client：不带凭据、不做认证，
    // 仅探测服务器是否接受连接（地址/端口取当前连接配置）
    let cfg = ctx.db_config();
    let running = match tokio::process::Command::new("pg_isready")
        .arg("-h")
        .arg(&cfg.host)
        .arg("-p")
        .arg(cfg.port.to_string())
        .status()
        .await
    {
        Ok(s) => s.success(),
        Err(e) => {
            foims_common::log_warn!("log.init.pgisready_check_failed", error = e);
            false
        }
    };

    if !running {
        return Ok(json_ok(serde_json::json!({
            "installed": true,
            "running": false,
            "error": "server.init.pgsql_not_running"
        })));
    }

    Ok(json_ok(serde_json::json!({
        "installed": true,
        "running": true,
        "message": "server.init.pgsql_running"
    })))
}
