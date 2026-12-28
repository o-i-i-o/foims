//! 定时任务管理接口。
//!
//! CRUD、手动执行与日志查询分别位于子模块；任务行锁、cron 校验和调度器
//! 唤醒是写操作共享的内部辅助。

mod crud;
mod execution;
mod logs;

pub use crud::{
    create_scheduled_task, delete_scheduled_task, get_scheduled_task, get_scheduled_tasks,
    get_task_types, toggle_scheduled_task, update_scheduled_task,
};
pub use execution::run_scheduled_task_now;
pub use logs::get_task_logs;

use chrono::Utc;
use foims_common::AppError;
use foims_common::msg;
use foims_models::ScheduledTask;
use foims_scheduler::calculate_next_run;
use uuid::Uuid;

use crate::app_state::AppState;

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

#[cfg(test)]
mod tests {
    use crate::system::task_catalog::task_type_infos;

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
