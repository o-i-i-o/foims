//! 定时任务类型查询、CRUD 与启停。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use validator::Validate;

use super::{lock_task, next_run_for_cron, wake_scheduler};
use crate::app_state::AppState;
use crate::system::task_catalog::{
    TaskTypeScope, default_config, task_type_infos, validate_task_config, validate_task_type,
};
use foims_auth::extractor::{AuthUser, SysAdminUser};
use foims_common::{ApiResponse, AppError, AppJson, msg};
use foims_models::{ScheduledTask, ScheduledTaskCreate, ScheduledTaskUpdate};
use uuid::Uuid;

/// GET /api/system/task-types：任务类型与表单默认值，所有登录用户可读。
pub async fn get_task_types(_user: AuthUser) -> Result<Response, AppError> {
    Ok(foims_common::ok_json(
        task_type_infos(),
        "server.task.types_retrieved",
    ))
}

/// GET /api/system/scheduled-tasks：全量任务列表（无分页）。
pub async fn get_scheduled_tasks(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY name DESC",
        ("name", _) => "ORDER BY name ASC",
        ("task_type", "desc") => "ORDER BY task_type DESC, name ASC",
        ("task_type", _) => "ORDER BY task_type ASC, name ASC",
        ("enabled", "desc") => "ORDER BY enabled DESC, name ASC",
        ("enabled", _) => "ORDER BY enabled ASC, name ASC",
        ("last_run_at", "desc") => "ORDER BY last_run_at DESC NULLS LAST, name ASC",
        ("last_run_at", _) => "ORDER BY last_run_at ASC NULLS LAST, name ASC",
        ("last_result", "desc") => "ORDER BY last_result DESC NULLS LAST, name ASC",
        ("last_result", _) => "ORDER BY last_result ASC NULLS LAST, name ASC",
        ("created_at", "asc") => "ORDER BY created_at ASC",
        _ => "ORDER BY created_at DESC",
    };

    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at FROM scheduled_tasks",
    );
    // 排序段为白名单常量，经 push 拼接，不拼接任何用户输入原文
    qb.push(" ").push(order_clause);
    let tasks: Vec<ScheduledTask> = qb
        .build_query_as()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(tasks, "server.task.list_retrieved"))
}

/// GET /api/system/scheduled-tasks/{id}：任务详情，不存在返回 404。
pub async fn get_scheduled_task(
    State(state): State<Arc<AppState>>,
    _user: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let task: Option<ScheduledTask> = sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at FROM scheduled_tasks WHERE id = $1"
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?;

    match task {
        Some(t) => Ok(foims_common::ok_json(t, "server.task.retrieved")),
        None => Err(AppError::NotFound(msg("server.task.not_found"))),
    }
}

/// POST /api/system/scheduled-tasks：创建任务；类型白名单、cron 合法、
/// days 在区间内才落库，返回 201。
pub async fn create_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    AppJson(req): AppJson<ScheduledTaskCreate>,
) -> Result<Response, AppError> {
    req.validate()?;
    validate_task_type(&req.task_type, TaskTypeScope::UserCreatable)
        .map_err(AppError::Validation)?;
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::Validation(msg("server.task.name_required")));
    }
    if name.starts_with("system_") {
        return Err(AppError::Validation(msg("server.task.name_reserved")));
    }
    let config = req.config.unwrap_or_else(|| serde_json::json!({}));
    let config = validate_task_config(&req.task_type, &config).map_err(AppError::Validation)?;
    let enabled = req.enabled.unwrap_or(true);
    let next_run_at = next_run_for_cron(&req.cron_expression).await?;

    let task: ScheduledTask = sqlx::query_as(
        r"INSERT INTO scheduled_tasks (name, task_type, cron_expression, enabled, config, next_run_at)
           VALUES ($1, $2, $3, $4, $5, $6)
           RETURNING id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at"
    )
    .bind(&name)
    .bind(&req.task_type)
    .bind(&req.cron_expression)
    .bind(enabled)
    .bind(&config)
    .bind(next_run_at)
    .fetch_one(&state.pool()?.get_conn())
    .await?;
    wake_scheduler(&state);

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::success(task, "server.task.created")),
    )
        .into_response())
}

