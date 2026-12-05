//! SSO 外部认证：OIDC（OpenID Connect）授权码模式。
//!
//! 流程（符合 OIDC Core 1.0 / OAuth 2.1 最佳实践）：
//! 1. `GET /api/auth/sso/login`：通过 Issuer 发现文档
//!    （`/.well-known/openid-configuration`）构建客户端，生成
//!    state（CSRF 防护）、nonce（重放防护）与 PKCE S256 挑战码，
//!    302 跳转 IdP 授权端点；state→(nonce, verifier) 存于内存（10 分钟）。
//! 2. `GET /api/auth/sso/callback`：一次性消费 state，以授权码 +
//!    PKCE verifier 换取令牌，校验 ID Token 签名/iss/aud/exp/nonce，
//!    按声明查找或自动建户（auth_provider='sso'），签发本系统 Cookie
//!    并跳转前端。
//!
//! 配置存于 `system_configs`（config_type='sso'，client_secret 加密存储）。

use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use validator::Validate;

use crate::login::{
    ChallengeSource, ExternalUser, append_cookie_to_response, claim_two_factor_challenge,
    create_auth_cookie, find_or_create_external_user, issue_external_login_tokens,
    issue_two_factor_challenge, peek_two_factor_challenge, verify_external_totp,
};
use crate::meta::RequestMeta;
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::crypto::{decrypt_password_async, encrypt_password_async};
use foims_common::{log_info, msg};
use foims_models::normalize_username;
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::reqwest;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
};

const SSO_STATE_TTL: Duration = Duration::from_secs(600);
const SSO_METADATA_TTL: Duration = Duration::from_secs(3600);

struct SsoPendingAuth {
    nonce: String,
    pkce_verifier: String,
    created: Instant,
}

type SsoStateStore = DashMap<String, SsoPendingAuth>;
static SSO_STATE_STORE: OnceLock<SsoStateStore> = OnceLock::new();

fn sso_state_store() -> &'static SsoStateStore {
    SSO_STATE_STORE.get_or_init(DashMap::new)
}

struct CachedMetadata {
    metadata: CoreProviderMetadata,
    fetched: Instant,
}

type MetadataCache = DashMap<String, CachedMetadata>;
static SSO_METADATA_CACHE: OnceLock<MetadataCache> = OnceLock::new();

fn metadata_cache() -> &'static MetadataCache {
    SSO_METADATA_CACHE.get_or_init(DashMap::new)
}

static SSO_HTTP_CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();

/// OIDC 出站请求共享 HTTP 客户端（openidconnect 4.0 起由调用方持有）。
///
/// 禁止跟随重定向（防 SSRF），并设置固定超时；构建失败时返回错误
/// 而非 panic（遵循项目禁用 unwrap 的规范）。
fn sso_http_client() -> Result<&'static reqwest::Client, AppError> {
    SSO_HTTP_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| AppError::Internal(msg("server.sso.http_client_failed")))
}

// 配置模型

/// SSO（OIDC）配置（`client_secret` 内存中为明文，落库前加密）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SsoConfig {
    pub enabled: bool,
    /// IdP 签发者地址，如 https://sso.example.com（不含 /.well-known 路径）
    pub issuer_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// 回调地址（必填的绝对 URL，如 https://foims.example.com/api/auth/sso/callback）；
    /// 留空时 SSO 登录返回明确配置错误（不基于请求 Host 推导）
    pub redirect_uri: String,
    /// 首次登录自动建户的默认角色（admin/user）
    pub default_role: String,
}

impl Default for SsoConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            issuer_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            default_role: "user".to_string(),
        }
    }
}

/// 读取 SSO 配置；无有效配置时返回 None，数据库或解密故障向上传播。
pub async fn get_sso_config_from_db(pool: &PgPool) -> Result<Option<SsoConfig>, AppError> {
    let rows =
        sqlx::query("SELECT key, value FROM system_configs WHERE config_type = 'sso' ORDER BY key")
            .fetch_all(pool)
            .await?;

    let mut config = SsoConfig::default();
    let mut found = false;
    for row in rows {
        let key: String = row.get("key");
        let value: Option<String> = row.get("value");
        let Some(value) = value else { continue };
        found = true;
        match key.as_str() {
            "enabled" => config.enabled = value == "true",
            "issuer_url" => config.issuer_url = value,
            "client_id" => config.client_id = value,
            "client_secret" => {
                // 解密失败直接报错，避免以空 secret 与 IdP 交互掩盖配置故障。
                config.client_secret = decrypt_password_async(value).await.map_err(|e| {
                    AppError::Internal(msg("server.common.decrypt_failed").with("error", e))
                })?;
            }
            "redirect_uri" => config.redirect_uri = value,
            "default_role" => config.default_role = value,
            _ => {}
        }
    }

    if found && !config.issuer_url.is_empty() && !config.client_id.is_empty() {
        Ok(Some(config))
    } else {
        Ok(None)
    }
}

