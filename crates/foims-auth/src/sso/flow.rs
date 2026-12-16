//! OIDC 授权回调、第二因素、登录 Cookie 与认证方式查询。

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::{DateTime, Utc};
use openidconnect::core::CoreAuthenticationFlow;
use openidconnect::{
    AuthorizationCode, CsrfToken, Nonce, PkceCodeChallenge, PkceCodeVerifier, Scope,
};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::jwt::RememberMe;
use crate::login::{
    ChallengeSource, ExternalUser, TwoFactorStatus, append_cookie_to_response,
    claim_two_factor_challenge, create_auth_cookie, find_or_create_oidc_user,
    issue_external_login_tokens, issue_two_factor_challenge, peek_two_factor_challenge,
    verify_external_totp,
};
use crate::meta::RequestMeta;
use crate::provider::AuthProvider;
use foims_common::{AppError, AppJson, log_info, msg};
use foims_models::normalize_username;

use super::config::get_sso_config_from_db;
use super::oidc::{build_oidc_client, resolve_redirect_uri};
use super::{SSO_STATE_TTL, SsoPendingAuth, sso_error_redirect, sso_http_client, sso_state_store};

// 登录 / 回调

/// GET /api/auth/sso/login：发起 OIDC 授权码流程（重定向到 IdP 授权端点；
/// 未配置、停用、回调地址缺失等业务错误不返回错误状态码，统一重定向登录页
/// 并携带 sso_error，由前端翻译展示）。
pub async fn sso_login<P: AuthProvider>(State(state): State<Arc<P>>) -> Response {
    match sso_login_inner(state).await {
        Ok(response) => response,
        Err(error @ AppError::Database(_)) => error.into_response(),
        Err(error) => sso_error_redirect(error.message().key()),
    }
}

async fn sso_login_inner<P: AuthProvider>(state: Arc<P>) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let config = get_sso_config_from_db(&conn)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.sso.not_configured")))?;
    if !config.enabled {
        return Err(AppError::Forbidden(msg("server.sso.disabled")));
    }

    let redirect_uri = resolve_redirect_uri(&config)?;
    let client = build_oidc_client(&config, &redirect_uri).await?;

    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();

    let (auth_url, csrf_state, nonce) = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        // openid scope 由 crate 自动附加，此处仅补充 email/profile
        .add_scope(Scope::new("email".to_string()))
        .add_scope(Scope::new("profile".to_string()))
        .set_pkce_challenge(pkce_challenge)
        .url();

    // 保存 state → (nonce, verifier)，供回调一次性消费
    let store = sso_state_store();
    store.retain(|_, entry| entry.created.elapsed() < SSO_STATE_TTL);
    store.insert(
        csrf_state.secret().to_string(),
        SsoPendingAuth {
            nonce: nonce.secret().to_string(),
            pkce_verifier: pkce_verifier.secret().to_string(),
            created: Instant::now(),
        },
    );

    log_info!("log.sso.login_redirect", issuer = config.issuer_url);
    Ok(Redirect::to(auth_url.as_str()).into_response())
}

#[derive(Debug, Deserialize)]
pub struct SsoCallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    /// 反序列化层识别字段：GET 回调对 query 携带的 TOTP 动态码一律显式
    /// 拒绝（重定向提示改走 POST 请求体传输，见 [`sso_callback_post`]）
    totp_code: Option<String>,
}

/// POST 回调请求体：TOTP 动态码经请求体传输，不落入
/// URL query（反代日志/浏览器历史/Referer）
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SsoCallbackPostBody {
    /// 首因素成功后签发的短期一次性 challenge。
    /// 携带时不再消费 OIDC state/code，而是直接进入第二因素校验。
    #[serde(default)]
    pub challenge: Option<String>,
    /// 启用 2FA 的外部账户回调重试时携带的 TOTP 或邮箱第二因素码
    pub totp_code: Option<String>,
}

