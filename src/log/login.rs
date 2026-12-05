//! 登录日志查询。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::LoginLog;

/// count 与 list 共用同一搜索条件；None 表示无搜索词。
fn push_search_filter(qb: &mut sqlx::QueryBuilder<sqlx::Postgres>, search_pattern: Option<&str>) {
    let Some(pattern) = search_pattern else {
        return;
    };
    qb.push(" WHERE (username ILIKE ")
        .push_bind(pattern)
        .push(" OR ip_address ILIKE ")
        .push_bind(pattern)
        .push(" OR user_agent ILIKE ")
        .push_bind(pattern)
        .push(")");
}

/// GET /api/logs/login：分页查询登录日志。
///
/// `search` 为 ILIKE 搜索词，匹配用户名、IP 与 UA。
pub async fn get_login_logs(
    State(state): State<Arc<AppState>>,
    // 与 admin_guard_middleware 的 /api/logs/** 角色矩阵一致：admin 或 auditor
    _viewer: foims_auth::extractor::AdminOrAuditorUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();

    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("username", "desc") => "ORDER BY username DESC, created_at DESC",
        ("username", _) => "ORDER BY username ASC, created_at DESC",
        ("ip_address", "desc") => "ORDER BY ip_address DESC, created_at DESC",
        ("ip_address", _) => "ORDER BY ip_address ASC, created_at DESC",
        ("success", "desc") => "ORDER BY success DESC, created_at DESC",
        ("success", _) => "ORDER BY success ASC, created_at DESC",
        ("created_at", "asc") => "ORDER BY created_at ASC",
        _ => "ORDER BY created_at DESC",
    };

    let search_pattern = foims_common::net::escape_like(&search);
    let conn = state.pool()?.get_conn();

    let pattern = (!search.is_empty()).then_some(search_pattern.as_str());

    let mut count_qb = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT COUNT(*) FROM login_logs");
    push_search_filter(&mut count_qb, pattern);
    let total: i64 = count_qb
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&conn)
        .await?;

    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT id, username, ip_address, user_agent, success, error_message, created_at::TIMESTAMPTZ FROM login_logs",
    );
    push_search_filter(&mut qb, pattern);
    // 排序段为白名单常量，经 push 拼接
    qb.push(" ").push(order_clause);
    qb.push(" LIMIT ").push_bind(page_size);
    qb.push(" OFFSET ").push_bind(offset);
    let logs = qb
        .build_query_as::<LoginLog>()
        .persistent(false)
        .fetch_all(&conn)
        .await?;

    Ok(foims_common::ok_json(
        paged_response(logs, total, &pagination),
        "server.logs.login_retrieved",
    ))
}