/// 保存 SSO 配置（client_secret 加密后逐 key 写入）。
pub async fn save_sso_config_to_db(pool: &PgPool, config: &SsoConfig) -> Result<(), AppError> {
    let mut tx = pool.begin().await?;

    let encrypted = encrypt_password_async(config.client_secret.clone())
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.sso.secret_encrypt_failed").with("error", e))
        })?;

    let entries = [
        ("enabled", config.enabled.to_string()),
        ("issuer_url", config.issuer_url.clone()),
        ("client_id", config.client_id.clone()),
        ("client_secret", encrypted),
        ("redirect_uri", config.redirect_uri.clone()),
        ("default_role", config.default_role.clone()),
    ];

    for (key, value) in entries {
        sqlx::query(
            "INSERT INTO system_configs (config_type, key, value)
                     VALUES ('sso', $1, $2)
                     ON CONFLICT (config_type, key)
                     DO UPDATE SET value = $2, updated_at = NOW()",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

// OIDC 客户端构建

/// 解析回调地址：仅使用显式配置的 redirect_uri。
///
/// 不做任何基于请求 Host / X-Forwarded-Proto 的推导：Host 头是客户端可控
/// 输入，推导出的回调地址会放大 Host 头注入面（缓存污染/密码重置类问题）。
/// 未配置时返回明确的配置错误。
fn resolve_redirect_uri(config: &SsoConfig) -> Result<String, AppError> {
    let uri = config.redirect_uri.trim();
    if uri.is_empty() {
        return Err(AppError::Validation(msg(
            "server.sso.redirect_uri_not_configured",
        )));
    }
    Ok(uri.to_string())
}

/// issuer_url scheme 校验：必须为 https，仅回环地址（localhost/127.0.0.0/8/::1）
/// 豁免允许 http（本地测试场景）。
/// http 配置下 OIDC 发现文档与 JWKS 经明文获取，中间人可替换签名密钥
/// 实现完整认证绕过，故非回环 http 一律拒绝。
fn validate_issuer_scheme(issuer_url: &str) -> Result<(), AppError> {
    fn is_loopback_host(host: &str) -> bool {
        let host = host.trim();
        if host == "localhost" {
            return true;
        }
        if let Some(rest) = host.strip_prefix('[') {
            // IPv6 字面量：[::1]:8080
            let v6 = rest.split(']').next().unwrap_or("");
            return v6
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        }
        host.split(':')
            .next()
            .unwrap_or("")
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    }

    if let Some(rest) = issuer_url.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !authority.is_empty() {
            return Ok(());
        }
    }
    if let Some(rest) = issuer_url.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if is_loopback_host(authority) {
            return Ok(());
        }
    }
    Err(AppError::Validation(msg(
        "server.sso.validation.issuer_https_required",
    )))
}

/// 发现文档获取（带 1 小时缓存）。
async fn discover_metadata(issuer_url: &str) -> Result<CoreProviderMetadata, AppError> {
    // 双保险：保存时已校验 scheme，此处拦截存量 http 配置（非回环）
    validate_issuer_scheme(issuer_url)?;

    if let Some(entry) = metadata_cache().get(issuer_url)
        && entry.fetched.elapsed() < SSO_METADATA_TTL
    {
        return Ok(entry.metadata.clone());
    }

    let issuer = IssuerUrl::new(issuer_url.to_string())
        .map_err(|e| AppError::Validation(msg("server.sso.issuer_invalid").with("error", e)))?;
    let metadata = CoreProviderMetadata::discover_async(issuer, sso_http_client()?)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.sso.discovery_failed").with("error", format!("{e:?}")))
        })?;

    metadata_cache().insert(
        issuer_url.to_string(),
        CachedMetadata {
            metadata: metadata.clone(),
            fetched: Instant::now(),
        },
    );
    Ok(metadata)
}

