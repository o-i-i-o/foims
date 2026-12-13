//! 定时任务管理接口。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use foims_scheduler::{
    TaskContext, TaskExecutionSummary, calculate_next_run, execution_duration_ms,
    try_acquire_task_execution_lock,
};
use serde_json;
use uuid::Uuid;
use validator::Validate;

use crate::app_state::AppState;
use crate::system::task_catalog::{
    default_config, task_type_infos, validate_task_config, validate_task_type,
};
use foims_auth::extractor::{AuthUser, SysAdminUser};
use foims_common::ApiResponse;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{log_warn, msg};
use foims_models::{ScheduledTask, ScheduledTaskCreate, ScheduledTaskUpdate, TaskLog};

/// 锁定并读取任务；删除内置任务与修改其稳定身份字段均被拒绝。
async fn lock_task(conn: &mut sqlx::PgConnection, id: Uuid) -> Result<ScheduledTask, AppError> {
    let task = sqlx::query_as::<_, ScheduledTask>(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at
         FROM scheduled_tasks WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.task.not_found")))?;
    Ok(task)
}

/// 通知本进程调度器立即重新扫描到期任务；未装配调度器时由数据库兜底轮询处理。
fn wake_scheduler(state: &AppState) {
    if let Some(scheduler) = state.scheduler.as_ref() {
        scheduler.wake();
    }
}

/// GET /api/system/task-types：任务类型与表单默认值，所有登录用户可读。
pub async fn get_task_types(_user: AuthUser) -> Result<Response, AppError> {
    Ok(foims_common::ok_json(
        task_type_infos(),
        "server.task.types_retrieved",
    ))
}

/// 计算下一次执行时间；所有写入口共用同一 cron 严格校验。
async fn next_run_for_cron(cron_expr: &str) -> Result<chrono::DateTime<Utc>, AppError> {
    let cron_expr = cron_expr.to_string();
    match tokio::task::spawn_blocking(move || calculate_next_run(&cron_expr)).await {
        Ok(Ok(time)) => Ok(time),
        Ok(Err(e)) => Err(AppError::Validation(
            msg("server.task.cron_invalid").with("error", e),
        )),
        Err(e) => Err(AppError::Internal(
            msg("server.task.cron_validate_task_failed").with("error", e),
        )),
    }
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
    validate_task_type(&req.task_type, true).map_err(AppError::Validation)?;
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::Validation(msg("server.task.name_required")));
    }
    if name.starts_with("system_") {
        return Err(AppError::Validation(msg("server.task.name_reserved")));
    }
    let config = req.config.clone().unwrap_or_else(|| serde_json::json!({}));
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
        validate_task_type(task_type, true).map_err(AppError::Validation)?;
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
           updated_at = $9
           WHERE id = $10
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