/// GET /api/auth/sso/callback：OIDC 回调（IdP 重定向回跳；换码、验 ID Token、
/// 建户后写 Cookie 并跳转 /main.html；本入口拒绝 query 中的 totp_code，
/// 动态码只收 POST 请求体——query 会落入反代日志、浏览器历史与 Referer；
/// 业务失败统一重定向登录页并携带 sso_error）。
pub async fn sso_callback<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    Query(params): Query<SsoCallbackParams>,
) -> Response {
    // TOTP 动态码不再接受 URL query 传输（会落入反代访问日志/浏览器历史/
    // Referer）：带码 GET 一律按"需要动态码"拒绝，重试改走 POST 请求体
    if params.totp_code.is_some() {
        return sso_error_redirect("server.auth.two_factor_required");
    }
    match sso_callback_inner(state, meta, params, None, None).await {
        Ok(response) => response,
        Err(error @ AppError::Database(_)) => error.into_response(),
        Err(error) => sso_error_redirect(error.message().key()),
    }
}

/// POST /api/auth/sso/callback：OIDC 回调（动态码经 JSON 请求体传输，不落入
/// URL query；code/state/error 仍取 query——IdP 的重定向固定为 GET，
/// 本入口供前端携带动态码重试；业务失败同样重定向登录页并携带 sso_error）。
pub async fn sso_callback_post<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    Query(params): Query<SsoCallbackParams>,
    AppJson(body): AppJson<SsoCallbackPostBody>,
) -> Response {
    match sso_callback_inner(state, meta, params, body.challenge, body.totp_code).await {
        Ok(response) => response,
        Err(error @ AppError::Database(_)) => error.into_response(),
        Err(error) => sso_error_redirect(error.message().key()),
    }
}