/// PUT /api/system/scheduled-tasks/{id}：更新 cron、启停或配置。
/// 内置任务只允许修改调度与参数，稳定名称和执行器类型不可变更。
pub async fn update_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
    AppJson(req): AppJson<ScheduledTaskUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;
    let now = Utc::now();
    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;
    let current = lock_task(&mut tx, id).await?;

    let name_changed = req.name.as_deref().is_some_and(|name| name != current.name);
    let type_changed = req
        .task_type
        .as_deref()
        .is_some_and(|task_type| task_type != current.task_type);
    if current.is_system && (name_changed || type_changed) {
        return Err(AppError::Validation(msg(
            "server.task.system_identity_locked",
        )));
    }
    if let Some(ref task_type) = req.task_type
        && (!current.is_system || type_changed)
    {
        // 普通任务只能改为用户可创建类型；内置任务的类型已在上方禁止变更。
        validate_task_type(task_type, TaskTypeScope::UserCreatable)
            .map_err(AppError::Validation)?;
    }
    let requested_name = req.name.as_ref().map(|name| name.trim().to_string());
    if requested_name.as_deref().is_some_and(str::is_empty) {
        return Err(AppError::Validation(msg("server.task.name_required")));
    }
    if let Some(ref name) = requested_name
        && name.starts_with("system_")
        && !current.is_system
    {
        return Err(AppError::Validation(msg("server.task.name_reserved")));
    }

    // 类型变化而未携带 config 时，旧类型参数通常不再适用，使用新类型默认值；
    // 仅修改 cron/启停/名称时仍按当前类型规范化并保留原参数。
    let effective_type = req.task_type.as_deref().unwrap_or(&current.task_type);
    let config_for_validation = match req.config.as_ref() {
        Some(config) => config,
        None if type_changed => &default_config(effective_type),
        None => &current.config,
    };
    let normalized_config = validate_task_config(effective_type, config_for_validation)
        .map_err(AppError::Validation)?;

    let effective_cron = req
        .cron_expression
        .as_deref()
        .unwrap_or(&current.cron_expression);
    // 修改 cron 或重新启用时，从当前时刻计算下一次触发；停用期间错过的轮次不补跑。
    let reenabled = req.enabled == Some(true) && !current.enabled;
    let next_run_at = if req.cron_expression.is_some() || reenabled {
        Some(next_run_for_cron(effective_cron).await?)
    } else {
        None
    };

    let task = sqlx::query_as::<_, ScheduledTask>(
        r"UPDATE scheduled_tasks SET
           name = COALESCE($1, name),
           task_type = COALESCE($2, task_type),
           cron_expression = COALESCE($3, cron_expression),
           enabled = COALESCE($4, enabled),
           config = $5,
           next_run_at = COALESCE($6, next_run_at),
           updated_at = $7
           WHERE id = $8
           RETURNING id, name, task_type, cron_expression, enabled, is_system, config,
                     last_run_at, next_run_at, last_result, created_at, updated_at",
    )
    .bind(&requested_name)
    .bind(&req.task_type)
    .bind(&req.cron_expression)
    .bind(req.enabled)
    .bind(&normalized_config)
    .bind(next_run_at)
    .bind(now)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    wake_scheduler(&state);

    Ok(foims_common::ok_json(task, "server.task.updated"))
}

/// DELETE /api/system/scheduled-tasks/{id}：删除任务；系统内置任务拒绝，
/// 不存在返回 404。
pub async fn delete_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;

    let current = lock_task(&mut tx, id).await?;
    if current.is_system {
        return Err(AppError::Validation(msg(
            "server.task.system_delete_forbidden",
        )));
    }

    sqlx::query("DELETE FROM scheduled_tasks WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(foims_common::ok_json((), "server.task.deleted"))
}

/// POST /api/system/scheduled-tasks/{id}/toggle：启用/禁用用户或内置任务。
pub async fn toggle_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;

    let current = lock_task(&mut tx, id).await?;
    let now = Utc::now();
    // 启用过期任务时从当前时刻重新计算，避免停用期间的错过轮次集中补跑。
    let next_run_at = if !current.enabled {
        Some(next_run_for_cron(&current.cron_expression).await?)
    } else {
        None
    };

    let task = sqlx::query_as::<_, ScheduledTask>(
        "UPDATE scheduled_tasks SET enabled = NOT enabled, next_run_at = COALESCE($1, next_run_at), updated_at = $2 WHERE id = $3
         RETURNING id, name, task_type, cron_expression, enabled, is_system, config,
                   last_run_at, next_run_at, last_result, created_at, updated_at",
    )
    .bind(next_run_at)
    .bind(now)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    wake_scheduler(&state);

    Ok(foims_common::ok_json(task, "server.task.toggled"))
}
