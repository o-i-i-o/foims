//! 两步验证（TOTP 动态码）：初始化/启用/停用、动态码登录与重放防护。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use bcrypt::verify;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;
use validator::Validate;

use crate::jwt::JwtUtils;
use crate::meta::RequestMeta;
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::crypto::{constant_time_eq, decrypt_password_async, encrypt_password_async};
use foims_common::msg;
use foims_models::{
    SendTwoFactorCodeRequest, TwoFactorLoginRequest, User, normalize_email, normalize_username,
};
use totp_rs::{Algorithm, Builder, Secret};

use super::email_code::enforce_email_send_limit;
use super::{
    ChallengeSource, ExternalUser, build_login_response, challenge, dummy_bcrypt_verify,
    generate_login_tokens, generate_six_digit_code, log_login, record_failed_login,
};

/// TOTP 已用码存储：保留每个用户最近 N 个已用码。
/// 仅记录最后 1 个码时，skew=1 窗口允许的相邻窗口历史码可重放（A-6）；
/// 保留 3 个覆盖 ±1 个 30s 窗口的全部合法码。
type TotpReplayStore =
    std::sync::Mutex<std::collections::HashMap<Uuid, Vec<(String, std::time::Instant)>>>;
static TOTP_REPLAY_STORE: std::sync::OnceLock<TotpReplayStore> = std::sync::OnceLock::new();

/// 每用户保留的已用码数量（覆盖 skew=1 的相邻窗口）
const TOTP_REPLAY_KEEP: usize = 3;

const TOTP_REPLAY_TTL: std::time::Duration = std::time::Duration::from_secs(120);

fn totp_replay_store() -> &'static TotpReplayStore {
    TOTP_REPLAY_STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn uid() -> Uuid {
        Uuid::new_v4()
    }

    #[test]
    fn 错误_totp_后_challenge_可重试且成功消费后不可重放() {
        let user_id = uid();
        let sources = [ChallengeSource::EmailCode];
        let token = challenge::issue(user_id, ChallengeSource::EmailCode)
            .unwrap_or_else(|| panic!("测试 challenge 应签发成功"));

        let secret = Secret::from([7u8; 32]);
        let totp = Builder::new()
            .with_algorithm(Algorithm::SHA1)
            .with_digits(6)
            .with_skew(1)
            .with_step_duration(30)
            .with_secret(secret)
            .build()
            .unwrap_or_else(|error| panic!("测试 TOTP 应构建成功: {error}"));
        let valid_code = totp.generate_current().to_string();
        let wrong_code = if valid_code == "000000" {
            "000001"
        } else {
            "000000"
        };
        assert_ne!(wrong_code, valid_code);
        assert!(totp.check_current(wrong_code).is_none());

        // 与 handler 相同：第二因素失败只回滚 TOTP 占位，不消费 challenge。
        release_totp_code(user_id, wrong_code);
        assert_eq!(
            challenge::peek(&token, Some(user_id), &sources),
            Some(user_id)
        );

        // 第二因素成功后才原子消费；同一 challenge 不能再次使用。
        assert!(totp.check_current(&valid_code).is_some());
        assert_eq!(
            challenge::claim(&token, Some(user_id), &sources),
            Some(user_id)
        );
        assert!(challenge::peek(&token, Some(user_id), &sources).is_none());
        assert!(challenge::claim(&token, Some(user_id), &sources).is_none());
    }

    #[test]
    fn 首次占位成功且同窗口重复占位判定为重放() {
        let id = uid();
        assert!(claim_totp_code(id, "111111"));
        // 同一 TTL 窗口内重复使用同一码：判定为重放，拒绝
        assert!(!claim_totp_code(id, "111111"));
    }

    #[test]
    fn 不同码互不影响() {
        let id = uid();
        assert!(claim_totp_code(id, "111111"));
        assert!(claim_totp_code(id, "222222"));
        assert!(claim_totp_code(id, "333333"));
    }

    #[test]
    fn 校验失败回滚后同码可重新占位() {
        let id = uid();
        assert!(claim_totp_code(id, "999999"));
        release_totp_code(id, "999999");
        assert!(claim_totp_code(id, "999999"));
    }

    #[test]
    fn 超出保留上限后最旧码被驱逐可重新占位() {
        let id = uid();
        for code in ["1", "2", "3"] {
            assert!(claim_totp_code(id, code));
        }
        // 第 4 个码挤占，触发 drain 移除最旧的 "1"
        assert!(claim_totp_code(id, "4"));
        // "1" 已不在窗口内，重新占位应成功
        assert!(claim_totp_code(id, "1"));
    }

    #[test]
    fn 用户之间重放记录相互隔离() {
        let a = uid();
        let b = uid();
        assert!(claim_totp_code(a, "555555"));
        // 另一用户的同码不受 a 的占位影响
        assert!(claim_totp_code(b, "555555"));
    }
}

