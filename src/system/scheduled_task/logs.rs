//! 定时任务执行日志分页查询。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::TaskLog;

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
