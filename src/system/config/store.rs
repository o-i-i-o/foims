//! 配置文件读写与落盘校验的内部助手：配置端点统一以磁盘最新值为基底，
//! 写盘前校验并注入只读生效状态。

use crate::app_state::AppState;
use foims_common::AppError;
use config::ConfigError;
use foims_common::config::Config;
use foims_common::{log_error, log_info, msg};

/// 配置落盘前的校验（对齐 `Config::load` 启动校验与各组件启动期约束）：
/// 写入无法通过启动校验的配置会让服务重启后永久无法启动（持久化自伤）。
pub(super) fn validate_config_for_save(config: &Config) -> Result<(), AppError> {
    // 数据库：host 非空、端口合法、连接池参数可通过 DbPool 启动期校验
    if config.database.host.trim().is_empty() {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "database.host"),
        ));
    }
    if config.database.port == 0 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "database.port (1-65535)"),
        ));
    }
    foims_common::db::PoolConfig::from(&config.database)
        .validate()
        .map_err(|e| {
            AppError::Validation(
                msg("server.common.invalid_param").with("param", format!("database.pool: {e}")),
            )
        })?;

    // JWT：密钥非空且 >= 32 字节（与 Config::load 的字节长度校验一致），过期时间必须可解析
    if config.jwt.secret.trim().is_empty() || config.jwt.secret.len() < 32 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "jwt.secret (at least 32 characters)"),
        ));
    }
    foims_common::config::parse_duration(&config.jwt.access_token_expiry)
        .and_then(|_| foims_common::config::parse_duration(&config.jwt.refresh_token_expiry))
        .map_err(|e| {
            AppError::Validation(
                msg("server.common.invalid_param").with("param", format!("jwt token expiry: {e}")),
            )
        })?;

    // 限流：窗口为 0 会使限流静默失效，限额为 0 会全量 429
    if config.rate_limit.window_secs == 0 || config.rate_limit.email_window_secs == 0 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "rate_limit.window_secs (at least 1)"),
        ));
    }
    if config.rate_limit.ip_limit == 0
        || config.rate_limit.user_limit == 0
        || config.rate_limit.login_limit == 0
        || config.rate_limit.email_limit == 0
    {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "rate_limit limits (at least 1)"),
        ));
    }

    // Agent：监听主机与端口合法（端口仅非特权区间，与 Config::load 启动校验
    // 同口径——服务以普通用户运行无特权端口绑定能力）、上报间隔与
    // 历史保留期在业务区间内（与 agent 端 clamp / 清理任务上限对齐）
    let agent = &config.agent;
    if agent.bind_addr.trim().is_empty() {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "agent.bind_addr"),
        ));
    }
    if !foims_common::config::is_valid_agent_port(agent.port) {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with(
                "param",
                format!(
                    "agent.port ({}-{})",
                    foims_common::config::UNPRIVILEGED_PORT_MIN,
                    foims_common::config::UNPRIVILEGED_PORT_MAX
                ),
            ),
        ));
    }
    if agent.max_report_bytes < 1024 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param")
                .with("param", "agent.max_report_bytes (at least 1024)"),
        ));
    }
    // SNMP 事件保留期与清理任务上限同口径（1-3650）：0 会删光全部事件
    if agent.snmp_event_retention_days == 0 || agent.snmp_event_retention_days > 3650 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param")
                .with("param", "agent.snmp_event_retention_days (1-3650)"),
        ));
    }
    // 历史指标分层保留期与清理任务同口径（1-3650）：0 会删光对应层全部数据
    if agent.archive_retention_days == 0 || agent.archive_retention_days > 3650 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param")
                .with("param", "agent.archive_retention_days (1-3650)"),
        ));
    }
    if agent.rollup_retention_days == 0 || agent.rollup_retention_days > 3650 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param")
                .with("param", "agent.rollup_retention_days (1-3650)"),
        ));
    }
    if agent.offline_factor < 2 {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "agent.offline_factor (at least 2)"),
        ));
    }

    // SNMP Trap：监听地址非空、端口仅标准 162（cap_net_bind_service 授权绑定）
    // 或非特权区间，与 Config::validate_runtime 合并后校验同口径
    if config.snmp.trap.bind_addr.trim().is_empty() {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "snmp.trap.bind_addr"),
        ));
    }
    if !foims_common::config::is_valid_trap_port(config.snmp.trap.port) {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with(
                "param",
                format!(
                    "snmp.trap.port ({} or {}-{})",
                    foims_common::config::SNMP_TRAP_STANDARD_PORT,
                    foims_common::config::UNPRIVILEGED_PORT_MIN,
                    foims_common::config::UNPRIVILEGED_PORT_MAX
                ),
            ),
        ));
    }
    // 注册令牌：空/非法值落盘会让 agent 上报鉴权整体失效（持久化自伤）。
    // 该值由启动引导自动生成，配置端点中掩码展示，更新/恢复时空值或掩码
    // 均按磁盘值还原，走到这里的应始终是合法的 64 位十六进制
    if !foims_common::net::valid_enrollment_token(agent.enrollment_token.trim()) {
        return Err(AppError::Validation(
            msg("server.common.invalid_param")
                .with("param", "agent.enrollment_token (64 hex chars)"),
        ));
    }

    // SNMP Trap v3 用户：协议必须可解析、加密必须配套认证、明文密码满足
    // USM 最小长度（8 字节）。非法配置在监听器重建时只会被静默跳过，表现
    // 为「保存成功但收不到 Trap」，必须在保存时拒绝；`***` 为掩码占位，
    // 实际密码在写库时按用户名还原
    let mask = foims_collect_service::config_store::SECRET_MASK;
    for user in &config.snmp.trap.users {
        if user.username.trim().is_empty() {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.users.username"),
            ));
        }
        let auth_configured = !user.auth_protocol.trim().is_empty();
        let priv_configured = !user.priv_protocol.trim().is_empty();
        if priv_configured && !auth_configured {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with(
                    "param",
                    "snmp.trap.users.priv_protocol (requires auth_protocol)",
                ),
            ));
        }
        if auth_configured && foims_snmp::core::parse_auth_protocol(&user.auth_protocol).is_err() {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.users.auth_protocol"),
            ));
        }
        if priv_configured && foims_snmp::core::parse_priv_protocol(&user.priv_protocol).is_err() {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.users.priv_protocol"),
            ));
        }
        if auth_configured && user.auth_password != mask && user.auth_password.len() < 8 {
            return Err(AppError::Validation(
                msg("server.common.invalid_param")
                    .with("param", "snmp.trap.users.auth_password (at least 8 chars)"),
            ));
        }
        if priv_configured && user.priv_password != mask && user.priv_password.len() < 8 {
            return Err(AppError::Validation(
                msg("server.common.invalid_param")
                    .with("param", "snmp.trap.users.priv_password (at least 8 chars)"),
            ));
        }
    }
    for community in &config.snmp.trap.communities {
        if community.community.trim().is_empty() && community.community != mask {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.communities.community"),
            ));
        }
    }

    Ok(())
}

