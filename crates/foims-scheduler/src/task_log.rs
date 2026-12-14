//! 任务执行日志记录。

use chrono::Utc;
use foims_common::{AppMessage, log_warn};
use uuid::Uuid;

use crate::execution_result::{execution_duration_ms, message_payload};

/// 记录任务执行日志
///
/// `started_at` 为执行器开始执行的真实时刻（调用方在执行前取
/// `Utc::now()`），结束时刻与耗时在本函数内按当前时间计算，
/// 保证审计数据（start_time/end_time/duration）真实反映执行区间。
///
/// `details` 为 [`AppMessage`]（成功时为执行器返回的结果消息，失败时为
/// 错误消息），以 key+params 结构落库，由前端负责翻译展示。
pub async fn log_task_execution(
    pool: &sqlx::PgPool,
    task_name: &str,
    status: &str,
    details: &AppMessage,
    started_at: chrono::DateTime<Utc>,
) {
    let end_time = Utc::now();
    let duration = execution_duration_ms(started_at, end_time);
    if let Err(e) = sqlx::query(
        r"INSERT INTO task_logs (id, task_name, status, details, start_time, end_time, duration)
           VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::new_v4())
    .bind(task_name)
    .bind(status)
    .bind(sqlx::types::Json(
        serde_json::json!({ "message": message_payload(details) }),
    ))
    .bind(started_at)
    .bind(end_time)
    .bind(duration)
    .execute(pool)
    .await
    {
        log_warn!("log.task.log_record_failed", error = e);
    }
}
