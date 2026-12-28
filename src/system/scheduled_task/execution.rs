//! 手动立即执行及执行结果原子写回。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use foims_scheduler::{
    TaskContext, TaskExecutionSummary, calculate_next_run, execution_duration_ms,
    try_acquire_task_execution_lock,
};
use uuid::Uuid;

use crate::app_state::AppState;
use foims_auth::extractor::SysAdminUser;
use foims_common::{AppError, log_warn, msg};
use foims_models::ScheduledTask;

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
    let task_name = task.name;
    let task_type = task.task_type;
    // cron 同时供 'static 阻塞解析任务和结果更新的乐观比较使用；仅为
    // 这两个所有权边界复制一次，任务配置本身直接移入执行上下文。
    let cron_expr = task.cron_expression;
    let cron_for_parse = cron_expr.clone();

    let db_config = pool.db_config.clone();

    let ctx = TaskContext {
        pool: conn,
        config: task.config,
        db_config,
    };

    let result = state.task_registry.execute(&task_type, &ctx).await;

    let end_time = Utc::now();
    let duration = execution_duration_ms(start_time, end_time);
    let summary = TaskExecutionSummary::new(&task_type, &result);
    let next_run_at =
        match tokio::task::spawn_blocking(move || calculate_next_run(&cron_for_parse)).await {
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

    // 响应与 task_logs.details 共用同一结果分类和消息载荷构造；先取得
    // 响应载荷，下面即可把 details 的所有权交给 INSERT 绑定。
    let result_payload = summary.response_payload();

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
        .bind(sqlx::types::Json(summary.details))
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
        .bind(&cron_expr)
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

    Ok(foims_common::ok_json(
        serde_json::json!({ "result": result_payload }),
        "server.task.executed",
    ))
}
