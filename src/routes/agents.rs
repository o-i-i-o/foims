use std::sync::Arc;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};

use crate::app_state::AppState;

use crate::system::config::{get_enrollment_token, regenerate_enrollment_token};

use super::data::put_monitor_port;

pub(super) fn register_agent_routes(router: Router<Arc<AppState>>) -> Router<Arc<AppState>> {
    router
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
}
