//! 调度器生命周期与统一到期任务派发。
//!
//! 所有用户/内置任务都以数据库行定义为准：`next_run_at` 决定到期，
//! 条件 UPDATE 原子认领，PostgreSQL 会话锁与“立即执行”互斥。
//! 不再为内置任务注册捕获 cron/config 的固定内存 Job。

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use chrono::Utc;
use foims_common::config::DatabaseConfig;
use foims_common::{AppMessage, log_debug, log_error, log_info, log_warn, msg};
use foims_models::ScheduledTask;
use tokio::sync::{Mutex as AsyncMutex, Notify, watch};
use tokio::task::JoinSet;

use crate::TaskContext;
use crate::cron::calculate_next_run;
use crate::error::{SchedulerError, SchedulerResult};
use crate::execution_result::{TaskExecutionSummary, execution_duration_ms};
use crate::executor::TaskRegistryRef;
use crate::task_lock::{TaskExecutionLock, try_acquire_task_execution_lock};

/// 无到期任务时的最长睡眠；保存/启停会通过 Notify 提前唤醒。
const DISPATCH_IDLE_SECS: u64 = 15;
/// 定期校正 next_run_at，覆盖运行期手工改库或启动时为空的行。
const NEXT_RUN_SYNC_SECS: u64 = 300;

/// 提取错误内部的 i18n 消息（避免拼接中文前缀导致文案泄漏到日志/数据库）。
pub fn error_message(e: &SchedulerError) -> AppMessage {
    match e {
        SchedulerError::Database(m)
        | SchedulerError::NotFound(m)
        | SchedulerError::Validation(m)
        | SchedulerError::Conflict(m)
        | SchedulerError::TaskNotFound(m)
        | SchedulerError::Execution(m)
        | SchedulerError::Internal(m) => m.clone(),
    }
}

/// 调度器构建状态。
pub struct SchedulerState {
    registry: TaskRegistryRef,
    pool: sqlx::PgPool,
    db_config: DatabaseConfig,
}

/// 派发任务执行映射的条目守卫（RAII）：Drop 时移除任务 id。
struct DispatchRunningGuard {
    running_map: Arc<Mutex<HashSet<uuid::Uuid>>>,
    task_id: uuid::Uuid,
}

impl Drop for DispatchRunningGuard {
    fn drop(&mut self) {
        let mut running = self
            .running_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        running.remove(&self.task_id);
    }
}

impl SchedulerState {
    pub async fn new(
        pool: sqlx::PgPool,
        db_config: DatabaseConfig,
        registry: TaskRegistryRef,
    ) -> SchedulerResult<Self> {
        Ok(Self {
            registry,
            pool,
            db_config,
        })
    }

    /// 启动统一派发循环；返回可唤醒和关闭的句柄。
    pub async fn start(self) -> SchedulerResult<RunningScheduler> {
        let notify = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let workers = Arc::new(AsyncMutex::new(JoinSet::new()));
        let dispatch = tokio::spawn(run_dispatch_loop(
            self.pool,
            self.registry,
            self.db_config,
            notify.clone(),
            shutdown_rx,
            workers.clone(),
        ));
        let handle = RunningScheduler {
            notify: notify.clone(),
            shutdown: shutdown_tx,
            dispatch: AsyncMutex::new(Some(dispatch)),
            workers,
        };
        log_info!("log.task.scheduler_started");
        Ok(handle)
    }
}

