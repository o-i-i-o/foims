use super::*;

/// 为启用任务补齐 next_run_at；已有未来时间不推后，过期时间保留以便立即派发一次。
pub async fn sync_next_run_at(pool: &sqlx::PgPool) -> SchedulerResult<()> {
    let tasks: Vec<ScheduledTask> = sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at
         FROM scheduled_tasks WHERE enabled = true",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| SchedulerError::Database(msg("server.task.query_failed").with("error", e)))?;

    for task in tasks {
        if task.next_run_at.is_some() {
            continue;
        }
        let next = match calculate_next_run(&task.cron_expression) {
            Ok(next) => next,
            Err(e) => {
                log_error!(
                    "log.task.next_run_update_failed",
                    name = task.name,
                    error = error_message(&e).log_string()
                );
                continue;
            }
        };
        sqlx::query(
            "UPDATE scheduled_tasks SET next_run_at = $1 WHERE id = $2 AND next_run_at IS NULL",
        )
        .bind(next)
        .bind(task.id)
        .execute(pool)
        .await
        .map_err(|e| {
            SchedulerError::Database(msg("server.task.next_run_update_failed").with("error", e))
        })?;
    }
    Ok(())
}
