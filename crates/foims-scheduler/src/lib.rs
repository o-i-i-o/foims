//! FOIMS 定时任务：基于 tokio-cron-scheduler 的调度基础设施。

// 测试代码允许 unwrap/expect（AGENTS.md「测试代码除外」）；生产代码仍由
// workspace lints + CI `-D warnings` 强制禁止。cfg(test) 仅作用于测试构建。
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod cron;
pub mod error;
pub mod execution_result;
pub mod executor;
pub mod scheduler;
pub mod task_lock;
pub mod task_log;

pub use cron::calculate_next_run;
pub use error::{SchedulerError, SchedulerResult};
pub use execution_result::{TaskExecutionSummary, execution_duration_ms, message_payload};
pub use executor::{TaskExecutor, TaskRegistry, TaskRegistryRef};
pub use scheduler::{RunningScheduler, SchedulerState, error_message};
pub use task_lock::{TaskExecutionLock, task_advisory_lock_key, try_acquire_task_execution_lock};
pub use task_log::{log_task_execution, sync_user_tasks_from_db};

/// 任务执行上下文。
///
/// 数据库配置真身位于 foims-common；任务行与日志行模型由 foims-models 直接提供。
pub struct TaskContext {
    pub pool: sqlx::PgPool,
    pub config: serde_json::Value,
    pub db_config: foims_common::config::DatabaseConfig,
}
