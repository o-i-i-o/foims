//! 已认证 API 的角色守卫与用户维度限流补记。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::middleware::Next;
use axum::response::Response;

use crate::app_state::AppState;

/// 资源写操作、SNMP 探测与审计日志查询的角色守卫。
/// 必须位于 auth_middleware 之内，从已验证的 JwtClaims 读取角色。
pub(super) async fn admin_guard_middleware(req: axum::extract::Request, next: Next) -> Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let method = req.method();
    let path = req.uri().path().to_string();

    let is_read = method == axum::http::Method::GET
        || method == axum::http::Method::HEAD
        || method == axum::http::Method::OPTIONS;

    // 审计日志允许 admin/auditor；资源写与 SNMP 探测允许 admin/user。
    // 日志清理等系统写操作仍由 handler 提取器限制。
    let needs_admin_with_roles: Option<&[&str]> = if path.starts_with("/api/logs/")
        || (is_read
            && (path == "/api/system/logs/stats" || path == "/api/system/scheduled-tasks/logs"))
    {
        Some(&["admin", "auditor"])
    } else {
        None
    };
    let resource_managers: &[&str] = &["admin", "user"];
    let needs_admin = needs_admin_with_roles.is_some()
        || (path.starts_with("/api/resources") && !is_read)
        || (is_read && (path.ends_with("/snmp-info") || path.ends_with("/snmp-ports")));

    if !needs_admin {
        return next.run(req).await;
    }

    let allowed_roles = needs_admin_with_roles.unwrap_or(resource_managers);

    match req.extensions().get::<foims_auth::jwt::JwtClaims>() {
        Some(claims) if allowed_roles.contains(&claims.role.as_str()) => next.run(req).await,
        Some(_) => (
            StatusCode::FORBIDDEN,
            Json(foims_common::ApiResponse::<()>::error(foims_common::msg(
                "server.auth.admin_required",
            ))),
        )
            .into_response(),
        None => (
            StatusCode::UNAUTHORIZED,
            Json(foims_common::ApiResponse::<()>::error(foims_common::msg(
                "server.auth.auth_failed",
            ))),
        )
            .into_response(),
    }
}

/// 已认证请求的用户维度限流补记钩子。
///
/// 必须挂在 auth_middleware 之后（route_layer 链中先注册）：预鉴权的
/// 限流中间件无法安全取得用户身份（未验签 JWT 的 sub 可伪造），此处
/// 从 auth_middleware 注入的已验证 JwtClaims 读取用户并对 user 桶计数，
/// 超限返回 429。匿名请求只按 IP 计数，已认证请求 IP+用户双桶。
pub(super) async fn charge_user_rate_limit_middleware(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    // 总开关关闭时与预鉴权限流一致：直接放行，不创建/累加用户桶。
    if !state.rate_limit_enabled() {
        return next.run(req).await;
    }

    if let Some(claims) = req.extensions().get::<foims_auth::jwt::JwtClaims>()
        && let Err(e) = state.rate_limiter.charge_user(&claims.sub)
    {
        return e.into_response();
    }
    next.run(req).await
}
