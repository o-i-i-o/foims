//! 通知邮件收件人及其订阅通知类型的读写。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::msg;

/// 通知邮件配置载荷（GET / PUT /api/system/notification/recipients 同构）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct NotificationRecipients {
    /// 收件人及其订阅的通知类型、语言与发信服务器（每收件人独立配置，
    /// 与 Webhook 渠道互不影响）
    pub recipients: Vec<foims_notify::smtp::MailRecipient>,
}

/// GET /api/system/notification/recipients：读取邮件收件人及订阅。
pub async fn get_notification_recipients(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let recipients =
        match sqlx::query_scalar::<_, String>(
            "SELECT value FROM system_configs WHERE config_type = 'notification' AND key = 'email_recipients'",
        )
        .fetch_optional(&pool)
        .await
        {
            Ok(Some(value)) => serde_json::from_str(&value).map_err(|e| {
                // 存量数据损坏时不能静默清空收件人，否则通知会失效
                foims_common::log_error!("log.system.recipients_parse_failed", error = e);
                AppError::Internal(
                    msg("server.notification.recipients_parse_failed").with("error", e),
                )
            })?,
            Ok(None) => Vec::new(),
            // 查询失败必须向上传播：吞成空列表会把 DB 故障伪装成「无收件人」
            Err(e) => {
                return Err(AppError::Database(
                    msg("server.db.operation_failed").with("error", e),
                ));
            }
        };

    Ok(foims_common::ok_json(
        NotificationRecipients { recipients },
        "server.notification.recipients_retrieved",
    ))
}

/// PUT /api/system/notification/recipients：保存邮件收件人及订阅
/// （全量替换）。
pub async fn update_notification_recipients(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<NotificationRecipients>,
) -> Result<Response, AppError> {
    // 服务器 ID 来自前端下拉，边界处限制长度避免写入异常值
    if req
        .recipients
        .iter()
        .any(|recipient| recipient.smtp_server_id.chars().count() > 64)
    {
        return Err(AppError::Validation(msg(
            "server.smtp.validation.id_length",
        )));
    }

    let value = serde_json::to_string(&req.recipients)
        .map_err(|e| AppError::Internal(msg("server.system.serialize_failed").with("error", e)))?;

    let pool = state.pool()?.get_conn();
    sqlx::query(
        "INSERT INTO system_configs (config_type, key, value) VALUES ('notification', 'email_recipients', $1)
         ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(value)
    .execute(&pool)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?;

    Ok(foims_common::ok_json(
        (),
        "server.notification.recipients_updated",
    ))
}
