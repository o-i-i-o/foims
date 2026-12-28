use super::*;

/// 按 `(类型, UUID)` 全局字典序锁定端点；调用方可同时传入链路的新旧端点。
/// 实际 SQL 与排序去重由 common 提供，供 CSV 和可视化候选接受共用。
pub(super) async fn lock_endpoints_in_order(
    tx: &mut sqlx::PgConnection,
    endpoints: &mut [(&str, Uuid)],
) -> Result<(), AppError> {
    foims_common::db::lock_cable_link_endpoints(tx, endpoints).await
}

/// 按固定规范序锁定链路两端点；A/B 已由调用方规范化，重复端点已排除。
pub(super) async fn lock_link_endpoints(
    tx: &mut sqlx::PgConnection,
    a_type: &str,
    a_id: Uuid,
    b_type: &str,
    b_id: Uuid,
) -> Result<(), AppError> {
    let mut endpoints = [(a_type, a_id), (b_type, b_id)];
    lock_endpoints_in_order(tx, &mut endpoints).await
}

/// 锁定一批待删除的设备网口。PostgreSQL 会先排序再逐行加锁，
/// 与链路事务的单端点锁及其他批量删除保持同一 UUID 顺序。
pub(crate) async fn lock_device_interface_rows(
    tx: &mut sqlx::PgConnection,
    interface_ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    if interface_ids.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM device_interfaces \
         WHERE id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(interface_ids)
    .fetch_all(&mut *tx)
    .await?;
    Ok(rows.len() as u64)
}

/// 端点对重复（同 A/B 规范序端点已存在链路）→ 409 冲突。
pub(super) fn duplicate_link_error() -> AppError {
    AppError::Conflict(msg("server.db.conflict"))
}

/// cable_links 唯一约束冲突（并发写入竞态触发 DB 兜底）→ 409。
pub(super) fn map_cable_link_unique_violation(e: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(ref db_err) = e
        && db_err.is_unique_violation()
    {
        return duplicate_link_error();
    }
    AppError::from(e)
}