async fn sso_callback_inner<P: AuthProvider>(
    state: Arc<P>,
    meta: RequestMeta,
    params: SsoCallbackParams,
    challenge: Option<String>,
    totp_code: Option<String>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    // 已完成 OIDC 首因素的重试只携带 challenge + 第二因素码；
    // 不再读取/消费原 state 与一次性授权码。
    if let Some(challenge) = challenge.filter(|value| !value.trim().is_empty()) {
        return complete_sso_two_factor(state, meta, challenge, totp_code).await;
    }

    if let Some(error_code) = &params.error {
        foims_common::log_warn!("log.sso.provider_error", error = error_code);
        return Err(AppError::Unauthorized(msg("server.sso.provider_error")));
    }

    let config = get_sso_config_from_db(&conn)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.sso.not_configured")))?;
    if !config.enabled {
        return Err(AppError::Forbidden(msg("server.sso.disabled")));
    }

    // 一次性消费 state（不存在/过期均拒绝），防 CSRF 与重放
    let state_value = params
        .state
        .ok_or_else(|| AppError::Unauthorized(msg("server.sso.state_invalid")))?;
    let pending = sso_state_store()
        .remove(&state_value)
        .map(|(_, entry)| entry)
        .filter(|entry| entry.created.elapsed() < SSO_STATE_TTL)
        .ok_or_else(|| AppError::Unauthorized(msg("server.sso.state_invalid")))?;

    let code = params
        .code
        .ok_or_else(|| AppError::Unauthorized(msg("server.sso.code_missing")))?;

    let redirect_uri = resolve_redirect_uri(&config)?;
    let client = build_oidc_client(&config, &redirect_uri).await?;

    // 授权码 + PKCE verifier 换取令牌
    // （openidconnect 4.0 中 token 端点为可选配置，缺失时返回配置错误）
    let token_request = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|e| {
            AppError::Unauthorized(
                msg("server.sso.token_endpoint_missing").with("error", format!("{e:?}")),
            )
        })?;
    let token_response = token_request
        .set_pkce_verifier(PkceCodeVerifier::new(pending.pkce_verifier))
        .request_async(sso_http_client()?)
        .await
        .map_err(|e| {
            AppError::Unauthorized(
                msg("server.sso.exchange_failed").with("error", format!("{e:?}")),
            )
        })?;

    // 校验 ID Token：签名（JWKS）、iss、aud、exp 与 nonce
    let id_token = token_response
        .extra_fields()
        .id_token()
        .ok_or_else(|| AppError::Unauthorized(msg("server.sso.id_token_missing")))?;
    let nonce = Nonce::new(pending.nonce);
    let claims = id_token
        .claims(&client.id_token_verifier(), &nonce)
        .map_err(|e| {
            AppError::Unauthorized(
                msg("server.sso.id_token_invalid").with("error", format!("{e:?}")),
            )
        })?;

    // 声明取用户名/邮箱：preferred_username → email 本地部分 → sub
    let subject = claims.subject().to_string();
    let email = claims.email().and_then(|e| {
        let value = e.to_string();
        value.contains('@').then_some(value)
    });
    let username = normalize_username(
        &claims
            .preferred_username()
            .map(|name| name.to_string())
            .or_else(|| {
                email
                    .as_ref()
                    .and_then(|e| e.split('@').next())
                    .map(String::from)
            })
            .unwrap_or_else(|| subject.clone()),
    );

    // 以保存时规范化后的 issuer 作为命名空间；sub 单独不具备跨 IdP 唯一性。
    let issuer = config.issuer_url.trim_end_matches('/');
    let external = find_or_create_oidc_user(
        &conn,
        issuer,
        &subject,
        &username,
        email.as_deref(),
        &config.default_role,
    )
    .await?;

    // 签发前补应用层 fail2ban 双维封禁检查（与其余登录端点口径一致，
    // 唯此路径此前完全绕过封禁）。重定向流无法交互式展示图形验证码，
    // 故不强制 captcha——验证码递进兜底由密码/TOTP 登录路径承担；
    // 封禁中返回 Err 走外层统一 sso_error 跳转
    if crate::app_fail2ban::is_ip_banned(&meta.ip_address) {
        let remaining = crate::app_fail2ban::get_ban_remaining(&meta.ip_address);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }
    if crate::app_fail2ban::is_user_banned(&external.username) {
        let remaining = crate::app_fail2ban::get_user_ban_remaining(&external.username);
        return Err(AppError::Forbidden(
            msg("server.auth.ip_banned").with("seconds", remaining),
        ));
    }

    // 2FA：OIDC 首因素成功后先签发短期 challenge 并回跳登录页；后续 POST
    // 只提交 challenge + 动态码，无需也不能重用原 state/code。
    let mut two_factor = TwoFactorStatus::Pending;
    if external.two_factor_enabled {
        let Some(code) = totp_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            let challenge = issue_two_factor_challenge(external.id, ChallengeSource::Sso)?;
            return Ok(sso_two_factor_redirect(&challenge, &external.username));
        };
        let verified = verify_external_totp(&conn, &external, code).await?;
        if !verified {
            record_sso_two_factor_failure(&conn, &meta, &external.username).await;
            return Err(AppError::Unauthorized(msg("server.auth.code_invalid")));
        }
        two_factor = TwoFactorStatus::Verified;
    }

    let login_tokens =
        issue_external_login_tokens(&state, &meta, &external, RememberMe::Enabled, two_factor)
            .await?;
    let mut redirect = Redirect::to("/main.html").into_response();
    let security = meta.cookie_security();
    let access_cookie = create_auth_cookie(
        "access_token",
        &login_tokens.access_token,
        login_tokens.access_token_expiry as i64,
        security,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &login_tokens.refresh_token,
        login_tokens.refresh_token_expiry as i64,
        security,
    );
    append_cookie_to_response(&mut redirect, &access_cookie)?;
    append_cookie_to_response(&mut redirect, &refresh_cookie)?;

    Ok(redirect)
}