/// 读取「文件 + DB」合并后的最新配置（写盘端点统一以磁盘/DB 最新值为基底）。
///
/// 初始化模式无连接池时只读文件；正常模式在文件值之上合并 DB 中的
/// `snmp.trap` / `agent` 与注册令牌。
pub(super) async fn load_effective_config(state: &AppState) -> Result<Config, AppError> {
    let pool = state.pool.as_ref().map(|pool| pool.get_conn());
    foims_collect_service::config_store::load_effective(pool.as_ref()).await
}

/// 序列化配置文件：`[snmp.trap]` 与 `[agent]` 已迁移至数据库，不再写入文件。
///
/// 继续写入会让下次启动把已迁移的段误判为「待导入旧配置」，也会让 USM
/// 密码以明文回到磁盘。
fn serialize_config_file(config: &Config) -> Result<String, AppError> {
    let mut value = toml::Value::try_from(config).map_err(|e| {
        AppError::Internal(msg("server.system.config_serialize_failed").with("error", e))
    })?;
    if let Some(snmp) = value.get_mut("snmp").and_then(toml::Value::as_table_mut) {
        snmp.remove("trap");
    }
    if let Some(table) = value.as_table_mut() {
        table.remove("agent");
    }
    toml::to_string_pretty(&value).map_err(|e| {
        AppError::Internal(msg("server.system.config_serialize_failed").with("error", e))
    })
}

/// 向 GET 配置 JSON 的 `snmp.trap` / `agent` 段注入只读生效状态。
/// 字段不属于 [`Config`]，不参与写回与持久化。
pub(super) fn inject_reload_status(
    root: &mut serde_json::Value,
    path: &[&str],
    snapshot: foims_collect_service::reload_status::ReloadSnapshot,
) {
    let Some(section) = path.iter().try_fold(root, |value, key| value.get_mut(*key)) else {
        return;
    };
    let Some(object) = section.as_object_mut() else {
        return;
    };
    object.insert(
        "effective_bind".to_string(),
        serde_json::to_value(snapshot.effective_bind).unwrap_or(serde_json::Value::Null),
    );
    object.insert(
        "reload_status".to_string(),
        serde_json::Value::String(snapshot.reload_status),
    );
}

pub(super) async fn save_config_to_file(config: &Config) -> Result<(), ConfigError> {
    let config_path = foims_common::config::get_config_file_path();
    log_info!("log.config.save_start", path = config_path);

    let toml_str = serialize_config_file(config)
        .map_err(|e| ConfigError::Foreign(Box::new(e)))?;
    log_info!("log.config.toml_length", count = toml_str.len());

    let write_path = config_path.clone();
    let contents = toml_str.clone().into_bytes();
    tokio::task::spawn_blocking(move || foims_common::write_atomic(&write_path, &contents))
        .await
        .map_err(|e| ConfigError::Foreign(Box::new(e)))?
        .map_err(|e| ConfigError::Foreign(Box::new(e)))?;
    log_info!("log.config.file_written");

    let verify_content = tokio::fs::read_to_string(&config_path)
        .await
        .map_err(|e| ConfigError::Foreign(Box::new(e)))?;
    if verify_content != toml_str {
        log_error!(
            "log.config.verify_mismatch",
            expected = toml_str.len(),
            actual = verify_content.len()
        );
        return Err(ConfigError::Message(
            "config file verification failed: content mismatch after write".to_string(),
        ));
    }
    log_info!("log.config.verify_read", count = verify_content.len());

    Ok(())
}
