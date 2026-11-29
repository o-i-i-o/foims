//! 系统信息与配置读写：读写配置快照、关闭初始化模式、配置备份与恢复。

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::app_state::AppState;
use crate::system::services::trigger_service_restart;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::config::{Config, ServerConfig};
use foims_common::{log_error, log_info, log_warn, msg};

use super::store::{
    inject_reload_status, load_effective_config, save_config_to_file, validate_config_for_save,
};

#[derive(Debug, Serialize, Deserialize, Validate)]
pub struct UpdateSystemConfigRequest {
    pub database: Option<foims_common::config::DatabaseConfig>,
    pub server: Option<ServerConfig>,
    pub jwt: Option<foims_common::config::JwtConfig>,
    pub init: Option<foims_common::config::InitConfig>,
    pub rate_limit: Option<foims_common::config::RateLimitConfig>,
    pub snmp: Option<foims_common::config::SnmpConfig>,
    pub agent: Option<foims_common::config::AgentConfig>,
}

/// 系统信息响应载荷（GET /api/system/info）
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct SystemInfo {
    pub name: String,
    pub version: String,
    pub database_status: String,
    /// RFC3339 UTC 服务时间戳
    pub timestamp: String,
    pub pool_metrics: foims_common::db::PoolMetricsSnapshot,
}

/// GET /api/system/info：系统名称/版本/数据库连通性与连接池指标。
pub async fn get_system_info(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let database_status = match sqlx::query("SELECT 1")
        .execute(&state.pool()?.get_conn())
        .await
    {
        Ok(_) => "connected".to_string(),
        Err(e) => {
            // 错误详情仅入日志，不回传客户端（避免泄漏内网拓扑）
            log_error!("log.system.db_check_failed", error = e);
            "disconnected".to_string()
        }
    };

    let system_info = SystemInfo {
        name: "FOIMS".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        database_status,
        timestamp: chrono::Utc::now().to_rfc3339(),
        pool_metrics: state.pool()?.get_metrics(),
    };

    Ok(foims_common::ok_json(
        system_info,
        "server.system.info_retrieved",
    ))
}

/// GET /api/system/config：返回共享槽最新配置快照（写盘端点成功后已刷新，
/// 而非进程启动时快照）；数据库密码、JWT 密钥、注册令牌与 USM 密码一律
/// 掩码回传。
pub async fn get_system_config(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let mut config = (*state.config_snapshot()).clone();
    config.database.password = "***".to_string();
    config.jwt.secret = "***".to_string();
    config.agent.enrollment_token = "***".to_string();
    foims_agent_service::config_store::mask_trap_secrets(&mut config);

    // 注入只读生效状态（决策 D-4）：便于前端提示「已生效 / 重载失败」，
    // 不参与写回与持久化
    let mut value = serde_json::to_value(&config).map_err(|e| {
        AppError::Internal(msg("server.system.config_serialize_failed").with("error", e))
    })?;
    inject_reload_status(
        &mut value,
        &["snmp", "trap"],
        state.reload_status.trap.snapshot(),
    );
    inject_reload_status(&mut value, &["agent"], state.reload_status.agent.snapshot());
    Ok(foims_common::ok_json(
        value,
        "server.system.config_retrieved",
    ))
}