/// 原子占位一个 TOTP 码：未被使用则登记并返回 true，TTL 内已使用则返回 false。
/// 「先占位、后校验、失败回滚」替代旧的「检查→异步校验→记录」三步，
/// 消除并发请求携带同一验证码时同时通过重放检查的竞态窗口。
fn claim_totp_code(user_id: Uuid, code: &str) -> bool {
    let store = totp_replay_store();
    let mut map = store.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.entry(user_id).or_default();
    // 先按 TTL 清理过期项，再查重与登记
    entry.retain(|(_, used_at)| used_at.elapsed() < TOTP_REPLAY_TTL);
    if entry.iter().any(|(used_code, _)| used_code == code) {
        return false;
    }
    entry.push((code.to_string(), std::time::Instant::now()));
    if entry.len() > TOTP_REPLAY_KEEP {
        let drop_count = entry.len() - TOTP_REPLAY_KEEP;
        entry.drain(0..drop_count);
    }
    true
}

/// 回滚占位：TOTP 校验失败时释放该码，避免占位语义误伤用户的合法重试
fn release_totp_code(user_id: Uuid, code: &str) {
    let store = totp_replay_store();
    let mut map = store.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&user_id) {
        entry.retain(|(used_code, _)| used_code != code);
    }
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
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, password_hash, email, phone, role, enabled, two_factor_enabled, two_factor_secret, two_factor_email_code, two_factor_email_code_expiry, created_at, updated_at FROM users WHERE lower(username) = $1 OR lower(email) = $2",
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
                    false,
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
                        false,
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
                    false,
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
            false,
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
    let remember_me = req.remember_me.unwrap_or(false);
    let login_tokens = generate_login_tokens(
        jwt_utils,
        &id,
        &username,
        &role,
        &device_fingerprint,
        &meta.ip_address,
        remember_me,
    )?;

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
        true,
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

    build_login_response(user, login_tokens, meta.is_secure)
}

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

