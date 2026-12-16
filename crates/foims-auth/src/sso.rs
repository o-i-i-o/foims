//! SSO 外部认证：OIDC 授权码流程、第二因素与配置管理。
//!
//! 配置存于 `system_configs`（config_type='sso'，client_secret 加密存储）；
//! state/nonce/PKCE 仅保存在进程内并在回调时一次性消费。

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::response::{IntoResponse, Redirect, Response};
use dashmap::DashMap;
use openidconnect::core::CoreProviderMetadata;
use openidconnect::reqwest;

use foims_common::{AppError, msg};

mod config;
mod flow;
mod oidc;
#[cfg(test)]
mod tests;

pub use config::{
    SsoConfig, SsoConfigResponse, UpdateSsoConfigRequest, get_sso_config, get_sso_config_from_db,
    save_sso_config_to_db, test_sso_connection, update_sso_config,
};
pub use flow::{
    SsoCallbackParams, SsoCallbackPostBody, get_auth_methods, sso_callback, sso_callback_post,
    sso_login,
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

/// OIDC 出站请求共享 HTTP 客户端；禁止跟随重定向并设置固定超时。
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

/// 业务失败统一重定向登录页并携带错误 key，由前端翻译展示。
fn sso_error_redirect(error_key: &str) -> Response {
    Redirect::to(&format!("/index.html?sso_error={error_key}")).into_response()
}
