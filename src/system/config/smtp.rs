//! SMTP 配置：读取/保存通知邮件服务器配置、连通性测试与系统邮件发送。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::msg;
use foims_notify::smtp::{
    SmtpConfig, get_smtp_config_from_db, save_smtp_config_to_db, send_email_to_users,
};

#[derive(Debug, Serialize, Deserialize)]
pub struct SmtpConfigResponse {
    pub configured: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub from: String,
    pub secure: bool,
    pub has_password: bool,
}

/// GET /api/system/smtp/config：读取 SMTP 配置；未配置时返回 200 +
/// configured=false（业务状态而非错误，避免浏览器控制台出现 404），
/// 密码不回传（仅 has_password 标志）。
pub async fn get_smtp_config(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let resp = match get_smtp_config_from_db(&state.pool()?.get_conn()).await {
        Some(config) => SmtpConfigResponse {
            configured: true,
            host: config.host,
            port: config.port,
            username: config.username,
            from: config.from,
            secure: config.secure,
            has_password: !config.password.is_empty(),
        },
        None => SmtpConfigResponse {
            configured: false,
            host: String::new(),
            port: 0,
            username: String::new(),
            from: String::new(),
            secure: false,
            has_password: false,
        },
    };

    Ok(foims_common::ok_json(resp, "server.smtp.config_retrieved"))
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateSmtpConfigRequest {
    #[validate(length(min = 1, max = 255, message = "server.smtp.validation.host_length"))]
    pub host: String,
    pub port: u16,
    #[validate(length(min = 1, max = 100, message = "server.smtp.validation.username_length"))]
    pub username: String,
    #[validate(length(max = 200, message = "server.smtp.validation.password_length"))]
    pub password: String,
    #[validate(email(message = "server.common.validation.email_format"))]
    pub from: String,
    pub secure: bool,
}

/// PUT /api/system/smtp/config：保存 SMTP 配置；password 为空表示保留已存密码，
/// 尚未配置过密码时返回校验错误。
pub async fn update_smtp_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateSmtpConfigRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    if req.port == 0 {
        return Err(AppError::Validation(msg("server.smtp.port_zero")));
    }
    let password = if req.password.is_empty() {
        let existing = get_smtp_config_from_db(&state.pool()?.get_conn())
            .await
            .ok_or_else(|| {
                foims_common::log_warn!("log.smtp.not_configured_password");
                AppError::Validation(msg("server.smtp.not_configured_password"))
            })?;
        existing.password
    } else {
        req.password.clone()
    };

    let config = SmtpConfig {
        host: req.host.clone(),
        port: req.port,
        username: req.username.clone(),
        password,
        from: req.from.clone(),
        secure: req.secure,
    };

    save_smtp_config_to_db(&state.pool()?.get_conn(), &config).await?;

    Ok(foims_common::ok_json((), "server.smtp.config_updated"))
}

/// 测试已保存的通知邮件（SMTP）配置连通性。无需请求体。
pub async fn test_smtp_connection(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
) -> Result<Response, AppError> {
    let config = match get_smtp_config_from_db(&state.pool()?.get_conn()).await {
        Some(c) => c,
        None => {
            foims_common::log_warn!("log.smtp.not_configured");
            return Err(AppError::Validation(msg("server.smtp.not_configured")));
        }
    };

    foims_notify::smtp::test_smtp_connection(&config).await?;

    Ok(foims_common::ok_json((), "server.smtp.test_success"))
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct SendSystemEmailRequest {
    #[validate(length(min = 1, message = "server.smtp.validation.recipients_required"))]
    pub user_ids: Vec<Uuid>,
    #[validate(length(min = 1, max = 255, message = "server.smtp.validation.subject_length"))]
    pub subject: String,
    #[validate(length(min = 1, message = "server.smtp.validation.body_required"))]
    pub body: String,
}

/// POST /api/system/smtp/send：按用户列表发送系统邮件（依赖已保存的 SMTP 配置）。
pub async fn send_system_email(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<SendSystemEmailRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    send_email_to_users(
        &state.pool()?.get_conn(),
        &req.user_ids,
        &req.subject,
        &req.body,
    )
    .await?;

    Ok(foims_common::ok_json((), "server.smtp.email_sent"))
}
