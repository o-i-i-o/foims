//! 密码或首因素 challenge + TOTP/邮箱第二因素登录。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use bcrypt::verify;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;
use validator::Validate;

use crate::jwt::{JwtUtils, RememberMe};
use crate::meta::{AuditOutcome, RequestMeta};
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::crypto::{constant_time_eq, decrypt_password_async};
use foims_common::msg;
use foims_models::{TwoFactorLoginRequest, User, normalize_email, normalize_username};
use totp_rs::{Algorithm, Builder, Secret};

use super::replay::{claim_totp_code, release_totp_code};
use crate::login::{
    ChallengeSource, build_login_response, challenge, dummy_bcrypt_verify, generate_login_tokens,
    log_login, record_failed_login,
};

/// 密码 + TOTP 两步登录请求：在 foims-models 基础模型上扩展图形验证码字段
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct TwoFactorCodeLoginRequest {
    #[serde(flatten)]
    pub base: TwoFactorLoginRequest,
    /// 连续失败触发后的图形验证码 id
    pub captcha_id: Option<String>,
    /// 连续失败触发后的图形验证码输入
    pub captcha_text: Option<String>,
}

/// POST /api/auth/login/two-factor：密码 + TOTP 两步登录（连续失败后需图形
/// 验证码，未携带转 400；TOTP 已用码重放拒绝转 401；账户未启用 2FA 转 400；
/// IP 或账户封禁转 403；密码过期转 401）。
pub async fn login_with_two_factor<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<TwoFactorCodeLoginRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.base.username = normalize_username(&req.base.username);
    req.base.validate()?;
    let login_identifier = req.base.username.clone();
    let normalized_email = normalize_email(&req.base.username);

    // 连续失败达到阈值后要求图形验证码（与本地密码登录同阈值逻辑，
    // 防止在 2FA/邮箱码端点间切换绕过验证码递进）
    if let Err(key) = crate::captcha::enforce(
        &meta.ip_address,
        &login_identifier,
        &req.captcha_id,
        &req.captcha_text,
    ) {
        return Err(AppError::Validation(msg(key)));
    }

    let req = req.base;

    // 应用层 fail2ban: 检查 IP 与用户名是否被封禁
    // 用户键统一使用 trim 后的输入：检查键与记录键为同一标识符
    let client_ip = meta.ip_address.as_str();
    if crate::app_fail2ban::is_ip_banned(client_ip) {
        let remaining = crate::app_fail2ban::get_ban_remaining(client_ip);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }
    if crate::app_fail2ban::is_user_banned(&login_identifier) {
        let remaining = crate::app_fail2ban::get_user_ban_remaining(&login_identifier);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }

    let user_row = match sqlx::query_as::<
        sqlx::Postgres,
        (
            Uuid,
            String,
            String,
            String,
            Option<String>,
            String,
            bool,
            bool,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
            i64,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, password_hash, email, phone, role, enabled, two_factor_enabled, two_factor_secret, two_factor_email_code, two_factor_email_code_expiry, security_version, created_at, updated_at FROM users WHERE lower(username) = $1 OR lower(email) = $2",
    )
    .bind(&login_identifier)
    .bind(&normalized_email)
    .fetch_optional(&conn)
    .await?
    {
        Some(row) => row,
        None => {
            // 等价 bcrypt 校验抹平时间侧信道（A-4）
            if let Some(password) = req.password.as_deref() {
                dummy_bcrypt_verify(password).await;
            }
            record_failed_login(
                &conn,
                client_ip,
                &meta.user_agent,
                &login_identifier,
                &login_identifier,
                "server.login_log.user_not_found",
            )
            .await;
            return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
        }
    };

    let (
        id,
        username,
        password_hash,
        email,
        phone,
        role,
        enabled,
        two_factor_enabled,
        secret,
        email_code,
        email_code_expiry,
        security_version,
        created_at,
        updated_at,
    ) = user_row;

    // 防「换标识」绕过：命中 DB 记录后对 DB 用户名键复查封禁
    if crate::app_fail2ban::is_user_banned(&username) {
        let remaining = crate::app_fail2ban::get_user_ban_remaining(&username);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }

    // challenge 与密码是两种等价的首因素凭证。第二因素校验前只 peek，
    // 输错验证码不删除 challenge；验证成功后再原子消费，防并发重放。
    let supplied_challenge = req
        .challenge
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let challenge_sources = [ChallengeSource::Password, ChallengeSource::EmailCode];
    if let Some(token) = supplied_challenge
        && challenge::peek(token, Some(id), &challenge_sources).is_none()
    {
        record_failed_login(
            &conn,
            client_ip,
            &meta.user_agent,
            &username,
            &username,
            "server.login_log.invalid_2fa_code",
        )
        .await;
        return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
    }

    if supplied_challenge.is_none() {
        let password_for_verify = req
            .password
            .as_deref()
            .filter(|password| !password.is_empty())
            .ok_or_else(|| AppError::Validation(msg("server.auth.2fa_password_required")))?
            .to_string();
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
            record_failed_login(
                &conn,
                client_ip,
                &meta.user_agent,
                &login_identifier,
                &username,
                "server.login_log.invalid_password",
            )
            .await;
            return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
        }
    }

    if !enabled {
        record_failed_login(
            &conn,
            client_ip,
            &meta.user_agent,
            &login_identifier,
            &username,
            "server.login_log.account_disabled",
        )
        .await;
        return Err(AppError::Unauthorized(msg("server.auth.account_disabled")));
    }

    if !two_factor_enabled {
        return Err(AppError::Validation(msg("server.auth.2fa_not_enabled")));
    }

    let submitted_code = req.two_factor_code.trim();
    let mut verified = false;

    // 邮箱第二因素与 TOTP 使用同一请求字段。邮箱码按用户行中的有效期和
    // 原子清空条件消费，成功后不能再次使用；未申请或已过期则自然失败。
    if let (Some(stored_code), Some(expiry)) = (email_code, email_code_expiry)
        && expiry > Utc::now()
        && constant_time_eq(stored_code.trim(), submitted_code)
    {
        let consumed = sqlx::query(
            "UPDATE users SET two_factor_email_code = NULL, two_factor_email_code_expiry = NULL \
             WHERE id = $1 AND BTRIM(two_factor_email_code) = $2 AND two_factor_email_code_expiry > NOW()",
        )
        .bind(id)
        .bind(stored_code.trim())
        .execute(&conn)
        .await?;
        verified = consumed.rows_affected() > 0;
    }

    if !verified && let Some(encrypted_secret) = secret {
        let secret = decrypt_password_async(encrypted_secret)
            .await
            .map_err(|e| {
                AppError::Internal(msg("server.auth.2fa_secret_decrypt_failed").with("error", e))
            })?;
        let secret = match Secret::try_from_base32(&secret) {
            Ok(s) => s,
            Err(e) => {
                if let Err(e) = log_login(
                    &conn,
                    &username,
                    &meta.ip_address,
                    &meta.user_agent,
                    AuditOutcome::Failure,
                    Some("server.login_log.invalid_2fa_secret_format"),
                )
                .await
                {
                    foims_common::log_warn!("log.login.record_failed", error = e);
                }
                return Err(AppError::Internal(
                    msg("server.auth.2fa_secret_format_invalid").with("error", e),
                ));
            }
        };
        match Builder::new()
            .with_algorithm(Algorithm::SHA1)
            .with_digits(6)
            .with_skew(1)
            .with_step_duration(30)
            .with_secret(secret)
            .build()
        {
            Ok(totp) => {
                let code = submitted_code.to_string();
                // 原子占位后再校验，失败回滚，见 claim_totp_code 注释
                if !claim_totp_code(id, &code) {
                    if let Err(e) = log_login(
                        &conn,
                        &username,
                        &meta.ip_address,
                        &meta.user_agent,
                        AuditOutcome::Failure,
                        Some("server.login_log.totp_code_replayed"),
                    )
                    .await
                    {
                        foims_common::log_warn!("log.login.record_failed", error = e);
                    }
                    return Err(AppError::Unauthorized(msg("server.auth.2fa_code_reused")));
                }
                let code_for_check = code.clone();
                let valid = tokio::task::spawn_blocking(move || {
                    totp.check_current(&code_for_check).is_some()
                })
                .await
                .map_err(|e| {
                    AppError::Internal(msg("server.auth.2fa_verify_task_failed").with("error", e))
                })?;
                if valid {
                    verified = true;
                } else {
                    release_totp_code(id, submitted_code);
                }
            }
            Err(e) => {
                if let Err(e) = log_login(
                    &conn,
                    &username,
                    &meta.ip_address,
                    &meta.user_agent,
                    AuditOutcome::Failure,
                    Some("server.login_log.secret_too_short"),
                )
                .await
                {
                    foims_common::log_warn!("log.login.record_failed", error = e);
                }
                return Err(AppError::Internal(
                    msg("server.auth.2fa_secret_too_short").with("error", e),
                ));
            }
        }
    }

    if !verified {
        record_failed_login(
            &conn,
            client_ip,
            &meta.user_agent,
            &login_identifier,
            &username,
            "server.login_log.invalid_2fa_code",
        )
        .await;
        return Err(AppError::Unauthorized(msg("server.auth.code_invalid")));
    }

    // 仅第二因素验证成功后消费 challenge。消费失败说明已被并发成功请求
    // 或重放使用，不能继续签发令牌；密码直登路径没有 challenge，无需消费。
    if let Some(token) = supplied_challenge
        && challenge::claim(token, Some(id), &challenge_sources).is_none()
    {
        record_failed_login(
            &conn,
            client_ip,
            &meta.user_agent,
            &login_identifier,
            &username,
            "server.login_log.invalid_2fa_code",
        )
        .await;
        return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
    }

    // 等保密码有效期：与本地密码登录一致，密码验证通过后仍需检查有效期，
    // 防止启用 2FA 的用户在密码过期后经本端点绕过有效期策略
    if crate::password_policy::is_expired(&conn, id).await? {
        if let Err(e) = log_login(
            &conn,
            &username,
            &meta.ip_address,
            &meta.user_agent,
            AuditOutcome::Failure,
            Some("server.login_log.password_expired"),
        )
        .await
        {
            foims_common::log_warn!("log.login.record_failed", error = e);
        }
        return Err(AppError::Unauthorized(msg("server.auth.password_expired")));
    }

    let jwt_utils = &state.jwt_utils();
    let device_fingerprint =
        JwtUtils::generate_device_fingerprint(&meta.user_agent, &meta.ip_address);
    let remember_me = RememberMe::from_request(req.remember_me);
    let login_tokens = generate_login_tokens(
        &conn,
        jwt_utils,
        crate::jwt::TokenSubject {
            id: &id,
            username: &username,
            role: &role,
            security_version,
        },
        &device_fingerprint,
        &meta.ip_address,
        remember_me,
    )
    .await?;

    let user = User {
        id,
        username,
        email,
        phone,
        role,
        enabled,
        // 登录响应不回传有效期，0 占位
        password_expiry_days: 0,
        two_factor_enabled,
        two_factor_verified: true,
        created_at,
        updated_at,
    };

    if let Err(e) = log_login(
        &conn,
        &user.username,
        &meta.ip_address,
        &meta.user_agent,
        AuditOutcome::Success,
        None,
    )
    .await
    {
        foims_common::log_warn!("log.login.record_failed", error = e);
    }
    // 成功后清除本次使用的原始输入键与 DB 用户名键两个维度的失败记录
    crate::app_fail2ban::record_login_success(client_ip, &login_identifier);
    crate::app_fail2ban::record_login_success(client_ip, &user.username);
    foims_common::log_info!("log.login.2fa_success", username = user.username);

    build_login_response(user, login_tokens, meta.cookie_security())
}
