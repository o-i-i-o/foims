use std::sync::Arc;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};

use crate::app_state::AppState;

use crate::system::config::{get_enrollment_token, regenerate_enrollment_token};

use super::data::put_monitor_port;

pub(super) fn register_agent_routes(router: Router<Arc<AppState>>) -> Router<Arc<AppState>> {
    router
        // 嵌套路由统一继承 agent_admin_guard，外层鉴权与限流仍然生效。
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