/// 首因素成功但需要第二因素：challenge 与用户名经 URL query 回传登录页，
/// 动态码本身永不进入 URL。前端随后以 JSON POST 提交 challenge + 验证码。
fn sso_two_factor_redirect(challenge: &str, username: &str) -> Response {
    let challenge = encode_query_component(challenge);
    let username = encode_query_component(username);
    Redirect::to(&format!(
        "/index.html#sso_challenge={challenge}&sso_username={username}"
    ))
    .into_response()
}

/// application/x-www-form-urlencoded 之外的字符统一百分号编码；
/// challenge 本身为十六进制，此函数主要保证任意用户名不会破坏 Location。
fn encode_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// SSO 第二因素：只接受 SSO 来源 challenge，原子认领后重查当前用户状态，
/// 并校验 TOTP 或已签发的邮箱第二因素码；challenge 不绕过第二因素。
async fn complete_sso_two_factor<P: AuthProvider>(
    state: Arc<P>,
    meta: RequestMeta,
    challenge: String,
    totp_code: Option<String>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let challenge_lease = load_sso_challenge_user(&conn, &challenge).await?;
    let Some(external) = challenge_lease else {
        crate::login::record_failed_login(
            &conn,
            &meta.ip_address,
            &meta.user_agent,
            "sso-challenge",
            "sso-challenge",
            "server.login_log.invalid_2fa_code",
        )
        .await;
        return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
    };

    if crate::app_fail2ban::is_ip_banned(&meta.ip_address)
        || crate::app_fail2ban::is_user_banned(&external.username)
    {
        return Err(AppError::Forbidden(msg("server.auth.ip_banned")));
    }
    if !external.enabled {
        return Err(AppError::Unauthorized(msg("server.auth.account_disabled")));
    }
    if !external.two_factor_enabled {
        return Err(AppError::Validation(msg("server.auth.2fa_not_enabled")));
    }

    let code = totp_code
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::Validation(msg("server.auth.two_factor_required")))?;

    let verified = verify_sso_second_factor(&conn, &external, code).await?;
    if !verified {
        record_sso_two_factor_failure(&conn, &meta, &external.username).await;
        return Err(AppError::Unauthorized(msg("server.auth.code_invalid")));
    }

    // 第二因素成功后才删除 challenge；原子消费也阻止两个并发成功请求重放。
    if claim_two_factor_challenge(&challenge, Some(external.id), &[ChallengeSource::Sso]).is_none()
    {
        record_sso_two_factor_failure(&conn, &meta, &external.username).await;
        return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
    }

    let login_tokens = issue_external_login_tokens(
        &state,
        &meta,
        &external,
        RememberMe::Enabled,
        TwoFactorStatus::Verified,
    )
    .await?;
    let mut redirect = Redirect::to("/main.html").into_response();
    append_auth_cookies(&meta, &login_tokens, &mut redirect)?;
    Ok(redirect)
}

/// SSO 第二因素失败统一记录 fail2ban 与登录审计，避免各分支重复拼接参数。
async fn record_sso_two_factor_failure(conn: &PgPool, meta: &RequestMeta, username: &str) {
    crate::login::record_failed_login(
        conn,
        &meta.ip_address,
        &meta.user_agent,
        username,
        username,
        "server.login_log.invalid_2fa_code",
    )
    .await;
}

