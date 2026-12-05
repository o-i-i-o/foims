//! 手动执行与调度执行共用的结果分类、耗时和日志载荷构造。

use chrono::{DateTime, Utc};
use foims_common::AppMessage;
use serde_json::{Value, json};

use crate::error::SchedulerResult;
use crate::scheduler::error_message;

/// AppMessage → 任务日志 details 载荷：`{"key", "params"?}`。
///
/// 与通知 content 的 key+params 结构对齐：前端按 key 翻译、params 插值；
/// 无参数时省略 params 字段。
pub fn message_payload(message: &AppMessage) -> Value {
    match message.params_map() {
        Some(params) => json!({ "key": message.key(), "params": params }),
        None => json!({ "key": message.key() }),
    }
}

/// 一次任务执行的统一结果视图。
///
/// `details` 用于 task_logs.details，`log_text` 用于服务端日志，
/// `response_payload` 用于手动执行 API；事务边界和状态写回仍由各调用方决定。
pub struct TaskExecutionSummary {
    pub status: &'static str,
    pub details: Value,
    pub log_text: String,
    result_message: AppMessage,
    succeeded: bool,
}

impl TaskExecutionSummary {
    /// 从执行器结果构造统一视图，`task_type` 仅写入审计详情。
    pub fn new(task_type: &str, result: &SchedulerResult<AppMessage>) -> Self {
        let (status, detail_field, result_message) = match result {
            Ok(message) => ("success", "message", message.clone()),
            Err(error) => ("failed", "error", error_message(error)),
        };
        let details = json!({
            detail_field: message_payload(&result_message),
            "task_type": task_type,
        });
        Self {
            status,
            details,
            log_text: result_message.log_string(),
            result_message,
            succeeded: result.is_ok(),
        }
    }

    /// 手动执行响应：成功为 `{"ok": ...}`，失败为 `{"err": ...}`。
    pub fn response_payload(&self) -> Value {
        if self.succeeded {
            json!({ "ok": message_payload(&self.result_message) })
        } else {
            json!({ "err": message_payload(&self.result_message) })
        }
    }
}

/// 统一毫秒耗时口径：时钟回拨按 0 处理，超长耗时饱和到 i32::MAX。
pub fn execution_duration_ms(started_at: DateTime<Utc>, ended_at: DateTime<Utc>) -> i32 {
    (ended_at - started_at)
        .num_milliseconds()
        .clamp(0, i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use foims_common::msg;

    #[test]
    fn 成功结果_统一审计与响应结构() {
        let result = Ok(msg("server.task.done").with("count", 2));
        let summary = TaskExecutionSummary::new("cleanup", &result);
        assert_eq!(summary.status, "success");
        assert_eq!(
            summary.details,
            json!({
                "message": {"key": "server.task.done", "params": {"count": "2"}},
                "task_type": "cleanup"
            })
        );
        assert_eq!(
            summary.response_payload(),
            json!({"ok": {"key": "server.task.done", "params": {"count": "2"}}})
        );
    }

    #[test]
    fn 失败结果_统一审计与响应结构() {
        let result = Err(crate::SchedulerError::Execution(msg("server.task.failed")));
        let summary = TaskExecutionSummary::new("backup", &result);
        assert_eq!(summary.status, "failed");
        assert_eq!(
            summary.details,
            json!({
                "error": {"key": "server.task.failed"},
                "task_type": "backup"
            })
        );
        assert_eq!(
            summary.response_payload(),
            json!({"err": {"key": "server.task.failed"}})
        );
    }

    #[test]
    fn 耗时_负数归零且超长饱和() {
        let start = DateTime::from_timestamp(1_700_000_000, 0).unwrap_or_default();
        let earlier = start - chrono::Duration::seconds(1);
        assert_eq!(execution_duration_ms(start, earlier), 0);
        let later = start + chrono::Duration::days(365);
        assert_eq!(execution_duration_ms(start, later), i32::MAX);
    }
}