/// PUT /api/system/config：按段合并进磁盘最新配置并落盘；掩码字段以磁盘值
/// 还原，任一校验不过整体拒绝写入（防持久化自伤）；响应为脱敏后的新配置。
pub async fn update_system_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateSystemConfigRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 「读-改-写盘」端点的统一纪律（本文件其余写盘端点不再逐处重复说明）：
    // 持配置写锁与语言/会话超时/页面超时/恢复配置等端点互斥防并发覆盖、
    // 以磁盘最新配置为基底（旧内存快照整写回盘会丢失其他端点的更新）、
    // 落盘成功后刷新共享配置槽让后续读取立即生效
    let _write_guard = state.config_write_lock.lock().await;

    let mut new_config = load_effective_config(&state).await?;

    // req 各分支互斥且按值取出，避免逐子结构克隆
    if let Some(database) = req.database {
        let mut db_config = database;
        if db_config.password == "***" {
            db_config.password = new_config.database.password.clone();
        }
        new_config.database = db_config;
    }

    if let Some(server) = req.server {
        new_config.server = server;
    }

    // JWT/限流配置变更后需重启生效（jwt/rate_limit 在下方被 move，先记录标志）
    let jwt_updated = req.jwt.is_some();

    if let Some(jwt) = req.jwt {
        let mut jwt_config = jwt;
        if jwt_config.secret == "***" {
            jwt_config.secret = new_config.jwt.secret.clone();
        }
        new_config.jwt = jwt_config;
    }

    if let Some(init) = req.init {
        if init.enabled != new_config.init.enabled {
            return Err(AppError::Validation(msg(
                "server.system.init_mode_api_forbidden",
            )));
        }
        new_config.init = init;
    }

    let rate_limit_updated = req.rate_limit.is_some();

    if let Some(rate_limit) = req.rate_limit {
        new_config.rate_limit = rate_limit;
    }

    let trap_updated = req.snmp.is_some();
    if let Some(snmp) = req.snmp {
        let mut snmp_config = snmp;
        // 掩码还原的来源是 DB 现值（`new_config` 已由 load_effective 合并）
        foims_agent_service::config_store::restore_trap_secrets(
            &mut snmp_config.trap.users,
            &new_config.snmp.trap.users,
        );
        // 实时采集配置暂未在系统设置页暴露：请求未携带时沿用磁盘值，
        // 避免保存其他 SNMP 设置时被重置为默认值
        if snmp_config.live.is_none() {
            snmp_config.live = new_config.snmp.live.clone();
        }
        new_config.snmp = snmp_config;
    }

    let agent_updated = req.agent.is_some();
    if let Some(mut agent) = req.agent {
        // 空令牌视同「未携带」而非清空：agent 保存表单不携带注册令牌
        //（系统页仅展示/重新生成，不回传），serde 缺省为空串，直接落盘
        // 会使所有 agent 上报鉴权失效（掩码还原口径同上数据库密码分支）
        if agent.enrollment_token == "***" || agent.enrollment_token.is_empty() {
            agent.enrollment_token = new_config.agent.enrollment_token.clone();
        }
        new_config.agent = agent;
    }

    // 写库前唯一校验点：非法端口/保留期/令牌整体拒绝，DB 与文件均不落盘
    validate_config_for_save(&new_config)?;

    // Trap/Agent 以 DB 为事实源：先写库再写文件，库写失败时文件保持旧值，
    // 避免「文件已改、库未改」的半状态
    if let Some(db_pool) = state.pool.as_ref() {
        let conn = db_pool.get_conn();
        if trap_updated {
            // save_trap 返回掩码还原后的明文配置：共享槽必须使用该值，
            // 否则运行中的监听器会按 "***" 重建认证凭据
            new_config.snmp.trap =
                foims_agent_service::config_store::save_trap(&conn, &new_config.snmp.trap).await?;
        }
        if agent_updated {
            foims_agent_service::config_store::save_agent(&conn, &new_config.agent).await?;
        }
    }

    let config_path = foims_common::config::get_config_file_path();
    log_info!("log.config.save_start", path = config_path);

    save_config_to_file(&new_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;
    log_info!("log.config.saved", path = config_path);

    state.store_config(Arc::new(new_config.clone()));

    // JwtUtils/RateLimiter 在启动时构造一次，密钥轮换与限流调整需重启生效
    if jwt_updated || rate_limit_updated {
        log_warn!("log.config.restart_required_for_jwt_rate_limit");
    }

    // 响应中脱敏数据库密码与 JWT 密钥（与 get_system_config 一致）：
    // 回传明文 JWT secret 等同于允许接收方伪造任意管理员令牌（A-3）
    let mut masked = new_config;
    masked.database.password = "***".to_string();
    masked.jwt.secret = "***".to_string();
    masked.agent.enrollment_token = "***".to_string();
    foims_agent_service::config_store::mask_trap_secrets(&mut masked);

    Ok(foims_common::ok_json(
        masked,
        "server.system.config_updated",
    ))
}

