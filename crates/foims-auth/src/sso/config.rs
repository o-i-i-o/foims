//! SSO 配置模型、加密持久化与管理接口。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use openidconnect::IssuerUrl;
use openidconnect::core::CoreProviderMetadata;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use validator::Validate;

use crate::provider::AuthProvider;
use crate::sso::{metadata_cache, sso_http_client};
use foims_common::crypto::{decrypt_password_async, encrypt_password_async};
use foims_common::{AppError, AppJson, msg};

use super::oidc::validate_issuer_scheme;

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

    let enabled = config.enabled.to_string();
    let entries = [
        ("enabled", enabled.as_str()),
        ("issuer_url", config.issuer_url.as_str()),
        ("client_id", config.client_id.as_str()),
        ("client_secret", encrypted.as_str()),
        ("redirect_uri", config.redirect_uri.as_str()),
        ("default_role", config.default_role.as_str()),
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
    #[validate(custom(
        function = "foims_common::validation::validate_external_role_not_admin",
        message = "server.user.admin_role_admin_only"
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

    let issuer = IssuerUrl::new(config.issuer_url)
        .map_err(|e| AppError::Validation(msg("server.sso.issuer_invalid").with("error", e)))?;
    CoreProviderMetadata::discover_async(issuer, sso_http_client()?)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.sso.discovery_failed").with("error", format!("{e:?}")))
        })?;

    Ok(foims_common::ok_json((), "server.sso.test_success"))
}
