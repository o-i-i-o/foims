//! JWT 请求提取、吊销黑名单与过期记录清理。

use uuid::Uuid;

// 从 axum 请求 parts 中提取令牌（优先从 Cookie，其次从 Authorization 头）
#[must_use]
pub fn extract_token_from_parts(parts: &axum::http::request::Parts) -> Option<String> {
    if let Some(token) = extract_cookie_from_parts(parts, "access_token")
        && !token.is_empty()
    {
        return Some(token);
    }

    // 回退到 Authorization 头（用于向后兼容或 API 调用）
    parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|auth_str| {
            if auth_str.starts_with("Bearer ") {
                // "Bearer "（空令牌）视为未携带令牌，而非返回空串
                //（A-11：空串令牌应走未认证路径而不是进入验签）
                auth_str
                    .strip_prefix("Bearer ")
                    .filter(|token| !token.is_empty())
                    .map(std::string::ToString::to_string)
            } else {
                None
            }
        })
}

#[must_use]
pub fn extract_cookie_from_parts(parts: &axum::http::request::Parts, name: &str) -> Option<String> {
    let cookie_header = parts.headers.get(axum::http::header::COOKIE)?;
    let cookie_str = cookie_header.to_str().ok()?;
    let prefix = format!("{name}=");
    for cookie_pair in cookie_str.split(';') {
        let pair = cookie_pair.trim();
        if let Some(rest) = pair.strip_prefix(&prefix) {
            let value = rest.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn get_client_info_from_parts(parts: &axum::http::request::Parts) -> (String, String) {
    let ip_address = foims_common::net::get_real_ip_from_parts(parts);
    let user_agent = foims_common::net::get_user_agent_from_parts(parts);
    (ip_address, user_agent)
}

// Token 黑名单

pub async fn is_token_revoked<'e, E>(executor: E, token: &str) -> Result<bool, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let token_hash = foims_common::net::generate_token_hash(token);

    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM revoked_tokens WHERE token_hash = $1 AND expiry > NOW()",
    )
    .bind(&token_hash)
    .fetch_one(executor)
    .await?;

    Ok(count > 0)
}

/// 校验用户存在性：存在返回 Some(uid)，不存在/未提供返回 None
///（撤销令牌与操作日志写入共用，避免引用已删除用户导致 FK 报错）
pub(crate) async fn resolve_valid_user_id<'e, E>(
    executor: E,
    user_id: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    if let Some(uid) = user_id {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1)")
            .bind(uid)
            .fetch_one(executor)
            .await?;
        if exists { Ok(Some(uid)) } else { Ok(None) }
    } else {
        Ok(None)
    }
}

pub async fn revoke_token(
    conn: &mut sqlx::PgConnection,
    token: &str,
    user_id: Option<Uuid>,
    expiry: chrono::DateTime<chrono::Utc>,
) -> Result<(), sqlx::Error> {
    let token_hash = foims_common::net::generate_token_hash(token);
    let valid_user_id = resolve_valid_user_id(&mut *conn, user_id).await?;

    sqlx::query("INSERT INTO revoked_tokens (token_hash, user_id, expiry) VALUES ($1, $2, $3)")
        .bind(&token_hash)
        .bind(valid_user_id)
        .bind(expiry)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

pub async fn cleanup_expired_revoked_tokens(pool: &sqlx::PgPool) -> Result<u64, sqlx::Error> {
    let result = sqlx::query("DELETE FROM revoked_tokens WHERE expiry < NOW()")
        .execute(pool)
        .await?;

    let deleted_count = result.rows_affected();
    if deleted_count > 0 {
        // 仅供 token_cleanup 定时任务调用，例行日志降为 debug 避免刷屏
        foims_common::log_debug!("log.token.revoked_cleaned", count = deleted_count);
    }

    Ok(deleted_count)
}
