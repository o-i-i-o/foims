use super::*;

/// 锁定单个端点行。
///
/// 链路写入统一按 `(endpoint_type, endpoint_id)` 字典序加锁，与
/// [`sort_endpoints`] 的规范序一致；删除方必须在清理链路或级联删除前
/// 使用同一顺序锁定全部相关端点，避免“清理链路后、级联删除前”插入新链路。
pub(crate) async fn lock_endpoint_row(
    tx: &mut sqlx::PgConnection,
    endpoint_type: &str,
    endpoint_id: Uuid,
) -> Result<(), AppError> {
    let table = endpoint_table(endpoint_type)?;
    let mut builder = QueryBuilder::new("SELECT id FROM ");
    builder.push(table);
    builder.push(" WHERE id = ");
    builder.push_bind(endpoint_id);
    builder.push(" FOR UPDATE");
    let locked: Option<Uuid> = builder
        .build_query_scalar()
        .persistent(false)
        .fetch_optional(&mut *tx)
        .await?;
    if locked.is_none() {
        return Err(AppError::Validation(
            msg("server.cable_link.endpoint_not_found")
                .with("type", endpoint_type)
                .with("id", endpoint_id),
        ));
    }
    Ok(())
}

/// 按 `(类型, UUID)` 全局字典序锁定端点；调用方可同时传入链路的新旧端点。
pub(super) async fn lock_endpoints_in_order(
    tx: &mut sqlx::PgConnection,
    endpoints: &mut [(&str, Uuid)],
) -> Result<(), AppError> {
    endpoints.sort_unstable();
    let mut previous = None;
    for (endpoint_type, endpoint_id) in endpoints.iter().copied() {
        let current = (endpoint_type, endpoint_id);
        if previous == Some(current) {
            continue;
        }
        lock_endpoint_row(tx, endpoint_type, endpoint_id).await?;
        previous = Some(current);
    }
    Ok(())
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
