//! 路由注册与公共导出。
//!
//! 权限守卫约定：仅鉴权无入参使用的 handler 使用 `_admin: AdminUser`
//! 形式的提取器参数（下划线前缀表示“仅用其副作用”），为规范允许的
//! 唯一下划线例外，见 docs/code-style.md。

mod agents;
mod data;
mod guards;
mod resources;
mod status;
mod system;

pub use status::{HealthStatus, InitStatus, get_init_status};

use std::sync::Arc;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};

use crate::app_state::AppState;
use guards::{admin_guard_middleware, charge_user_rate_limit_middleware};

use self::agents::register_agent_routes;
use self::resources::register_resource_routes;
use self::status::health_check;
use self::system::register_system_routes;

pub fn init_routes(state: Arc<AppState>) -> Router<Arc<AppState>> {
    let public_auth_routes = Router::new()
        .route(
            "/api/auth/login",
            post(foims_auth::login::login::<AppState>),
        )
        .route(
            "/api/auth/login/email",
            post(foims_auth::login::login_with_email_code::<AppState>),
        )
        .route(
            "/api/auth/login/send-code",
            post(foims_auth::login::send_login_code::<AppState>),
        )
        .route(
            "/api/auth/login/two-factor",
            post(foims_auth::login::login_with_two_factor::<AppState>),
        )
        .route(
            "/api/auth/login/send-2fa-code",
            post(foims_auth::login::send_two_factor_code::<AppState>),
        )
        .route(
            "/api/auth/login/ldap",
            post(foims_auth::ldap::login_with_ldap::<AppState>),
        )
        .route(
            "/api/auth/sso/login",
            get(foims_auth::sso::sso_login::<AppState>),
        )
        .route(
            "/api/auth/sso/callback",
            get(foims_auth::sso::sso_callback::<AppState>)
                .post(foims_auth::sso::sso_callback_post::<AppState>),
        )
        .route(
            "/api/auth/methods",
            get(foims_auth::sso::get_auth_methods::<AppState>),
        )
        .route("/api/auth/captcha", get(foims_auth::get_captcha))
        .route(
            "/api/auth/logout",
            post(foims_auth::login::logout::<AppState>),
        )
        .route(
            "/api/auth/refresh",
            post(foims_auth::login::refresh_token::<AppState>),
        )
        .route(
            "/api/auth/forgot-password",
            post(foims_auth::login::forgot_password::<AppState>),
        )
        .route(
            "/api/auth/reset-password",
            post(foims_auth::login::reset_password::<AppState>),
        );

    // 公开的站点 CA 端点：CA 证书是公开数据，登录页提供下载入口（仅 PEM）；
    // 私钥不存在任何公开通道
    let public_ca_routes = Router::new()
        .route(
            "/api/certificate/ca/info",
            get(crate::system::certificate::ca_info),
        )
        .route(
            "/api/certificate/ca/download",
            get(crate::system::certificate::ca_download),
        );

    let me_routes = Router::new()
        .route(
            "/api/auth/me",
            get(foims_auth::login::get_current_user::<AppState>),
        )
        .route(
            "/api/auth/change-password",
            post(foims_auth::login::change_password::<AppState>),
        )
        // 注册顺序即执行顺序的反序：auth_middleware 后注册居最外层，
        // 先行校验并注入 claims，随后限流补记在 claims 就绪后计数
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            charge_user_rate_limit_middleware,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            foims_auth::login::auth_middleware::<AppState>,
        ));

    let health_routes = Router::new().route("/health", get(health_check));

    let protected_api_routes = Router::new()
        .route(
            "/api/users",
            get(foims_auth::user::get_users::<AppState>)
                .post(foims_auth::user::create_user::<AppState>),
        )
        .route(
            "/api/users/{id}",
            get(foims_auth::user::get_user::<AppState>)
                .put(foims_auth::user::update_user::<AppState>)
                .delete(foims_auth::user::delete_user::<AppState>),
        )
        .route(
            "/api/two-factor/init",
            post(foims_auth::login::init_two_factor::<AppState>),
        )
        .route(
            "/api/two-factor/enable",
            post(foims_auth::login::enable_two_factor::<AppState>),
        )
        .route(
            "/api/two-factor/disable",
            post(foims_auth::login::disable_two_factor::<AppState>),
        );

    // 按原顺序累积路由，最后统一挂鉴权与角色守卫，避免嵌套路由各自
    // 包装导致中间件执行顺序发生变化。
    let protected_api_routes = register_resource_routes(protected_api_routes);
    let protected_api_routes = register_system_routes(protected_api_routes);
    let protected_api_routes = register_agent_routes(protected_api_routes);
    let protected_api_routes = protected_api_routes
        // admin_guard_middleware 先注册（位于 auth_middleware 之内）：
        // 请求先经 auth_middleware 校验令牌注入 claims，再由守卫做角色判定；
        // charge_user_rate_limit_middleware 最后注册（链最内层），在 claims
        // 就绪后对已认证请求补记用户维度限流桶
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            charge_user_rate_limit_middleware,
        ))
        .route_layer(middleware::from_fn(admin_guard_middleware))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            foims_auth::login::auth_middleware::<AppState>,
        ));

    Router::new()
        .merge(public_auth_routes)
        .merge(public_ca_routes)
        .merge(me_routes)
        .merge(health_routes)
        .merge(protected_api_routes)
}
