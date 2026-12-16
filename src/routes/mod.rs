//! 路由注册与数据管理转发 handler。
//!
//! 权限守卫约定：仅鉴权无入参使用的 handler 使用 `_admin: AdminUser`
//! 形式的提取器参数（下划线前缀表示“仅用其副作用”），为规范允许的
//! 唯一下划线例外，见 docs/code-style.md。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Multipart, Query, State};
use axum::middleware;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};

use crate::app_state::AppState;
use crate::log::notification::{
    get_notifications, mark_all_notifications_read, mark_notification_read,
};
use crate::log::{get_live_logs, get_login_logs, get_operation_logs, get_run_logs};
use crate::system::certificate;
use crate::system::config::{
    backup_config, disable_init_mode, get_dashboard_stats, get_enrollment_token,
    get_notification_recipients, get_page_timeout_config, get_password_policy,
    get_session_timeout_config, get_smtp_config, get_supported_languages, get_system_config,
    get_system_info, get_webhook_config, regenerate_enrollment_token, restore_config,
    send_system_email, test_smtp_connection, test_webhook, update_language_setting,
    update_notification_recipients, update_page_timeout_config, update_password_policy,
    update_session_timeout_config, update_smtp_config, update_system_config, update_webhook_config,
};
use crate::system::scheduled_task::{
    create_scheduled_task, delete_scheduled_task, get_scheduled_task, get_scheduled_tasks,
    get_task_logs, get_task_types, run_scheduled_task_now, toggle_scheduled_task,
    update_scheduled_task,
};
use crate::system::services::{get_services_status, service_operation};
use foims_common::AppError;
use foims_common::AppJson;

/// monitored 端口设置的根 crate 包装：collect-service 不反向依赖 resource，
/// 在此取得与 SNMP 端口落库相同的设备锁，成功后推进人工写入代次。
async fn put_monitor_port(
    State(state): State<Arc<AppState>>,
    admin: foims_auth::extractor::AdminOrSecAdminUser,
    axum::extract::Path(id): axum::extract::Path<uuid::Uuid>,
    body: Json<foims_collect_service::agents_api::MonitorPortBody>,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let device_id = foims_collect_service::agents_api::load_host_device_id(&pool, id)
        .await?
        .ok_or_else(|| {
            AppError::Validation(foims_common::msg("server.agent.monitor_port_agent_source"))
        })?;
    let manual_write = foims_resource::device::lock_manual_interface_write(device_id).await?;
    let result = foims_collect_service::agents_api::put_monitor_port::<AppState>(
        State(state),
        admin,
        axum::extract::Path(id),
        body,
    )
    .await;
    // 数据库事务可能已提交，即使提交后的回读失败也必须推进代次，
    // 否则等待中的旧采集批次仍可能覆盖刚提交的人工设置。
    if result.is_ok() {
        manual_write.mark_applied();
    }
    result
}

async fn data_export_csv(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    meta: foims_auth::meta::RequestMeta,
    State(state): State<Arc<AppState>>,
    type_param: Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let export_type = type_param
        .get("type")
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    let result = foims_data_management::export_csv(state.as_ref().clone(), type_param)
        .await
        .map_err(AppError::from);
    audit_data_operation(
        &state,
        &meta,
        "export",
        "csv",
        &serde_json::json!({ "type": export_type, "success": result.is_ok() }),
    )
    .await;
    result
}

async fn data_import_csv(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    meta: foims_auth::meta::RequestMeta,
    State(state): State<Arc<AppState>>,
    payload: Multipart,
) -> Result<Response, AppError> {
    let result = foims_data_management::import_csv(state.as_ref().clone(), payload)
        .await
        .map_err(AppError::from);
    // 仅记录逐表新增/更新数量，不记录文件内容、名称路径或凭据列。
    let detail = match &result {
        Ok((summary, _)) => serde_json::json!({
            "success": true,
            "results": summary,
        }),
        Err(error) => serde_json::json!({
            "success": false,
            "error": error.message().key(),
        }),
    };
    audit_data_operation(&state, &meta, "import", "csv", &detail).await;
    result.map(|(_, response)| response)
}

