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
use foims_auth::extractor::{AuthUser, SysAdminUser};
use foims_common::ApiResponse;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{log_warn, msg};
use foims_models::{ScheduledTask, ScheduledTaskCreate, ScheduledTaskUpdate, TaskLog};

/// 允许通过 API 创建/更新的任务类型白名单（与 task_executors 中注册的类型保持一致）
const ALLOWED_TASK_TYPES: &[&str] = &[
    "backup",
    "token_cleanup",
    "log_cleanup",
    "mac_sync",
    "ip_status_sync",
];

fn validate_task_type(task_type: &str) -> Result<(), AppError> {
    if ALLOWED_TASK_TYPES.contains(&task_type) {
        Ok(())
    } else {
        Err(AppError::Validation(
            msg("server.task.type_unsupported")
                .with("task_type", task_type)
                .with("allowed", ALLOWED_TASK_TYPES.join(", ")),
        ))
    }
}

/// 需要校验 days 配置的任务（与 task_executors.rs 执行期校验口径一致）
const DAYS_CONFIG_TASK_TYPES: &[&str] = &["log_cleanup", "ip_status_sync"];

/// 创建/更新入口同步校验天数类任务（log_cleanup / ip_status_sync）的 days。
/// 严格解析规则由 foims-common 与执行器共用，显式 null/字符串/小数不会
/// 再被当作“未配置”而静默使用 30 天。
fn validate_cleanup_days(task_type: &str, config: &serde_json::Value) -> Result<(), AppError> {
    if DAYS_CONFIG_TASK_TYPES.contains(&task_type) {
        foims_common::db::parse_task_days_config(config).map_err(AppError::Validation)?;
    }
    Ok(())
}

/// 拒绝修改（含启停）/删除系统内置任务（启动播种写入，与代码/配置同源）。
///
/// 系统任务的 cron 与 config 由进程启动时按代码/配置重新播种，
/// 允许手工改会在下一次重启时静默回滚，形成“看起来改了实际没改”的
/// 双轨假象，故在写入入口直接拒绝。
async fn ensure_not_system_task(conn: &mut sqlx::PgConnection, id: Uuid) -> Result<(), AppError> {
    let is_system: Option<bool> =
        sqlx::query_scalar("SELECT is_system FROM scheduled_tasks WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    match is_system {
        None => Err(AppError::NotFound(msg("server.task.not_found"))),
        Some(true) => Err(AppError::Validation(msg("server.task.system_readonly"))),
        Some(false) => Ok(()),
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
    validate_task_type(&req.task_type)?;
    let config = req.config.clone().unwrap_or_else(|| serde_json::json!({}));
    validate_cleanup_days(&req.task_type, &config)?;
    let enabled = req.enabled.unwrap_or(true);

    // 校验 cron 表达式，非法时直接拒绝创建（与 update 口径一致），
    // 不再告警后落库 NULL 导致任务静默永不执行
    let cron_expr = req.cron_expression.clone();
    let next_run_at =
        match tokio::task::spawn_blocking(move || calculate_next_run(&cron_expr)).await {
            Ok(Ok(time)) => Some(time),
            Ok(Err(e)) => {
                return Err(AppError::Validation(
                    msg("server.task.cron_invalid").with("error", e),
                ));
            }
            Err(e) => {
                return Err(AppError::Internal(
                    msg("server.task.cron_validate_task_failed").with("error", e),
                ));
            }
        };

    let task: ScheduledTask = sqlx::query_as(
        r"INSERT INTO scheduled_tasks (name, task_type, cron_expression, enabled, config, next_run_at)
           VALUES ($1, $2, $3, $4, $5, $6)
           RETURNING id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at"
    )
    .bind(&req.name)
    .bind(&req.task_type)
    .bind(&req.cron_expression)
    .bind(enabled)
    .bind(&config)
    .bind(next_run_at)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::success(task, "server.task.created")),
    )
        .into_response())
}

