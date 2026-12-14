//! 已通过首因素校验后的第二因素邮件发送与频控。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use bcrypt::verify;
use chrono::Utc;
use uuid::Uuid;
use validator::Validate;

use crate::meta::RequestMeta;
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::msg;
use foims_models::{SendTwoFactorCodeRequest, normalize_email, normalize_username};

use super::super::email_code::enforce_email_send_limit;
use crate::login::{
    ChallengeSource, challenge, dummy_bcrypt_verify, generate_six_digit_code, record_failed_login,
};

/// POST /api/auth/login/send-2fa-code：发送 2FA 动态码（公开端点，必须校验
/// 密码；用户不存在或密码错误仍返回成功防枚举，错误密码计入 fail2ban；
/// 每 IP 与目标用户每小时限 3 次，超限 400；封禁 403）。
pub async fn send_two_factor_code<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<SendTwoFactorCodeRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.username = normalize_username(&req.username);
    req.validate()?;
    let username = req.username.clone();
    let normalized_email = normalize_email(&req.username);

    // 应用层 fail2ban：IP 或账户维度封禁中直接拒绝——该端点公开可达且
    // 携带真实 bcrypt 校验，封禁者继续放行等于提供免费的口令探测通道
    if crate::app_fail2ban::is_ip_banned(&meta.ip_address) {
        let remaining = crate::app_fail2ban::get_ban_remaining(&meta.ip_address);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }
    if crate::app_fail2ban::is_user_banned(&username) {
        let remaining = crate::app_fail2ban::get_user_ban_remaining(&username);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }

    // 邮件轰炸防护：每 IP 与每目标用户滑动窗口限频
    enforce_email_send_limit(&meta.ip_address, &username)?;

    let user_row = sqlx::query_as::<sqlx::Postgres, (Uuid, String, String, String, bool)>(
        "SELECT id, username, email, password_hash, enabled FROM users WHERE lower(username) = $1 OR lower(email) = $2",
    )
    .bind(&username)
    .bind(&normalized_email)
    .fetch_optional(&conn)
    .await?;

    let (id, db_username, email, password_hash, enabled) = match user_row {
        Some(row) => row,
        None => {
            // 用户不存在：携带密码时执行等价 bcrypt 校验抹平时间侧信道，
            // 随后返回统一成功响应防枚举。
            if let Some(password) = req.password.as_deref() {
                dummy_bcrypt_verify(password).await;
            }
            return Ok(foims_common::ok_json((), "server.auth.send_ok"));
        }
    };

    // challenge 只授权“为已通过首因素的用户发送第二因素邮件”，不认领，
    // 最终验证码登录时仍会原子认领并消费，因此发码不会消耗重试机会。
    let challenge_valid = req.challenge.as_deref().is_some_and(|token| {
        challenge::verify_for_sending(
            token,
            id,
            &[
                ChallengeSource::Password,
                ChallengeSource::EmailCode,
                ChallengeSource::Sso,
            ],
        )
    });

    if !challenge_valid {
        // 密码必填并真实验证：该端点公开可达，凭用户名即可触发邮件的
        // 行为等同于账户密码探测通道，必须先通过口令校验。
        let Some(password) = req.password.as_deref().filter(|p| !p.is_empty()) else {
            return Err(AppError::Validation(msg(
                "server.auth.2fa_password_required",
            )));
        };
        let password_for_verify = password.to_string();
        let hash_for_verify = password_hash;
        let valid =
            tokio::task::spawn_blocking(move || verify(&password_for_verify, &hash_for_verify))
                .await
                .map_err(|e| {
                    AppError::Internal(
                        msg("server.auth.password_verify_task_failed").with("error", e),
                    )
                })?
                .map_err(|e| {
                    AppError::Internal(msg("server.auth.password_verify_failed").with("error", e))
                })?;
        if !valid {
            // 密码错误计入 fail2ban 与登录审计；对外仍返回统一成功响应防枚举。
            record_failed_login(
                &conn,
                &meta.ip_address,
                &meta.user_agent,
                &username,
                &db_username,
                "server.login_log.invalid_password",
            )
            .await;
            return Ok(foims_common::ok_json((), "server.auth.send_ok"));
        }
    }

    if !enabled {
        return Ok(foims_common::ok_json((), "server.auth.send_ok"));
    }

    let code = generate_six_digit_code();
    let expiry = Utc::now() + chrono::Duration::minutes(5);
    sqlx::query("UPDATE users SET two_factor_email_code = $1, two_factor_email_code_expiry = $2 WHERE id = $3")
        .bind(&code).bind(expiry).bind(id).execute(&conn).await?;

    let email_body = format!("您的两步验证码是：{code}");
    foims_notify::smtp::send_email_async(&conn, &email, "两步验证码", &email_body).await?;

    Ok(foims_common::ok_json((), "server.auth.code_sent"))
}
