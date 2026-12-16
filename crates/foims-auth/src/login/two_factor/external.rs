//! LDAP/SSO 外部账户的第二因素校验与待完成响应。

use axum::response::Response;

use foims_common::AppError;
use foims_common::crypto::decrypt_password_async;
use foims_common::msg;
use totp_rs::{Algorithm, Builder, Secret};

use super::replay::{claim_totp_code, release_totp_code};
use crate::login::ExternalUser;

/// 校验外部登录（LDAP/SSO）账户的 TOTP 动态码。
///
/// 复用本地登录的 TOTP 构建与已用码占位逻辑（含并发重放防护）：
/// 返回 true 表示校验通过（已用码保持占用）；false 表示验证失败
///（占位已回滚，可用新码重试）。
pub(crate) async fn verify_external_totp(
    conn: &sqlx::PgPool,
    external: &ExternalUser,
    code: &str,
) -> Result<bool, AppError> {
    let encrypted_secret: Option<String> =
        sqlx::query_scalar("SELECT two_factor_secret FROM users WHERE id = $1")
            .bind(external.id)
            .fetch_optional(conn)
            .await?
            .flatten();
    let Some(encrypted_secret) = encrypted_secret else {
        // 已启用 2FA 开关但缺少密钥：按未验证处理（fail-closed）
        return Ok(false);
    };

    let secret = decrypt_password_async(encrypted_secret)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.auth.2fa_secret_decrypt_failed").with("error", e))
        })?;
    let secret = Secret::try_from_base32(&secret)
        .map_err(|_| AppError::Validation(msg("server.auth.2fa_secret_format_invalid")))?;
    let totp = Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .build()
        .map_err(|e| {
            AppError::Internal(msg("server.auth.2fa_secret_too_short").with("error", e))
        })?;

    // 原子占位后再校验，失败回滚，见 claim_totp_code 注释
    if !claim_totp_code(external.id, code) {
        return Ok(false);
    }
    let code_for_check = code.to_string();
    let valid = tokio::task::spawn_blocking(move || totp.check_current(&code_for_check).is_some())
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.auth.2fa_verify_task_failed").with("error", e))
        })?;
    if !valid {
        release_totp_code(external.id, code);
    }
    Ok(valid)
}

/// 外部登录启用 2FA 且请求未携带动态码时返回的响应。
///
/// 字段形态与本地登录 2FA 分支完全一致：`requires_two_factor: true` +
/// `username`，消息键 `server.common.success`；前端据此弹出动态码输入，
/// 携带 code 重试同一登录端点。
pub(crate) fn requires_two_factor_response(username: &str) -> Response {
    foims_common::ok_json(
        serde_json::json!({ "requires_two_factor": true, "username": username }),
        "server.common.success",
    )
}