/// 数据导入导出统一审计：审计失败沿用现有 best-effort 约定，不回滚已经
/// 提交的业务操作，也不向操作者泄露数据库连接信息。
async fn audit_data_operation(
    state: &Arc<AppState>,
    meta: &foims_auth::meta::RequestMeta,
    action: &str,
    resource_type: &str,
    details: &serde_json::Value,
) {
    let pool = match state.pool() {
        Ok(pool) => pool,
        Err(error) => {
            tracing::warn!("数据管理审计未写入：数据库不可用: {error}");
            return;
        }
    };
    let success = details
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    foims_auth::meta::log_op_result_best_effort(
        &pool.get_conn(),
        meta,
        action,
        resource_type,
        None,
        details,
        success,
    )
    .await;
}

async fn data_download_template(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    type_param: Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    foims_data_management::download_template(type_param)
        .await
        .map_err(AppError::from)
}

async fn data_export_database(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    meta: foims_auth::meta::RequestMeta,
    State(state): State<Arc<AppState>>,
) -> Result<Response, AppError> {
    let result = foims_data_management::export_database(state.as_ref().clone())
        .await
        .map_err(AppError::from);
    audit_data_operation(
        &state,
        &meta,
        "export",
        "database_sql",
        &serde_json::json!({ "success": result.is_ok() }),
    )
    .await;
    result
}

async fn data_clear_logs(
    _admin: foims_auth::extractor::AdminUser,
    meta: foims_auth::meta::RequestMeta,
    State(state): State<Arc<AppState>>,
    AppJson(req): AppJson<foims_data_management::ClearLogsRequest>,
) -> Result<Response, AppError> {
    // 请求参数先行留档：清理范围（类型/保留天数）与删除行数一并写入审计
    let log_type = req.log_type.clone();
    let days = req.days;
    let (deleted, response) = foims_data_management::clear_logs(state.as_ref().clone(), req)
        .await
        .map_err(AppError::from)?;

    // 审计留痕（尽力而为）：清理对象是审计日志本身，必须在删除完成之后
    // 写入，否则该记录会被本次清理一并删除
    foims_auth::meta::log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "clear",
        "log",
        None,
        &serde_json::json!({ "log_type": log_type, "days": days, "deleted": deleted }),
    )
    .await;

    Ok(response)
}

async fn data_preview_logs_clear(
    _admin: foims_auth::extractor::AdminUser,
    State(state): State<Arc<AppState>>,
    AppJson(req): AppJson<foims_data_management::ClearLogsRequest>,
) -> Result<Response, AppError> {
    foims_data_management::preview_logs_clear(state.as_ref().clone(), req)
        .await
        .map_err(AppError::from)
}