/// POST /api/two-factor/init：初始化 TOTP（需登录；为他人初始化仅超管可用，
/// 否则 403；目标不存在 404；已启用 2FA 转 409；返回 otpauth_url、二维码与
/// Base32 密钥，密钥加密落库，此时尚未启用）。
pub async fn init_two_factor<P: AuthProvider>(
    State(state): State<Arc<P>>,
    auth: crate::extractor::AuthUser,
    AppJson(req): AppJson<TwoFactorInitRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.validate()?;

    let target_user_id = if let Some(user_id) = req.user_id {
        if auth.sub != user_id.to_string() && auth.role != "admin" {
            return Err(AppError::Forbidden(msg("server.auth.2fa_admin_only_init")));
        }
        user_id
    } else {
        Uuid::parse_str(&auth.sub).map_err(|e| {
            AppError::Validation(msg("server.common.user_id_invalid").with("error", e))
        })?
    };

    let target_username: String =
        match sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(&conn)
            .await?
        {
            Some(name) => name,
            None => {
                return Err(AppError::NotFound(msg("server.user.not_found")));
            }
        };

    let two_factor_enabled: bool =
        sqlx::query_scalar("SELECT two_factor_enabled FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_one(&conn)
            .await?;
    if two_factor_enabled {
        return Err(AppError::Conflict(msg("server.auth.2fa_already_enabled")));
    }

    let secret_bytes: Vec<u8> = {
        use rand::Rng;
        let mut bytes = vec![0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        bytes
    };
    let secret = Secret::from(secret_bytes);
    let secret_base32 = secret.to_base32();

    let totp = Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_issuer(Some("FOIMS"))
        .with_account_name(target_username.clone())
        .build()
        .map_err(|e| {
            AppError::Internal(msg("server.auth.totp_generate_failed").with("error", e))
        })?;

    let encrypted_secret = encrypt_password_async(secret_base32.clone()).await?;
    sqlx::query("UPDATE users SET two_factor_secret = $1 WHERE id = $2")
        .bind(&encrypted_secret)
        .bind(target_user_id)
        .execute(&conn)
        .await?;

    let otpauth_url = totp
        .to_url()
        .map_err(|e| AppError::Internal(msg("server.auth.otpauth_url_failed").with("error", e)))?;
    let totp_for_qr = totp;
    let qr_code_base64 =
        tokio::task::spawn_blocking(move || totp_for_qr.to_qr_base64().map_err(|e| e.to_string()))
            .await
            .map_err(|e| {
                AppError::Internal(msg("server.auth.qr_generate_task_failed").with("error", e))
            })?
            .map_err(|e| {
                AppError::Internal(msg("server.auth.qr_generate_failed").with("error", e))
            })?;

    Ok(foims_common::ok_json(
        serde_json::json!({
            "otpauth_url": otpauth_url,
            "qr_code_base64": qr_code_base64,
            "secret": secret_base32,
        }),
        "server.auth.2fa_init_success",
    ))
}

/// POST /api/two-factor/enable：启用 TOTP（需登录；为他人启用仅超管，否则
/// 403；未初始化或密钥格式无效 400；动态码错误或重放 400；校验通过后置
/// two_factor_enabled）。
pub async fn enable_two_factor<P: AuthProvider>(
    State(state): State<Arc<P>>,
    auth: crate::extractor::AuthUser,
    AppJson(req): AppJson<TwoFactorEnableRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.validate()?;

    let target_user_id = if let Some(user_id) = req.user_id {
        if auth.sub != user_id.to_string() && auth.role != "admin" {
            return Err(AppError::Forbidden(msg(
                "server.auth.2fa_admin_only_enable",
            )));
        }
        user_id
    } else {
        Uuid::parse_str(&auth.sub).map_err(|e| {
            AppError::Validation(msg("server.common.user_id_invalid").with("error", e))
        })?
    };

    let secret: Option<String> =
        match sqlx::query_scalar("SELECT two_factor_secret FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(&conn)
            .await?
        {
            Some(s) => s,
            None => {
                return Err(AppError::Validation(msg("server.auth.2fa_not_initialized")));
            }
        };

    let Some(encrypted_secret) = secret else {
        return Err(AppError::Validation(msg("server.auth.2fa_not_initialized")));
    };

    let secret = decrypt_password_async(encrypted_secret)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.auth.2fa_secret_decrypt_failed").with("error", e))
        })?;

    let target_username: String =
        match sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(&conn)
            .await?
        {
            Some(name) => name,
            None => {
                return Err(AppError::NotFound(msg("server.user.not_found")));
            }
        };

    let secret = Secret::try_from_base32(&secret)
        .map_err(|_| AppError::Validation(msg("server.auth.2fa_secret_format_invalid")))?;

    let totp = Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_issuer(Some("FOIMS"))
        .with_account_name(target_username)
        .build()
        .map_err(|e| AppError::Internal(msg("server.auth.totp_create_failed").with("error", e)))?;

    let code = req.code;
    // 原子占位后再校验，失败回滚，见 claim_totp_code 注释
    if !claim_totp_code(target_user_id, &code) {
        return Err(AppError::Validation(msg("server.auth.2fa_code_reused")));
    }
    let code_for_check = code.clone();
    let valid = tokio::task::spawn_blocking(move || totp.check_current(&code_for_check).is_some())
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.auth.2fa_verify_task_failed").with("error", e))
        })?;
    if !valid {
        release_totp_code(target_user_id, &code);
        return Err(AppError::Validation(msg("server.auth.code_wrong")));
    }

    sqlx::query(
        "UPDATE users SET two_factor_enabled = true, two_factor_verified = true WHERE id = $1",
    )
    .bind(target_user_id)
    .execute(&conn)
    .await?;

    Ok(foims_common::ok_json((), "server.auth.2fa_enabled"))
}