/// 构建已设置回调地址的 OIDC 客户端。
///
/// 返回类型携带端点状态标记：授权端点必已就绪（`EndpointSet`），
/// token/userinfo 端点取决于发现文档是否提供（`EndpointMaybeSet`）。
async fn build_oidc_client(
    config: &SsoConfig,
    redirect_uri: &str,
) -> Result<
    CoreClient<
        EndpointSet,
        EndpointNotSet,
        EndpointNotSet,
        EndpointNotSet,
        EndpointMaybeSet,
        EndpointMaybeSet,
    >,
    AppError,
> {
    let metadata = discover_metadata(&config.issuer_url).await?;
    let client = CoreClient::from_provider_metadata(
        metadata,
        ClientId::new(config.client_id.clone()),
        Some(ClientSecret::new(config.client_secret.clone())),
    )
    .set_redirect_uri(RedirectUrl::new(redirect_uri.to_string()).map_err(|e| {
        AppError::Validation(msg("server.sso.redirect_uri_invalid").with("error", e))
    })?);
    Ok(client)
}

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
        .set_pkce_verifier(PkceCodeVerifier::new(pending.pkce_verifier.clone()))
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
        .ok_or_else(|| AppError::Unauthorized(msg("server.sso.id_token_missing")))?
        .clone();
    let nonce = Nonce::new(pending.nonce.clone());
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
            .unwrap_or(subject),
    );

    let external = find_or_create_external_user(
        &conn,
        "sso",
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
    let mut totp_verified = false;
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
        totp_verified = true;
    }

    let login_tokens =
        issue_external_login_tokens(&state, &meta, &external, true, totp_verified).await?;
    let mut redirect = Redirect::to("/main.html").into_response();
    let secure = meta.is_secure;
    let access_cookie = create_auth_cookie(
        "access_token",
        &login_tokens.access_token,
        login_tokens.access_token_expiry as i64,
        secure,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &login_tokens.refresh_token,
        login_tokens.refresh_token_expiry as i64,
        secure,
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

    let login_tokens = issue_external_login_tokens(&state, &meta, &external, true, true).await?;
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
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, email, phone, role, enabled, two_factor_enabled, auth_provider, created_at, updated_at \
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
    let secure = meta.is_secure;
    let access_cookie = create_auth_cookie(
        "access_token",
        &tokens.access_token,
        tokens.access_token_expiry as i64,
        secure,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &tokens.refresh_token,
        tokens.refresh_token_expiry as i64,
        secure,
    );
    append_cookie_to_response(response, &access_cookie)?;
    append_cookie_to_response(response, &refresh_cookie)
}

/// 失败时跳转登录页并携带错误 key，由前端翻译展示。
fn sso_error_redirect(error_key: &str) -> Response {
    Redirect::to(&format!("/index.html?sso_error={error_key}")).into_response()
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

// 配置管理接口

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SsoConfigResponse {
    pub enabled: bool,
    pub issuer_url: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub default_role: String,
    pub has_secret: bool,
}

/// GET /api/system/sso/config：读取 SSO 配置（登录即可读；client_secret
/// 不回传，仅以 has_secret 表示是否已配置）。
pub async fn get_sso_config<P: AuthProvider>(
    State(state): State<Arc<P>>,
    _user: crate::extractor::AuthUser,
) -> Result<Response, AppError> {
    let resp = match get_sso_config_from_db(&state.pool()?.get_conn()).await? {
        Some(config) => SsoConfigResponse {
            enabled: config.enabled,
            issuer_url: config.issuer_url,
            client_id: config.client_id,
            redirect_uri: config.redirect_uri,
            default_role: config.default_role,
            has_secret: !config.client_secret.is_empty(),
        },
        None => SsoConfigResponse {
            enabled: false,
            issuer_url: String::new(),
            client_id: String::new(),
            redirect_uri: String::new(),
            default_role: "user".to_string(),
            has_secret: false,
        },
    };

    Ok(foims_common::ok_json(resp, "server.sso.config_retrieved"))
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateSsoConfigRequest {
    pub enabled: bool,
    #[validate(url(message = "server.sso.validation.issuer_format"))]
    pub issuer_url: String,
    #[validate(length(min = 1, max = 100, message = "server.sso.validation.client_id_length"))]
    pub client_id: String,
    #[validate(length(max = 200, message = "server.sso.validation.secret_length"))]
    pub client_secret: String,
    #[validate(length(
        min = 1,
        max = 255,
        message = "server.sso.validation.redirect_uri_length"
    ))]
    pub redirect_uri: String,
    #[validate(custom(
        function = "foims_models::validate_role",
        message = "server.user.validation.role_invalid"
    ))]
    pub default_role: String,
}