async fn data_get_logs_stats(
    _viewer: foims_auth::extractor::AdminOrAuditorUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, AppError> {
    foims_data_management::get_logs_stats(state.as_ref().clone())
        .await
        .map_err(AppError::from)
}

/// 健康检查响应载荷（GET /api/health）
#[derive(Debug, serde::Serialize, ts_rs::TS)]
#[ts(export)]
pub struct HealthStatus {
    pub status: String,
}

async fn health_check() -> Response {
    foims_common::ok_json(
        HealthStatus {
            status: "ok".to_string(),
        },
        "server.common.success",
    )
}

/// 资源写操作与敏感查询的角色守卫（security-review A-2/S-2）。
///
/// 此前资源 CRUD 仅要求登录：任意登录用户可增删改组织/网段/设备数据、
/// 发起 SNMP 探测与读取审计日志。守卫规则：
/// - `/api/resources/**` 下所有非 GET/HEAD/OPTIONS 请求（写操作、同步、探测）；
/// - 实时 SNMP 探测的 GET 端点（snmp-info / snmp-ports，向任意内网目标发包）；
/// - `/api/logs/**` 审计日志查询。
///
/// 该守卫必须挂在 auth_middleware 之内（先由其校验令牌并注入 JwtClaims）。
async fn admin_guard_middleware(req: axum::extract::Request, next: Next) -> Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let method = req.method().clone();
    let path = req.uri().path().to_string();

    let is_read = method == axum::http::Method::GET
        || method == axum::http::Method::HEAD
        || method == axum::http::Method::OPTIONS;

    // 三权分立 + 超管的角色矩阵：
    // - 审计日志（/api/logs/**、日志统计、任务日志查询）：admin（超管）或 auditor
    // - 资源写与 SNMP 探测（设备/IP/组织等业务数据）：admin（超管）或 user（普通用户
    //   管理除系统功能外的所有资源；sysadmin/secadmin/auditor 对资源只读）
    // - 日志清理等写操作仍由 handler 层提取器约束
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

/// 初始化状态响应载荷（GET /api/auth/init-status，公开端点）
#[derive(Debug, serde::Serialize, ts_rs::TS)]
#[ts(export)]
pub struct InitStatus {
    pub init_enabled: bool,
}

/// 公开的初始化状态查询（不需要认证）
/// 供前端登录页判断：当 init_enabled=true 时跳转到初始化页 /init_index.html
/// 仅返回 init_enabled 一个布尔字段，避免泄露系统是否已初始化等额外信息。
pub async fn get_init_status(State(state): State<Arc<AppState>>) -> Response {
    // 读共享槽最新快照（disable_init_mode 写盘成功后已刷新）
    let config = state.config_snapshot();
    foims_common::ok_json(
        InitStatus {
            init_enabled: config.init.enabled,
        },
        "server.common.success",
    )
}

/// 已认证请求的用户维度限流补记钩子。
///
/// 必须挂在 auth_middleware 之后（route_layer 链中先注册）：预鉴权的
/// 限流中间件无法安全取得用户身份（未验签 JWT 的 sub 可伪造），此处
/// 从 auth_middleware 注入的已验证 JwtClaims 读取用户并对 user 桶计数，
/// 超限返回 429。匿名请求只按 IP 计数，已认证请求 IP+用户双桶。
async fn charge_user_rate_limit_middleware(
    State(state): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: Next,
) -> Response {
    if let Some(claims) = req.extensions().get::<foims_auth::jwt::JwtClaims>()
        && let Err(e) = state.rate_limiter.charge_user(&claims.sub)
    {
        return e.into_response();
    }
    next.run(req).await
}

/// 组装应用基础路由表（认证/健康/资源/系统等全量 API 与守卫链）；
/// 初始化模式相关路由由 main.rs 按配置动态挂载，不含在本函数内。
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
        )
        // 资源管理路由
        // 下拉专用精简选项端点（id+name，仅登录即可读）
        .route(
            "/api/resources/options/{resource}",
            get(foims_resource::options::get_resource_options::<AppState>),
        )
        .route(
            "/api/resources/networks",
            get(foims_resource::get_networks::<AppState>)
                .post(foims_resource::create_network::<AppState>),
        )
        .route(
            "/api/resources/networks/{id}",
            get(foims_resource::get_network::<AppState>)
                .put(foims_resource::update_network::<AppState>)
                .delete(foims_resource::delete_network::<AppState>),
        )
        .route(
            "/api/resources/networks/{id}/dependencies",
            get(foims_resource::get_network_dependencies::<AppState>),
        )
        .route(
            "/api/resources/network-regions",
            get(foims_resource::get_network_regions::<AppState>)
                .post(foims_resource::create_network_region::<AppState>),
        )
        .route(
            "/api/resources/network-regions/{id}",
            get(foims_resource::get_network_region::<AppState>)
                .put(foims_resource::update_network_region::<AppState>)
                .delete(foims_resource::delete_network_region::<AppState>),
        )
        .route(
            "/api/resources/network-regions/{id}/cabinets",
            get(foims_resource::get_cabinets_by_network_region::<AppState>),
        )
        .route(
            "/api/resources/network-regions/{id}/dependencies",
            get(foims_resource::get_network_region_dependencies::<AppState>),
        )
        .route(
            "/api/resources/rooms",
            get(foims_resource::get_rooms::<AppState>)
                .post(foims_resource::create_room::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}",
            get(foims_resource::get_room::<AppState>)
                .put(foims_resource::update_room::<AppState>)
                .delete(foims_resource::delete_room::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}/brief",
            get(foims_resource::get_room_brief::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}/dependencies",
            get(foims_resource::get_room_dependencies::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}/networks",
            get(foims_resource::get_room_networks::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}/children",
            put(foims_resource::sync_room_children::<AppState>),
        )
        .route(
            "/api/resources/rooms/{id}/net-outlets",
            put(foims_resource::sync_room_net_outlets::<AppState>),
        )
        .route(
            "/api/resources/cabinets",
            get(foims_resource::get_cabinets::<AppState>)
                .post(foims_resource::create_cabinet::<AppState>),
        )
        .route(
            "/api/resources/cabinets/{id}",
            get(foims_resource::get_cabinet::<AppState>)
                .put(foims_resource::update_cabinet::<AppState>)
                .delete(foims_resource::delete_cabinet::<AppState>),
        )
        .route(
            "/api/resources/cabinets/{id}/networks",
            get(foims_resource::get_cabinet_networks::<AppState>),
        )
        .route(
            "/api/resources/cabinets/{id}/positions",
            put(foims_resource::sync_cabinet_positions::<AppState>),
        )
        .route(
            "/api/resources/cabinets/{id}/dependencies",
            get(foims_resource::get_cabinet_dependencies::<AppState>),
        )
        .route(
            "/api/resources/cabinets/{id}/patch-panels",
            put(foims_resource::sync_cabinet_patch_panels::<AppState>),
        )
        .route(
            "/api/resources/workstations",
            get(foims_resource::get_workstations::<AppState>)
                .post(foims_resource::create_workstation::<AppState>),
        )
        .route(
            "/api/resources/workstations/{id}",
            get(foims_resource::get_workstation::<AppState>)
                .put(foims_resource::update_workstation::<AppState>)
                .delete(foims_resource::delete_workstation::<AppState>),
        )
        .route(
            "/api/resources/positions",
            get(foims_resource::get_positions::<AppState>)
                .post(foims_resource::create_cabinet_position::<AppState>),
        )
        .route(
            "/api/resources/positions/{id}",
            get(foims_resource::get_cabinet_position::<AppState>)
                .put(foims_resource::update_cabinet_position::<AppState>)
                .delete(foims_resource::delete_cabinet_position::<AppState>),
        )
        .route(
            "/api/resources/device-management",
            get(foims_resource::device::get_device_management::<AppState>),
        )
        .route(
            "/api/resources/ip",
            get(foims_resource::get_ip_details::<AppState>),
        )
        .route(
            "/api/resources/ip/pull",
            post(foims_resource::pull_ip_details::<AppState>),
        )
        .route(
            "/api/resources/ip/pull-defaults",
            get(foims_resource::get_pull_default_devices::<AppState>),
        )
        .route(
            "/api/resources/ip/available/{subnet_id}",
            get(foims_resource::get_available_ips::<AppState>),
        )
        .route(
            "/api/resources/ip/auto-assign",
            post(foims_resource::auto_assign_ip::<AppState>),
        )
        .route(
            "/api/resources/ip/batch",
            post(foims_resource::batch_create_ip_details::<AppState>),
        )
        .route(
            "/api/resources/layouts",
            post(foims_visualization::http::save_layout::<AppState>),
        )
        .route(
            "/api/resources/layouts/workstation/{room_id}",
            get(foims_visualization::http::get_layout::<AppState>)
                .delete(foims_visualization::http::delete_layout::<AppState>),
        )
        .route(
            "/api/resources/layouts/positions/{room_id}",
            get(foims_visualization::http::get_positions_layout::<AppState>)
                .delete(foims_visualization::http::delete_positions_layout::<AppState>),
        )
        .route(
            "/api/resources/layouts/room-cabinets/{room_id}",
            get(foims_visualization::http::get_room_cabinets_with_positions::<AppState>),
        )
        .route(
            "/api/resources/topology/nodes",
            get(foims_visualization::http::get_topology_nodes::<AppState>)
                .post(foims_visualization::http::save_topology_nodes::<AppState>),
        )
        .route(
            "/api/resources/topology/nodes/{device_id}",
            delete(foims_visualization::http::delete_topology_node::<AppState>),
        )
        .route(
            "/api/resources/topology/connections",
            get(foims_visualization::http::get_topology_connections::<AppState>)
                .post(foims_visualization::http::create_topology_connection::<AppState>),
        )
        .route(
            "/api/resources/topology/connections/{id}",
            delete(foims_visualization::http::delete_topology_connection::<AppState>),
        )
        .route(
            "/api/resources/topology/auto-discover",
            post(foims_visualization::http::trigger_auto_discover::<AppState>),
        )
        // LLDP/CDP 链路候选（发现候选面板）
        .route(
            "/api/resources/topology/link-candidates",
            get(foims_visualization::http::get_link_candidates::<AppState>)
                .post(foims_visualization::http::generate_link_candidates::<AppState>),
        )
        .route(
            "/api/resources/topology/link-candidates/{id}/accept",
            post(foims_visualization::http::accept_link_candidate::<AppState>),
        )
        .route(
            "/api/resources/topology/link-candidates/{id}/reject",
            post(foims_visualization::http::reject_link_candidate::<AppState>),
        )
        .route(
            "/api/resources/organizations",
            get(foims_organization::get_organizations::<AppState>)
                .post(foims_organization::create_organization::<AppState>),
        )
        .route(
            "/api/resources/organizations/tree",
            get(foims_organization::get_organization_tree::<AppState>),
        )
        .route(
            "/api/resources/organizations/{id}",
            get(foims_organization::get_organization::<AppState>)
                .put(foims_organization::update_organization::<AppState>)
                .delete(foims_organization::delete_organization::<AppState>),
        )
        .route(
            "/api/resources/organizations/{id}/children",
            get(foims_organization::get_children::<AppState>),
        )
        .route(
            "/api/resources/organizations/{id}/allowed-child-types",
            get(foims_organization::get_allowed_child_types::<AppState>),
        )
        .route(
            "/api/resources/organizations/{id}/rooms",
            get(foims_organization::get_org_rooms::<AppState>),
        )
        .route(
            "/api/resources/organizations/{id}/dependencies",
            get(foims_organization::get_organization_dependencies::<AppState>),
        )
        // 员工管理（挂在组织节点下；GET 登录即可读供下拉使用）
        .route(
            "/api/resources/employees",
            get(foims_organization::employee::get_employees::<AppState>)
                .post(foims_organization::employee::create_employee::<AppState>),
        )
        .route(
            "/api/resources/employees/{id}",
            get(foims_organization::employee::get_employee::<AppState>)
                .put(foims_organization::employee::update_employee::<AppState>)
                .delete(foims_organization::employee::delete_employee::<AppState>),
        )
        .route(
            "/api/resources/org-templates",
            get(foims_organization::get_org_templates::<AppState>)
                .post(foims_organization::create_org_template::<AppState>),
        )
        .route(
            "/api/resources/org-templates/available-types",
            get(foims_organization::get_available_org_types::<AppState>),
        )
        .route(
            "/api/resources/org-templates/{id}",
            get(foims_organization::get_org_template::<AppState>)
                .put(foims_organization::update_org_template::<AppState>)
                .delete(foims_organization::delete_org_template::<AppState>),
        )
        .route(
            "/api/resources/net-outlets",
            get(foims_resource::get_net_outlets::<AppState>)
                .post(foims_resource::create_net_outlet::<AppState>),
        )
        .route(
            "/api/resources/net-outlets/{id}",
            get(foims_resource::get_net_outlet::<AppState>)
                .put(foims_resource::update_net_outlet::<AppState>)
                .delete(foims_resource::delete_net_outlet::<AppState>),
        )
        // 配线架管理（隶属机柜，列表供线路端点选择）
        .route(
            "/api/resources/patch-panels",
            get(foims_resource::get_patch_panels::<AppState>),
        )
        .route(
            "/api/resources/cable-links",
            get(foims_resource::get_cable_links::<AppState>)
                .post(foims_resource::create_cable_link::<AppState>),
        )
        .route(
            "/api/resources/cable-links/path",
            get(foims_resource::get_cable_path::<AppState>),
        )
        .route(
            "/api/resources/cable-links/{id}",
            get(foims_resource::get_cable_link::<AppState>)
                .put(foims_resource::update_cable_link::<AppState>)
                .delete(foims_resource::delete_cable_link::<AppState>),
        )
        .route(
            "/api/resources/device-templates",
            get(foims_resource::get_device_templates::<AppState>),
        )
        .route(
            "/api/resources/device-templates/{id}",
            get(foims_resource::get_device_template::<AppState>)
                .put(foims_resource::update_device_template::<AppState>)
                .delete(foims_resource::delete_device_template::<AppState>),
        )
        // 设备管理（含统一端口接口/MAC/LLDP/SNMP 功能）
        .route(
            "/api/resources/devices",
            get(foims_resource::get_devices::<AppState>)
                .post(foims_resource::create_device::<AppState>),
        )
        .route(
            "/api/resources/devices/interfaces",
            get(foims_resource::get_all_device_interfaces::<AppState>),
        )
        .route(
            "/api/resources/devices/test-snmp",
            post(foims_snmp::handlers::test_snmp_connection::<AppState>),
        )
        .route(
            "/api/resources/devices/test-ipmi",
            post(foims_ipmi::handlers::test_ipmi_connection::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}",
            get(foims_resource::get_device::<AppState>)
                .put(foims_resource::update_device::<AppState>)
                .delete(foims_resource::delete_device::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/nics",
            get(foims_resource::get_device_nics::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/ips",
            get(foims_resource::get_device_ips::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/ips",
            post(foims_resource::create_device_ip::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/auto-assign-ip",
            post(foims_resource::auto_assign_device_ip::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/test-snmp",
            post(foims_snmp::handlers::test_snmp_connection_by_id::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/test-ipmi",
            post(foims_ipmi::handlers::test_ipmi_connection_by_id::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/macs",
            get(foims_resource::get_device_macs_from_db::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/macs/sync",
            post(foims_resource::get_device_mac_table::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/lldp-neighbors",
            get(foims_resource::get_device_lldp_neighbors::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/lldp/sync",
            post(foims_resource::sync_lldp_from_snmp::<AppState>),
        )
        // SNMP 第二层：网络侧清单/台账（读库 GET 非守卫，sync POST 归 admin）
        .route(
            "/api/resources/devices/{id}/entities",
            get(foims_resource::get_device_entities::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/entities/sync",
            post(foims_resource::sync_entities_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/sensors",
            get(foims_resource::get_device_sensors::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/vlans",
            get(foims_resource::get_device_vlans::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/vlans/sync",
            post(foims_resource::sync_vlans_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/cdp",
            get(foims_resource::get_device_cdps::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/cdp/sync",
            post(foims_resource::sync_cdps_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/lag",
            get(foims_resource::get_device_lags::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/lag/sync",
            post(foims_resource::sync_lags_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/poe",
            get(foims_resource::get_device_poe::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/poe/sync",
            post(foims_resource::sync_poe_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/stp",
            get(foims_resource::get_device_stp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/stp/sync",
            post(foims_resource::sync_device_stp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/interface-quality",
            get(foims_resource::get_device_interface_quality::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/snmp-status",
            get(foims_resource::get_device_snmp_status::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/snmp-info",
            get(foims_snmp::handlers::get_device_info_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/snmp-ports",
            get(foims_snmp::handlers::get_device_ports_snmp::<AppState>),
        )
        .route(
            "/api/snmp/events",
            get(foims_snmp::events::list_snmp_events::<AppState>),
        )
        .route(
            "/api/snmp/locate",
            get(foims_snmp::events::locate_device::<AppState>),
        )
        .route(
            "/api/snmp/unknown-devices",
            get(foims_snmp::unknown::list_unknown_devices::<AppState>),
        )
        .route(
            "/api/snmp/unknown-devices/{id}",
            patch(foims_snmp::unknown::update_unknown_device::<AppState>)
                .delete(foims_snmp::unknown::delete_unknown_device::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/interfaces",
            get(foims_resource::get_device_interfaces::<AppState>)
                .post(foims_resource::create_device_interface::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/interfaces/sync-snmp",
            post(foims_resource::sync_ports_from_snmp::<AppState>),
        )
        .route(
            "/api/resources/devices/{id}/network-config",
            put(foims_resource::sync_device_network_config::<AppState>),
        )
        .route(
            "/api/resources/devices/interfaces/{interface_id}",
            get(foims_resource::get_device_interface::<AppState>)
                .put(foims_resource::update_device_interface::<AppState>)
                .delete(foims_resource::delete_device_interface::<AppState>),
        )
        .route("/api/logs/operation", get(get_operation_logs))
        .route("/api/logs/login", get(get_login_logs))
        .route("/api/logs/run", get(get_run_logs))
        .route("/api/logs/live", get(get_live_logs))
        .route("/api/notifications", get(get_notifications))
        .route("/api/notifications/{id}/read", put(mark_notification_read))
        .route(
            "/api/notifications/mark-all-read",
            put(mark_all_notifications_read),
        )
        // 系统管理路由
        .route("/api/system/info", get(get_system_info))
        // 服务管理（foims / nginx 共同管理；服务注册由部署方完成，
        // 程序不做注册，未注册服务操作直接报错）
        .route("/api/system/services", get(get_services_status))
        .route(
            "/api/system/services/{service}/{op}",
            post(service_operation),
        )
        .route("/api/system/dashboard-stats", get(get_dashboard_stats))
        .route("/api/system/disable-init", post(disable_init_mode))
        .route(
            "/api/system/smtp/config",
            get(get_smtp_config).put(update_smtp_config),
        )
        .route("/api/system/smtp/test", post(test_smtp_connection))
        .route("/api/system/smtp/send", post(send_system_email))
        .route(
            "/api/system/webhook/config",
            get(get_webhook_config).put(update_webhook_config),
        )
        .route("/api/system/webhook/test", post(test_webhook))
        .route(
            "/api/system/ldap/config",
            get(foims_auth::ldap::get_ldap_config::<AppState>)
                .put(foims_auth::ldap::update_ldap_config::<AppState>),
        )
        .route(
            "/api/system/ldap/test",
            post(foims_auth::ldap::test_ldap_connection::<AppState>),
        )
        .route(
            "/api/system/sso/config",
            get(foims_auth::sso::get_sso_config::<AppState>)
                .put(foims_auth::sso::update_sso_config::<AppState>),
        )
        .route(
            "/api/system/sso/test",
            post(foims_auth::sso::test_sso_connection::<AppState>),
        )
        .route(
            "/api/system/config",
            get(get_system_config).put(update_system_config),
        )
        .route("/api/system/config/backup", get(backup_config))
        .route("/api/system/config/restore", post(restore_config))
        // 证书管理（生成 /etc/ssl/foims-certs，导入 /etc/ssl/foims-import-certs，
        // 站点根 CA /etc/ssl/foims-ca，导入 CA 池 /etc/ssl/foims-import-cas；
        // CA 的公开下载走 /api/certificate/ca/*。证书仅程序自用，无下载端点）
        .route("/api/system/certificate/list", get(certificate::list))
        .route(
            "/api/system/certificate/generate",
            post(certificate::generate),
        )
        .route("/api/system/certificate/import", post(certificate::import))
        .route(
            "/api/system/certificate/ca/generate",
            post(certificate::ca_generate),
        )
        .route(
            "/api/system/certificate/ca/import",
            post(certificate::ca_import),
        )
        .route(
            "/api/system/certificate/{kind}/{file_stem}",
            delete(certificate::delete),
        )
        .route(
            "/api/system/certificate/{kind}/{file_stem}/apply",
            post(certificate::apply),
        )
        .route("/api/system/languages", get(get_supported_languages))
        .route("/api/system/language", put(update_language_setting))
        .route(
            "/api/system/page-timeout",
            get(get_page_timeout_config).put(update_page_timeout_config),
        )
        .route(
            "/api/system/session-timeout",
            get(get_session_timeout_config).put(update_session_timeout_config),
        )
        .route(
            "/api/system/notification/recipients",
            get(get_notification_recipients).put(update_notification_recipients),
        )
        // 等保密码策略（安全管理员管辖）
        .route(
            "/api/system/password-policy",
            get(get_password_policy).put(update_password_policy),
        )
        .route(
            "/api/system/import-export/import/csv",
            post(data_import_csv).layer(axum::extract::DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route("/api/system/import-export/export/csv", get(data_export_csv))
        .route(
            "/api/system/import-export/export/database",
            get(data_export_database),
        )
        .route(
            "/api/system/import-export/template",
            get(data_download_template),
        )
        .route("/api/system/logs/stats", get(data_get_logs_stats))
        .route("/api/system/logs/clear", post(data_clear_logs))
        .route(
            "/api/system/logs/clear/preview",
            post(data_preview_logs_clear),
        )
        // 日志外发（syslog，安全管理员管辖）
        .route(
            "/api/system/logs/forwarding",
            get(crate::log::forwarding::get_forwarding)
                .put(crate::log::forwarding::update_forwarding),
        )
        .route(
            "/api/system/logs/forwarding/test",
            post(crate::log::forwarding::test_forwarding),
        )
        .route("/api/system/task-types", get(get_task_types))
        .route(
            "/api/system/scheduled-tasks",
            get(get_scheduled_tasks).post(create_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}",
            get(get_scheduled_task)
                .put(update_scheduled_task)
                .delete(delete_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}/toggle",
            post(toggle_scheduled_task),
        )
        .route(
            "/api/system/scheduled-tasks/{id}/run",
            post(run_scheduled_task_now),
        )
        .route("/api/system/scheduled-tasks/logs", get(get_task_logs))
        // Fail2ban 安全管理（应用层）
        .route(
            "/api/system/fail2ban/app/status",
            get(foims_auth::app_fail2ban::get_app_fail2ban_status::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/config",
            put(foims_auth::app_fail2ban::update_app_fail2ban_config::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/ban",
            post(foims_auth::app_fail2ban::app_ban_ip::<AppState>),
        )
        .route(
            "/api/system/fail2ban/app/unban",
            post(foims_auth::app_fail2ban::app_unban_ip::<AppState>),
        )
        // Agent 采集分发与监控管理路由（下载/清单 + 列表/详情/历史/修改/删除，
        // admin+secadmin 专属）：子路由组经 nest + route_layer 挂专属角色守卫
        // （避免前缀字符串匹配漏判），外层 auth_middleware/限流照常覆盖嵌套路由
        .nest(
            "/api/agents",
            Router::<Arc<AppState>>::new()
                .route(
                    "/",
                    get(foims_collect_service::agents_api::list_agents::<AppState>),
                )
                .route(
                    "/top-metrics",
                    get(foims_collect_service::agents_api::get_top_metrics::<AppState>),
                )
                .route(
                    "/live",
                    get(foims_collect_service::live_api::list_live::<AppState>),
                )
                .route(
                    "/live/stream",
                    get(foims_collect_service::live_api::live_stream::<AppState>),
                )
                .route(
                    "/{id}",
                    get(foims_collect_service::agents_api::get_agent_detail::<AppState>)
                        .patch(foims_collect_service::agents_api::patch_agent::<AppState>)
                        .delete(foims_collect_service::agents_api::delete_agent::<AppState>),
                )
                .route(
                    "/{id}/history",
                    get(foims_collect_service::agents_api::get_agent_history::<AppState>),
                )
                .route(
                    "/{id}/monitor-port",
                    get(foims_collect_service::agents_api::get_monitor_port::<AppState>)
                        .put(put_monitor_port),
                )
                .route(
                    "/alert-thresholds",
                    get(foims_collect_service::alerts::get_alert_thresholds::<AppState>)
                        .put(foims_collect_service::alerts::put_alert_thresholds::<AppState>),
                )
                .route(
                    "/config-package",
                    get(
                        foims_collect_service::config_package_api::download_config_package::<
                            AppState,
                        >,
                    ),
                )
                .route(
                    "/enrollment-token",
                    get(get_enrollment_token).post(regenerate_enrollment_token),
                )
                // 主机监控调试（手动输入目标、admin/secadmin）：ping/端口经系统
                // 与 tokio 触网，SNMP GET/WALK 经 foims-snmp，MIB 为静态对照；
                // 均随 nest 继承 agent_admin_guard
                .route("/debug/ping", post(crate::debug::debug_ping))
                .route("/debug/dns", post(crate::debug::debug_dns))
                .route("/debug/port", post(crate::debug::debug_port))
                .route("/debug/snmp", post(foims_snmp::debug::debug_snmp))
                .route("/debug/mib", post(foims_snmp::debug::debug_mib))
                .route_layer(middleware::from_fn(
                    foims_collect_service::config_package_api::agent_admin_guard,
                )),
        )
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
