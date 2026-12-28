//! OIDC Issuer 校验、发现文档缓存与客户端构建。

use std::time::Instant;

use openidconnect::core::{CoreClient, CoreProviderMetadata};
use openidconnect::{
    ClientId, ClientSecret, EndpointMaybeSet, EndpointNotSet, EndpointSet, IssuerUrl, RedirectUrl,
};

use foims_common::{AppError, msg};

use super::SsoConfig;
use super::{CachedMetadata, SSO_METADATA_TTL, metadata_cache, sso_http_client};

// OIDC 客户端构建

/// 解析回调地址：仅使用显式配置的 redirect_uri。
///
/// 不做任何基于请求 Host / X-Forwarded-Proto 的推导：Host 头是客户端可控
/// 输入，推导出的回调地址会放大 Host 头注入面（缓存污染/密码重置类问题）。
/// 未配置时返回明确的配置错误。
pub(super) fn resolve_redirect_uri(config: &SsoConfig) -> Result<String, AppError> {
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
pub(super) fn validate_issuer_scheme(issuer_url: &str) -> Result<(), AppError> {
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
pub(super) async fn discover_metadata(issuer_url: &str) -> Result<CoreProviderMetadata, AppError> {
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
pub(super) async fn build_oidc_client(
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