/// SSO 第二因素优先消费邮箱码，未命中时再校验 TOTP；两者都必须以当前
/// 账户的 two_factor_enabled 为前提，challenge 本身不授予登录态。
async fn verify_sso_second_factor(
    conn: &PgPool,
    external: &ExternalUser,
    code: &str,
) -> Result<bool, AppError> {
    let email_row: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT two_factor_email_code, two_factor_email_code_expiry FROM users WHERE id = $1",
    )
    .bind(external.id)
    .fetch_optional(conn)
    .await?;
    if let Some((Some(stored), Some(expiry))) = email_row
        && expiry > Utc::now()
        && foims_common::crypto::constant_time_eq(stored.trim(), code)
    {
        let consumed = sqlx::query(
            "UPDATE users SET two_factor_email_code = NULL, two_factor_email_code_expiry = NULL \
             WHERE id = $1 AND BTRIM(two_factor_email_code) = $2 \
             AND two_factor_email_code_expiry > NOW()",
        )
        .bind(external.id)
        .bind(stored.trim())
        .execute(conn)
        .await?;
        if consumed.rows_affected() > 0 {
            return Ok(true);
        }
    }
    verify_external_totp(conn, external, code).await
}

/// 按 challenge 绑定的用户 id 重查账户，并要求认证方式仍为 sso。
/// 校验阶段只 peek，第二因素成功后才由调用方原子消费；UUID 来自服务端
/// challenge 记录，不接受客户端指定用户。
async fn load_sso_challenge_user(
    conn: &PgPool,
    challenge: &str,
) -> Result<Option<ExternalUser>, AppError> {
    let Some(lease) = peek_two_factor_challenge(challenge, None, &[ChallengeSource::Sso]) else {
        return Ok(None);
    };
    let row = sqlx::query_as::<
        sqlx::Postgres,
        (
            Uuid,
            String,
            String,
            Option<String>,
            String,
            bool,
            bool,
            String,
            i64,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, email, phone, role, enabled, two_factor_enabled, auth_provider, security_version, created_at, updated_at \
         FROM users WHERE id = $1",
    )
    .bind(lease)
    .fetch_optional(conn)
    .await?;
    let Some((
        id,
        username,
        email,
        phone,
        role,
        enabled,
        two_factor_enabled,
        auth_provider,
        security_version,
        created_at,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    if auth_provider != "sso" {
        return Ok(None);
    }
    Ok(Some(ExternalUser {
        id,
        username,
        email,
        phone,
        role,
        enabled,
        security_version,
        two_factor_enabled,
        created_at,
        updated_at,
    }))
}

fn append_auth_cookies(
    meta: &RequestMeta,
    tokens: &crate::login::LoginTokens,
    response: &mut Response,
) -> Result<(), AppError> {
    let security = meta.cookie_security();
    let access_cookie = create_auth_cookie(
        "access_token",
        &tokens.access_token,
        tokens.access_token_expiry as i64,
        security,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &tokens.refresh_token,
        tokens.refresh_token_expiry as i64,
        security,
    );
    append_cookie_to_response(response, &access_cookie)?;
    append_cookie_to_response(response, &refresh_cookie)
}

// 认证方式查询

/// GET /api/auth/methods：公开认证方式开关（登录页据此显示/隐藏 LDAP 与 SSO
/// 标签；邮箱登录依赖 SMTP，未完整配置时入口静默隐藏，避免触发必然失败的
/// 发码请求）。
pub async fn get_auth_methods<P: AuthProvider>(
    State(state): State<Arc<P>>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let ldap_enabled = get_config_enabled(&conn, "ldap").await?;
    let sso_enabled = get_config_enabled(&conn, "sso").await?;
    let email_enabled = foims_notify::smtp::smtp_configured(&conn).await;

    Ok(foims_common::ok_json(
        serde_json::json!({
            "password": true,
            "email": email_enabled,
            "ldap": ldap_enabled,
            "sso": sso_enabled,
        }),
        "server.common.success",
    ))
}

/// 读取指定 config_type 的 enabled 开关（复用 LDAP/SSO 的存储格式）。
/// 无记录按关闭处理，数据库故障不能伪装成“未启用”。
async fn get_config_enabled(pool: &PgPool, config_type: &str) -> Result<bool, AppError> {
    let value = sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = $1 AND key = 'enabled'",
    )
    .bind(config_type)
    .fetch_optional(pool)
    .await?;
    Ok(value.is_some_and(|value| value == "true"))
}