/// POST /api/system/disable-init：关闭初始化模式并落盘，成功后触发服务重启。
pub async fn disable_init_mode(
    State(state): State<Arc<AppState>>,
    _admin: foims_auth::extractor::AdminUser,
) -> Result<Response, AppError> {
    log_info!("log.system.disable_init_requested");

    let _write_guard = state.config_write_lock.lock().await;

    let mut new_config = load_effective_config(&state).await?;

    new_config.init.enabled = false;

    validate_config_for_save(&new_config)?;

    save_config_to_file(&new_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;

    state.store_config(Arc::new(new_config));

    log_info!("log.system.init_disabled_restarting");

    trigger_service_restart().await
}

pub async fn backup_config(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let mut config = (*state.config_snapshot()).clone();
    config.database.password = "***".to_string();
    config.jwt.secret = "***".to_string();
    config.agent.enrollment_token = "***".to_string();
    foims_agent_service::config_store::mask_trap_secrets(&mut config);
    let config_json = serde_json::to_string_pretty(&config).map_err(|e| {
        AppError::Internal(msg("server.system.config_serialize_failed").with("error", e))
    })?;

    Ok((
        StatusCode::OK,
        [
            (
                axum::http::header::CONTENT_TYPE,
                "application/json".to_string(),
            ),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=foims_config_backup_{}.json",
                    chrono::Utc::now().format("%Y%m%d_%H%M%S")
                ),
            ),
        ],
        config_json,
    )
        .into_response())
}

/// POST /api/system/config/restore：以备份 JSON 全量替换配置并落盘；
/// 备份中的掩码/空值凭据一律以磁盘最新配置还原，init.enabled=true 拒绝。
pub async fn restore_config(
    State(state): State<Arc<AppState>>,
    _admin: foims_auth::extractor::AdminUser,
    AppJson(payload): AppJson<Config>,
) -> Result<Response, AppError> {
    let _write_guard = state.config_write_lock.lock().await;

    let mut new_config = payload;

    if new_config.init.enabled {
        return Err(AppError::Validation(msg(
            "server.system.init_mode_restore_forbidden",
        )));
    }

    // 掩码还原的来源是 DB/磁盘最新配置而非内存快照，避免写回旧密钥
    let current_config = load_effective_config(&state).await?;
    if new_config.database.password == "***" {
        new_config.database.password = current_config.database.password.clone();
    }
    if new_config.jwt.secret == "***" {
        new_config.jwt.secret = current_config.jwt.secret.clone();
    }
    if new_config.agent.enrollment_token == "***" || new_config.agent.enrollment_token.is_empty() {
        new_config.agent.enrollment_token = current_config.agent.enrollment_token.clone();
    }
    foims_agent_service::config_store::restore_trap_secrets(
        &mut new_config.snmp.trap.users,
        &current_config.snmp.trap.users,
    );

    // 备份文件来源不可控（可能缺校验字段或被篡改），必须过落盘校验
    validate_config_for_save(&new_config)?;

    // 恢复同样以 DB 为 Trap/Agent 事实源：先写库再写文件
    if let Some(db_pool) = state.pool.as_ref() {
        let conn = db_pool.get_conn();
        new_config.snmp.trap =
            foims_agent_service::config_store::save_trap(&conn, &new_config.snmp.trap).await?;
        foims_agent_service::config_store::save_agent(&conn, &new_config.agent).await?;
    }

    save_config_to_file(&new_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;

    state.store_config(Arc::new(new_config));

    Ok(foims_common::ok_json((), "server.system.config_restored"))
}