/// POST /api/system/scheduled-tasks/{id}/run：立即执行任务；与到期调度共用
/// PostgreSQL 会话级 advisory lock，互斥持续到任务结束及结果写回完成。
pub async fn run_scheduled_task_now(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let pool = state.pool()?;

    let Some(mut execution_lock) = try_acquire_task_execution_lock(&pool.get_conn(), id).await?
    else {
        return Err(AppError::Conflict(msg("server.task.running_conflict")));
    };

    // 任务体使用池中其他连接；锁由 execution_lock 的专属连接持有，
    // 不能通过提前 commit/rollback 释放。
    let conn = pool.get_conn();

    let task: Option<ScheduledTask> = sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at FROM scheduled_tasks WHERE id = $1"
    )
    .bind(id)
    .fetch_optional(&conn)
    .await?;

    let Some(task) = task else {
        return Err(AppError::NotFound(msg("server.task.not_found")));
    };

    let start_time = Utc::now();
    let task_name = task.name.clone();
    let task_type = task.task_type.clone();

    let db_config = pool.db_config.clone();

    let ctx = TaskContext {
        pool: conn.clone(),
        config: task.config.clone(),
        db_config,
    };

    let result = state.task_registry.execute(&task.task_type, &ctx).await;

    let end_time = Utc::now();
    let duration = execution_duration_ms(start_time, end_time);
    let summary = TaskExecutionSummary::new(&task_type, &result);

    let cron_expr = task.cron_expression.clone();
    let next_run_at =
        match tokio::task::spawn_blocking(move || calculate_next_run(&cron_expr)).await {
            Ok(Ok(time)) => Some(time),
            Ok(Err(e)) => {
                log_warn!("log.task.next_run_calc_failed", error = e);
                None
            }
            Err(e) => {
                log_warn!("log.task.next_run_calc_task_failed", error = e);
                None
            }
        };

    // cron 解析失败时按 1 小时退避推进 next_run_at：保留过期的旧值会让
    // 任务每分钟重新触发并刷屏（与调度路径同口径）
    let effective_next_run = next_run_at.unwrap_or(start_time + chrono::Duration::hours(1));

    // 日志写入与状态更新（last_run_at/next_run_at/last_result）是同源业务
    // 双写，使用锁连接上的短事务原子提交；提交不会释放会话 advisory lock。
    let write_result = async {
        let mut write_tx = execution_lock.begin().await?;
        sqlx::query(
            r"INSERT INTO task_logs (id, task_name, status, details, start_time, end_time, duration)
               VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(Uuid::new_v4())
        .bind(&task_name)
        .bind(summary.status)
        .bind(sqlx::types::Json(summary.details.clone()))
        .bind(start_time)
        .bind(end_time)
        .bind(duration)
        .execute(&mut *write_tx)
        .await?;

        sqlx::query(
            "UPDATE scheduled_tasks SET
               last_run_at = $1,
               last_result = $3,
               next_run_at = CASE
                   WHEN cron_expression = $5
                        AND (next_run_at IS NULL OR next_run_at <= $1) THEN $2
                   ELSE next_run_at
               END
             WHERE id = $4",
        )
        .bind(start_time)
        .bind(effective_next_run)
        // last_result 与到期派发路径同口径存执行状态（success/failed），
        // 任务结果消息仅进 task_logs.details 由前端按 key+params 翻译
        .bind(summary.status)
        .bind(id)
        .bind(&task.cron_expression)
        .execute(&mut *write_tx)
        .await?;

        write_tx.commit().await
    }
    .await;

    if let Err(e) = write_result {
        log_warn!("log.task.run_result_write_failed", error = e);
    }

    // 任务体与结果写回均结束后才显式解锁；失败时连接关闭也会由 PG 释放。
    if let Err(e) = execution_lock.release().await {
        log_warn!("log.task.lock_release_failed", error = e);
    }

    // 响应与 task_logs.details 共用同一结果分类和消息载荷构造。
    let result_payload = summary.response_payload();

    Ok(foims_common::ok_json(
        serde_json::json!({ "result": result_payload }),
        "server.task.executed",
    ))
}

/// GET /api/system/scheduled-tasks/logs：任务执行日志，分页响应，可按 task_name 过滤。
pub async fn get_task_logs(
    State(state): State<Arc<AppState>>,
    _viewer: foims_auth::extractor::AdminOrAuditorUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let task_name = query.get("task_name").cloned();
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let conn = state.pool()?.get_conn();

    let (total, logs) = if let Some(name) = &task_name {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_logs WHERE task_name = $1")
            .bind(name)
            .fetch_one(&conn)
            .await?;
        let logs = sqlx::query_as::<_, TaskLog>(
            "SELECT id, task_name, status, details, start_time, end_time, duration FROM task_logs WHERE task_name = $1 ORDER BY start_time DESC LIMIT $2 OFFSET $3",
        )
        .bind(name)
        .bind(page_size)
        .bind(offset)
        .fetch_all(&conn)
        .await?;
        (total, logs)
    } else {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM task_logs")
            .fetch_one(&conn)
            .await?;
        let logs = sqlx::query_as::<_, TaskLog>(
            "SELECT id, task_name, status, details, start_time, end_time, duration FROM task_logs ORDER BY start_time DESC LIMIT $1 OFFSET $2",
        )
        .bind(page_size)
        .bind(offset)
        .fetch_all(&conn)
        .await?;
        (total, logs)
    };

    Ok(foims_common::ok_json(
        paged_response(logs, total, &pagination),
        "server.task.logs_retrieved",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 任务类型目录包含全部已注册执行器() {
        let types = task_type_infos();
        assert_eq!(types.len(), 12);
        assert!(
            types
                .iter()
                .any(|item| item.task_type == "snmp_inventory_sync")
        );
        assert!(
            types
                .iter()
                .any(|item| item.task_type == "agent_metrics_rollup")
        );
    }
}