/// PUT /api/system/scheduled-tasks/{id}：更新任务（COALESCE 增量覆盖），
/// 校验口径与创建一致；系统内置任务拒绝，不存在返回 404。
pub async fn update_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
    AppJson(req): AppJson<ScheduledTaskUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;
    if let Some(ref task_type) = req.task_type {
        validate_task_type(task_type)?;
    }
    let now = Utc::now();
    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;

    ensure_not_system_task(&mut tx, id).await?;

    // 每次更新都按“更新后的最终类型 + 最终配置”校验：仅改类型但未提交
    // config 时检查旧 config，仅改 config 时沿用旧类型，改 cron/启停也
    // 不会让库中已有的非法 days 继续绕过写入口。
    let (current_type, current_config) = sqlx::query_as::<_, (String, serde_json::Value)>(
        "SELECT task_type, config FROM scheduled_tasks WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let effective_type = req.task_type.as_deref().unwrap_or(&current_type);
    let effective_config = req.config.as_ref().unwrap_or(&current_config);
    validate_cleanup_days(effective_type, effective_config)?;

    let next_run_at = if let Some(ref cron_expr) = req.cron_expression {
        let cron_expr_clone = cron_expr.clone();
        match tokio::task::spawn_blocking(move || calculate_next_run(&cron_expr_clone)).await {
            Ok(Ok(next_run)) => Some(next_run),
            Ok(Err(e)) => {
                return Err(AppError::Validation(
                    msg("server.task.cron_invalid").with("error", e),
                ));
            }
            Err(e) => {
                return Err(AppError::Internal(
                    msg("server.task.cron_validate_task_failed").with("error", e),
                ));
            }
        }
    } else {
        None
    };

    let result = sqlx::query(
        r"UPDATE scheduled_tasks SET
           name = COALESCE($1, name),
           task_type = COALESCE($2, task_type),
           cron_expression = COALESCE($3, cron_expression),
           enabled = COALESCE($4, enabled),
           config = COALESCE($5, config),
           next_run_at = COALESCE($6, next_run_at),
           updated_at = $7
           WHERE id = $8",
    )
    .bind(&req.name)
    .bind(&req.task_type)
    .bind(&req.cron_expression)
    .bind(req.enabled)
    .bind(&req.config)
    .bind(next_run_at)
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(msg("server.task.not_found")));
    }

    let task: ScheduledTask = sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at FROM scheduled_tasks WHERE id = $1"
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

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

    ensure_not_system_task(&mut tx, id).await?;

    sqlx::query("DELETE FROM scheduled_tasks WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(foims_common::ok_json((), "server.task.deleted"))
}

/// POST /api/system/scheduled-tasks/{id}/toggle：启用/禁用任务；系统内置任务拒绝。
pub async fn toggle_scheduled_task(
    State(state): State<Arc<AppState>>,
    _sysadmin: SysAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;

    ensure_not_system_task(&mut tx, id).await?;

    sqlx::query("UPDATE scheduled_tasks SET enabled = NOT enabled, updated_at = $1 WHERE id = $2")
        .bind(Utc::now())
        .bind(id)
        .execute(&mut *tx)
        .await?;

    let task: ScheduledTask = sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at FROM scheduled_tasks WHERE id = $1"
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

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
            "UPDATE scheduled_tasks SET last_run_at = $1, next_run_at = $2, last_result = $3, updated_at = $1 WHERE id = $4",
        )
        .bind(start_time)
        .bind(effective_next_run)
        // last_result 与到期派发路径同口径存执行状态（success/failed），
        // 任务结果消息仅进 task_logs.details 由前端按 key+params 翻译
        .bind(summary.status)
        .bind(id)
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
    fn 创建更新校验_days任务仅缺失时默认通过() {
        for task_type in DAYS_CONFIG_TASK_TYPES {
            assert!(validate_cleanup_days(task_type, &serde_json::json!({})).is_ok());
            assert!(validate_cleanup_days(task_type, &serde_json::json!({"days": 1})).is_ok());
            assert!(validate_cleanup_days(task_type, &serde_json::json!({"days": 3650})).is_ok());
            for invalid in [
                serde_json::Value::Null,
                serde_json::json!("30"),
                serde_json::json!(30.0),
                serde_json::json!(0),
                serde_json::json!(3651),
            ] {
                assert!(
                    validate_cleanup_days(task_type, &serde_json::json!({"days": invalid}))
                        .is_err(),
                    "{task_type} 应拒绝 {invalid}"
                );
            }
        }
    }

    #[test]
    fn 创建更新校验_其他任务不解释days() {
        assert!(validate_cleanup_days("backup", &serde_json::json!({"days": null})).is_ok());
        assert!(validate_cleanup_days("mac_sync", &serde_json::json!([])).is_ok());
    }
}