async fn run_dispatch_loop(
    pool: sqlx::PgPool,
    registry: TaskRegistryRef,
    db_config: DatabaseConfig,
    notify: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
    workers: Arc<AsyncMutex<JoinSet<()>>>,
) {
    let running_map = Arc::new(Mutex::new(HashSet::new()));
    let mut last_sync =
        std::time::Instant::now() - std::time::Duration::from_secs(NEXT_RUN_SYNC_SECS);

    loop {
        if *shutdown.borrow() {
            break;
        }
        if last_sync.elapsed().as_secs() >= NEXT_RUN_SYNC_SECS {
            if let Err(e) = sync_next_run_at(&pool).await {
                log_error!(
                    "log.task.sync_failed",
                    error = error_message(&e).log_string()
                );
            }
            last_sync = std::time::Instant::now();
        }

        dispatch_due_tasks(
            &pool,
            &registry,
            &db_config,
            running_map.clone(),
            &workers,
            &shutdown,
        )
        .await;
        // JoinSet 会保留已完成任务的返回值直到被回收；每轮派发后收割，
        // 避免长期运行的调度器为每次执行累积句柄和 JoinError 状态。
        let mut workers_guard = workers.lock().await;
        while let Some(result) = workers_guard.try_join_next() {
            log_join_error(result);
        }
        drop(workers_guard);

        tokio::select! {
            _ = notify.notified() => {}
            _ = tokio::time::sleep(std::time::Duration::from_secs(DISPATCH_IDLE_SECS)) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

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

/// 派发到期任务：进程内去重 + 跨实例会话锁 + 数据库条件认领。
async fn dispatch_due_tasks(
    pool: &sqlx::PgPool,
    registry: &TaskRegistryRef,
    db_config: &DatabaseConfig,
    running_map: Arc<Mutex<HashSet<uuid::Uuid>>>,
    workers: &Arc<AsyncMutex<JoinSet<()>>>,
    shutdown: &watch::Receiver<bool>,
) {
    let due: Vec<ScheduledTask> = match sqlx::query_as(
        "SELECT id, name, task_type, cron_expression, enabled, is_system, config, last_run_at, next_run_at, last_result, created_at, updated_at
         FROM scheduled_tasks
         WHERE enabled = true AND next_run_at IS NOT NULL AND next_run_at <= NOW()
         ORDER BY next_run_at ASC",
    )
    .fetch_all(pool)
    .await
    {
        Ok(tasks) => tasks,
        Err(e) => {
            log_error!("log.task.query_failed", error = e);
            return;
        }
    };

    for task in due {
        // 查询到期任务期间收到关闭通知时不再派发新执行；已启动的任务由
        // shutdown 在 JoinSet 中等待，任务行的 next_run_at 保持原值。
        if *shutdown.borrow() {
            break;
        }
        let newly_claimed = {
            let mut running = running_map
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            running.insert(task.id)
        };
        if !newly_claimed {
            continue;
        }
        let guard = DispatchRunningGuard {
            running_map: running_map.clone(),
            task_id: task.id,
        };
        let pool = pool.clone();
        let registry = registry.clone();
        let db_config = db_config.clone();
        // 执行 future 与派发循环共用受管 JoinSet：shutdown 在循环退出后
        // 继续 join_next，避免备份/日志写回等任务脱离调度器生命周期。
        let mut workers = workers.lock().await;
        workers.spawn(async move {
            // guard 随任务执行未来存活，结束或取消时自动移除进程内占用标记。
            let _guard = guard;
            if let Err(e) = dispatch_single_task(&pool, &registry, &db_config, task).await {
                log_error!("log.task.dispatch_failed", error = e);
            }
        });
    }
}

async fn dispatch_single_task(
    pool: &sqlx::PgPool,
    registry: &TaskRegistryRef,
    db_config: &DatabaseConfig,
    task: ScheduledTask,
) -> Result<(), sqlx::Error> {
    let Some(mut execution_lock) = try_acquire_task_execution_lock(pool, task.id).await? else {
        log_warn!("log.task.overlap_skipped", name = task.name);
        return Ok(());
    };

    let dispatch_result =
        dispatch_with_lock(pool, registry, db_config, &mut execution_lock, task).await;
    let release_result = execution_lock.release().await;
    match dispatch_result {
        Err(error) => {
            if let Err(unlock_error) = release_result {
                log_warn!("log.task.lock_release_failed", error = unlock_error);
            }
            Err(error)
        }
        Ok(()) => release_result,
    }
}

async fn dispatch_with_lock(
    pool: &sqlx::PgPool,
    registry: &TaskRegistryRef,
    db_config: &DatabaseConfig,
    execution_lock: &mut TaskExecutionLock,
    task: ScheduledTask,
) -> Result<(), sqlx::Error> {
    let claimed_at = Utc::now();
    let next_run = match tokio::task::spawn_blocking({
        let cron_expr = task.cron_expression.clone();
        move || calculate_next_run(&cron_expr)
    })
    .await
    {
        Ok(Ok(next)) => Some(next),
        Ok(Err(e)) => {
            log_error!(
                "log.task.next_run_update_failed",
                name = task.name,
                error = error_message(&e).log_string()
            );
            None
        }
        Err(e) => {
            log_error!("log.task.next_run_calc_task_failed", error = e);
            None
        }
    };
    // 非法 cron 按 1 小时退避，避免每分钟重复触发；正常 cron 从认领时刻计算。
    let effective_next_run = next_run.unwrap_or(claimed_at + chrono::Duration::hours(1));

    let mut claim_tx = execution_lock.begin().await?;
    // cron 与认领时读到的一致才推进 next_run_at；管理员在执行期间修改 cron
    // 会同时更新表达式和 next_run_at，不能被这次旧快照覆盖。
    let claimed = sqlx::query(
        "UPDATE scheduled_tasks SET next_run_at = $2
         WHERE id = $1 AND enabled = true AND cron_expression = $3
           AND next_run_at IS NOT NULL AND next_run_at <= NOW()",
    )
    .bind(task.id)
    .bind(effective_next_run)
    .bind(&task.cron_expression)
    .execute(&mut *claim_tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        claim_tx.rollback().await?;
        return Ok(());
    }
    claim_tx.commit().await?;

    let started_at = Utc::now();
    let routine_debug = registry.debug_routine_logs(&task.task_type);
    if routine_debug {
        log_debug!(
            "log.task.running",
            name = task.name,
            task_type = task.task_type
        );
    } else {
        log_info!(
            "log.task.running",
            name = task.name,
            task_type = task.task_type
        );
    }

    let ctx = TaskContext {
        pool: pool.clone(),
        config: task.config.clone(),
        db_config: db_config.clone(),
    };
    let result = registry.execute(&task.task_type, &ctx).await;
    let end_time = Utc::now();
    let summary = TaskExecutionSummary::new(&task.task_type, &result);
    let duration = execution_duration_ms(started_at, end_time);

    let mut write_tx = execution_lock.begin().await?;
    sqlx::query(
        r"INSERT INTO task_logs (id, task_name, status, details, start_time, end_time, duration)
           VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid::Uuid::new_v4())
    .bind(&task.name)
    .bind(summary.status)
    .bind(sqlx::types::Json(summary.details.clone()))
    .bind(started_at)
    .bind(end_time)
    .bind(duration)
    .execute(&mut *write_tx)
    .await?;

    sqlx::query("UPDATE scheduled_tasks SET last_run_at = $1, last_result = $2 WHERE id = $3")
        .bind(started_at)
        .bind(summary.status)
        .bind(task.id)
        .execute(&mut *write_tx)
        .await?;
    write_tx.commit().await?;

    if summary.status == "success" {
        if routine_debug {
            log_debug!(
                "log.task.completed",
                name = task.name,
                result = summary.log_text
            );
        } else {
            log_info!(
                "log.task.completed",
                name = task.name,
                result = summary.log_text
            );
        }
    } else {
        log_error!(
            "log.task.failed",
            name = task.name,
            error = summary.log_text
        );
    }
    Ok(())
}

/// 调度器句柄：唤醒立即扫描，关闭终止后台循环。
pub struct RunningScheduler {
    notify: Arc<Notify>,
    shutdown: watch::Sender<bool>,
    /// 派发循环单独持有：它不是执行任务，shutdown 先等它退出再排空 workers。
    dispatch: AsyncMutex<Option<tokio::task::JoinHandle<()>>>,
    workers: Arc<AsyncMutex<JoinSet<()>>>,
}

fn log_join_error(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result {
        log_warn!("log.task.shutdown_failed", error = error.to_string());
    }
}

impl RunningScheduler {
    pub fn wake(&self) {
        self.notify.notify_one();
    }

    pub async fn shutdown(&self) {
        if self.shutdown.send(true).is_err() {
            log_warn!(
                "log.task.shutdown_failed",
                error = "dispatch loop already stopped"
            );
        }
        let dispatch = self.dispatch.lock().await.take();
        if let Some(dispatch) = dispatch
            && let Err(error) = dispatch.await
        {
            log_warn!("log.task.shutdown_failed", error = error.to_string());
        }
        // 派发循环已退出，不会再向 JoinSet 添加任务；这里等待全部已启动
        // 执行 future（主程序另有整体超时，超时后运行时取消会触发 guard）。
        let mut workers = self.workers.lock().await;
        while let Some(result) = workers.join_next().await {
            log_join_error(result);
        }
        log_info!("log.task.shutdown_completed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_message_提取各变体内部消息() {
        let cases: Vec<SchedulerError> = vec![
            SchedulerError::Database(msg("server.a")),
            SchedulerError::NotFound(msg("server.b")),
            SchedulerError::Validation(msg("server.c")),
            SchedulerError::Conflict(msg("server.d")),
            SchedulerError::TaskNotFound(msg("server.e")),
            SchedulerError::Execution(msg("server.f")),
            SchedulerError::Internal(msg("server.g")),
        ];
        let expected = [
            "server.a", "server.b", "server.c", "server.d", "server.e", "server.f", "server.g",
        ];
        for (err, key) in cases.into_iter().zip(expected) {
            assert_eq!(error_message(&err).key(), key);
        }
    }

    #[test]
    fn error_message_保留动态参数() {
        let err = SchedulerError::Validation(
            msg("server.task.cron_expression_invalid").with("expression", "bad"),
        );
        let message = error_message(&err);
        assert_eq!(message.key(), "server.task.cron_expression_invalid");
        assert_eq!(message.params().len(), 1);
    }
}