/// POST /api/two-factor/disable：停用 TOTP（需登录；为他人停用仅超管，否则
/// 403；未启用、动态码错误或重放 400；停用后清除密钥）。
pub async fn disable_two_factor<P: AuthProvider>(
    State(state): State<Arc<P>>,
    auth: crate::extractor::AuthUser,
    AppJson(req): AppJson<TwoFactorDisableRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.validate()?;

    let target_user_id = if let Some(user_id) = req.user_id {
        if auth.sub != user_id.to_string() && auth.role != "admin" {
            return Err(AppError::Forbidden(msg(
                "server.auth.2fa_admin_only_disable",
            )));
        }
        user_id
    } else {
        Uuid::parse_str(&auth.sub).map_err(|e| {
            AppError::Validation(msg("server.common.user_id_invalid").with("error", e))
        })?
    };

    let (secret, two_factor_enabled): (Option<String>, bool) =
        sqlx::query_as("SELECT two_factor_secret, two_factor_enabled FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_one(&conn)
            .await?;

    if !two_factor_enabled {
        return Err(AppError::Validation(msg("server.auth.2fa_not_enabled")));
    }

    let target_username: String =
        match sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
            .bind(target_user_id)
            .fetch_optional(&conn)
            .await?
        {
            Some(name) => name,
            None => {
                return Err(AppError::NotFound(msg("server.user.not_found")));
            }
        };

    let mut verified = false;

    if let Some(encrypted_secret) = secret {
        let secret = decrypt_password_async(encrypted_secret)
            .await
            .map_err(|e| {
                AppError::Internal(msg("server.auth.2fa_secret_decrypt_failed").with("error", e))
            })?;
        let secret = Secret::try_from_base32(&secret).map_err(|e| {
            AppError::Validation(msg("server.auth.2fa_secret_format_invalid").with("error", e))
        })?;
        let totp = Builder::new()
            .with_algorithm(Algorithm::SHA1)
            .with_digits(6)
            .with_skew(1)
            .with_step_duration(30)
            .with_secret(secret)
            .with_issuer(Some("FOIMS"))
            .with_account_name(target_username)
            .build()
            .map_err(|e| {
                AppError::Internal(msg("server.auth.2fa_secret_too_short").with("error", e))
            })?;
        let code = req.code;
        // 原子占位后再校验，失败回滚，见 claim_totp_code 注释
        if !claim_totp_code(target_user_id, &code) {
            return Err(AppError::Validation(msg("server.auth.2fa_code_reused")));
        }
        let code_for_check = code.clone();
        let valid =
            tokio::task::spawn_blocking(move || totp.check_current(&code_for_check).is_some())
                .await
                .map_err(|e| {
                    AppError::Internal(msg("server.auth.2fa_verify_task_failed").with("error", e))
                })?;
        if valid {
            verified = true;
        } else {
            release_totp_code(target_user_id, &code);
        }
    }

    if !verified {
        return Err(AppError::Validation(msg("server.auth.code_wrong")));
    }

    sqlx::query(
        "UPDATE users SET two_factor_enabled = false, two_factor_secret = NULL, two_factor_verified = false WHERE id = $1"
    )
    .bind(target_user_id)
    .execute(&conn)
    .await?;

    Ok(foims_common::ok_json((), "server.auth.2fa_disabled"))
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TwoFactorInitRequest {
    pub user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TwoFactorEnableRequest {
    #[validate(length(min = 6, max = 6, message = "server.auth.validation.code_length"))]
    pub code: String,
    pub user_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TwoFactorDisableRequest {
    #[validate(length(min = 6, max = 6, message = "server.auth.validation.code_length"))]
    pub code: String,
    pub user_id: Option<Uuid>,
}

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