/// PUT /api/system/sso/config：更新 SSO 配置（系统管理员可用；issuer 非回环
/// http 转 400；client_secret 留空表示沿用旧值，无旧配置时 404；保存后清空
/// 发现文档缓存）。
pub async fn update_sso_config<P: AuthProvider>(
    State(state): State<Arc<P>>,
    _sysadmin: crate::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateSsoConfigRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    // 非回环 http 的 issuer 会以明文获取 JWKS，保存前即拒绝
    validate_issuer_scheme(req.issuer_url.trim())?;

    let pool = &state.pool()?.get_conn();
    let client_secret = if req.client_secret.is_empty() {
        get_sso_config_from_db(pool)
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.sso.not_configured_secret")))?
            .client_secret
    } else {
        req.client_secret
    };

    // 变更签发者后旧发现文档缓存失效
    metadata_cache().clear();

    let config = SsoConfig {
        enabled: req.enabled,
        issuer_url: req.issuer_url.trim_end_matches('/').to_string(),
        client_id: req.client_id,
        client_secret,
        redirect_uri: req.redirect_uri.trim().to_string(),
        default_role: req.default_role,
    };

    save_sso_config_to_db(pool, &config).await?;

    Ok(foims_common::ok_json((), "server.sso.config_updated"))
}

/// POST /api/system/sso/test：测试已保存的 SSO 配置（系统管理员可用；未配置
/// 404；issuer 非法 400；执行 OIDC 发现文档获取，失败即返回错误）。
pub async fn test_sso_connection<P: AuthProvider>(
    State(state): State<Arc<P>>,
    _sysadmin: crate::extractor::SysAdminUser,
) -> Result<Response, AppError> {
    let config = get_sso_config_from_db(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.sso.not_configured")))?;

    let issuer = IssuerUrl::new(config.issuer_url.clone())
        .map_err(|e| AppError::Validation(msg("server.sso.issuer_invalid").with("error", e)))?;
    CoreProviderMetadata::discover_async(issuer, sso_http_client()?)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.sso.discovery_failed").with("error", format!("{e:?}")))
        })?;

    Ok(foims_common::ok_json((), "server.sso.test_success"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_https_校验通过() {
        assert!(validate_issuer_scheme("https://idp.example.com").is_ok());
        assert!(validate_issuer_scheme("https://idp.example.com/realm").is_ok());
    }

    #[test]
    fn 回环_http_豁免允许本地测试场景() {
        assert!(validate_issuer_scheme("http://localhost").is_ok());
        assert!(validate_issuer_scheme("http://127.0.0.1:8080").is_ok());
        assert!(validate_issuer_scheme("http://[::1]:8443").is_ok());
    }

    #[test]
    fn 非回环_http_拒绝防认证绕过() {
        // 非回环 http 中间人可替换签名密钥，一律拒绝
        assert!(validate_issuer_scheme("http://idp.example.com").is_err());
        assert!(validate_issuer_scheme("http://10.0.0.5").is_err());
        // 空 authority 与无 scheme 均拒绝
        assert!(validate_issuer_scheme("https://").is_err());
        assert!(validate_issuer_scheme("idp.example.com").is_err());
    }

    #[test]
    fn redirect_uri_去除空白与拒绝空值() {
        let cfg = SsoConfig {
            redirect_uri: "  https://foims.example.com/api/auth/sso/callback  ".to_string(),
            ..SsoConfig::default()
        };
        assert_eq!(
            resolve_redirect_uri(&cfg).unwrap_or_else(|e| panic!("合法 URI 应通过: {e}")),
            "https://foims.example.com/api/auth/sso/callback"
        );
        let blank = SsoConfig {
            redirect_uri: "   ".to_string(),
            ..SsoConfig::default()
        };
        assert!(resolve_redirect_uri(&blank).is_err());
    }

    #[test]
    fn 错误跳转携带_key_指向登录页() {
        use axum::http::{StatusCode, header};
        let resp = sso_error_redirect("sso_state_invalid");
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/index.html?sso_error=sso_state_invalid")
        );
    }
}
