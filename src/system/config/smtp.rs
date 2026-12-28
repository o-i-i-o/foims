//! SMTP 配置：多服务器列表的读取/保存、按服务器测试连通性与系统邮件发送。

use std::collections::HashSet;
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
use foims_notify::smtp::{self, SmtpServerUpsert, SmtpTlsMode};

/// SMTP 服务器回显条目（GET /api/system/smtp/config）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SmtpServerView {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub from: String,
    pub tls_mode: SmtpTlsMode,
    /// 是否已配置密码（密文不回传，口径同 Webhook has_secret）
    pub has_password: bool,
}

/// SMTP 配置响应载荷（GET /api/system/smtp/config）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SmtpConfigResponse {
    /// 服务器列表（列表第一台为默认服务器）
    pub servers: Vec<SmtpServerView>,
}

/// GET /api/system/smtp/config：读取 SMTP 服务器列表；未配置时返回空列表
/// （业务状态而非错误），密码不回传（仅 has_password 标志）。
pub async fn get_smtp_config(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let servers = smtp::load_smtp_servers_raw(&pool)
        .await
        .map_err(|e| AppError::Internal(msg("server.smtp.config_query_failed").with("error", e)))?;

    Ok(foims_common::ok_json(
        SmtpConfigResponse {
            servers: servers
                .into_iter()
                .map(|server| SmtpServerView {
                    id: server.id,
                    name: server.name,
                    host: server.host,
                    port: server.port,
                    username: server.username,
                    from: server.from,
                    tls_mode: server.tls_mode,
                    has_password: !server.password.is_empty(),
                })
                .collect(),
        },
        "server.smtp.config_retrieved",
    ))
}

/// SMTP 服务器保存载荷（PUT /api/system/smtp/config 的列表元素）。
#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct SmtpServerPayload {
    #[validate(length(min = 1, max = 64, message = "server.smtp.validation.id_length"))]
    pub id: String,
    #[validate(length(max = 100, message = "server.smtp.validation.name_length"))]
    pub name: String,
    #[validate(length(min = 1, max = 255, message = "server.smtp.validation.host_length"))]
    pub host: String,
    pub port: u16,
    #[validate(length(min = 1, max = 100, message = "server.smtp.validation.username_length"))]
    pub username: String,
    /// 空 = 保留已存密码（口径同 Webhook 加签密钥留空保持）
    #[validate(length(max = 200, message = "server.smtp.validation.password_length"))]
    pub password: String,
    #[validate(email(message = "server.common.validation.email_format"))]
    pub from: String,
    pub tls_mode: SmtpTlsMode,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateSmtpConfigRequest {
    #[validate(length(max = 20, message = "server.smtp.validation.servers_length"))]
    pub servers: Vec<SmtpServerPayload>,
}

/// PUT /api/system/smtp/config：保存 SMTP 服务器列表（全量替换）；
/// 密码留空表示保留该 id 已存密码，服务器 ID 必须唯一。
pub async fn update_smtp_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateSmtpConfigRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    // validator 不递归校验 Vec 内元素，逐条显式校验并检查 ID 唯一性
    let mut seen_ids = HashSet::with_capacity(req.servers.len());
    for server in &req.servers {
        server.validate()?;
        if !seen_ids.insert(server.id.as_str()) {
            return Err(AppError::Validation(
                msg("server.smtp.validation.id_duplicated").with("id", &server.id),
            ));
        }
        if server.port == 0 {
            return Err(AppError::Validation(msg("server.smtp.port_zero")));
        }
    }

    let upserts = req
        .servers
        .iter()
        .map(|server| SmtpServerUpsert {
            id: server.id.clone(),
            name: server.name.clone(),
            host: server.host.clone(),
            port: server.port,
            username: server.username.clone(),
            // 留空 = 保留已存密码（由 save 内部按 id 合并）
            password: if server.password.is_empty() {
                None
            } else {
                Some(server.password.clone())
            },
            from: server.from.clone(),
            tls_mode: server.tls_mode,
        })
        .collect::<Vec<_>>();

    smtp::save_smtp_servers(&state.pool()?.get_conn(), &upserts).await?;

    Ok(foims_common::ok_json((), "server.smtp.config_updated"))
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TestSmtpRequest {
    #[validate(length(min = 1, max = 64, message = "server.smtp.validation.id_length"))]
    pub server_id: String,
}

/// POST /api/system/smtp/test：向指定服务器发送测试邮件（依赖已保存配置）。
pub async fn test_smtp_connection(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<TestSmtpRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    smtp::test_smtp_connection(&state.pool()?.get_conn(), &req.server_id).await?;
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

/// POST /api/system/smtp/send：按用户列表发送系统邮件（使用默认服务器）。
pub async fn send_system_email(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<SendSystemEmailRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    let pool = state.pool()?.get_conn();
    let Some(server) = smtp::get_default_smtp_server(&pool).await else {
        foims_common::log_warn!("log.smtp.not_configured");
        return Err(AppError::Validation(msg("server.smtp.not_configured")));
    };

    smtp::send_email_to_users(&pool, &server, &req.user_ids, &req.subject, &req.body).await?;

    Ok(foims_common::ok_json((), "server.smtp.email_sent"))
}
