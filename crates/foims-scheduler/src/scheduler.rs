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

mod dispatch;
mod next_run;
#[cfg(test)]
mod tests;

use dispatch::dispatch_due_tasks;
pub use next_run::sync_next_run_at;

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
