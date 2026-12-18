//! 数据导入导出与日志清理的请求 handler。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Multipart, Query, State};
use axum::response::Response;

use crate::app_state::AppState;
use foims_common::{AppError, AppJson};

/// monitored 端口设置的根 crate 包装：collect-service 不反向依赖 resource，
/// 在此取得与 SNMP 端口落库相同的设备锁，成功后推进人工写入代次。
pub(super) async fn put_monitor_port(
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

pub(super) async fn data_export_csv(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    meta: foims_auth::meta::RequestMeta,
    State(state): State<Arc<AppState>>,
    type_param: Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let table = type_param.get("table").cloned();
    let export_type = type_param
        .get("type")
        .cloned()
        .unwrap_or_else(|| "all".to_string());
    let result = foims_data_management::export_csv(state.as_ref().clone(), type_param)
        .await
        .map_err(AppError::from);
    let details = match table {
        Some(table) => serde_json::json!({ "table": table, "success": result.is_ok() }),
        None => serde_json::json!({ "type": export_type, "success": result.is_ok() }),
    };
    audit_data_operation(&state, &meta, "export", "csv", &details).await;
    result
}

pub(super) async fn data_import_csv(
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

pub(super) async fn data_download_template(
    _sysadmin: foims_auth::extractor::SysAdminUser,
    type_param: Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    foims_data_management::download_template(type_param)
        .await
        .map_err(AppError::from)
}

pub(super) async fn data_export_database(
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

pub(super) async fn data_clear_logs(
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

pub(super) async fn data_preview_logs_clear(
    _admin: foims_auth::extractor::AdminUser,
    State(state): State<Arc<AppState>>,
    AppJson(req): AppJson<foims_data_management::ClearLogsRequest>,
) -> Result<Response, AppError> {
    foims_data_management::preview_logs_clear(state.as_ref().clone(), req)
        .await
        .map_err(AppError::from)
}

pub(super) async fn data_get_logs_stats(
    _viewer: foims_auth::extractor::AdminOrAuditorUser,
    State(state): State<Arc<AppState>>,
) -> Result<Response, AppError> {
    foims_data_management::get_logs_stats(state.as_ref().clone())
        .await
        .map_err(AppError::from)
}
