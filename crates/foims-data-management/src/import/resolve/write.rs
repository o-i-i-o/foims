//! 业务键规范化、冲突目标与 UPSERT SQL。
//!
//! 所有值仍以文本绑定并按 `TableMeta` 加类型转换；拓扑逻辑/物理连接的
//! 匹配差异和 interface_ips.source 的更新限制保持在本模块集中维护。

use super::key::topology_match;
use super::*;
use crate::import::rows::{TableMeta, udt_cast};
use crate::spec::TableSpec;
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;

/// 按业务键匹配已有行并写入：返回（落库行 id，true 表示更新了已有行，
/// false 表示新插入）。id 供落库后的专项校验（如功率容量）定位行。
pub async fn upsert_row(
    conn: &mut PgConnection,
    spec: &TableSpec,
    meta: &TableMeta,
    values: &ResolvedValues,
) -> DataResult<(String, bool)> {
    if spec.table == "positions" && values.get("cabinet_id").is_some_and(|v| v.is_none()) {
        // positions.cabinet_id 可空，而真实唯一约束对 NULL 采用 DISTINCT，
        // 无法为 NULL 业务键构造 ON CONFLICT 仲裁；保留最早行匹配。
        return upsert_existing_then_update(conn, spec, meta, values).await;
    }
    if spec.table == "snmp_events" {
        // snmp_events 为追加式事实表、无唯一约束，业务键仅用于近似判重，
        // 不能构造 ON CONFLICT 仲裁；按业务键匹配更新、未命中即插入
        return upsert_existing_then_update(conn, spec, meta, values).await;
    }
    if spec.table == "device_cdps"
        && values
            .get("neighbor_device_id")
            .is_some_and(|v| v.is_none())
    {
        // device_cdps.neighbor_device_id 可空且参与唯一键，NULL 行走
        // IS NOT DISTINCT FROM 匹配路径（同 positions.cabinet_id 口径）
        return upsert_existing_then_update(conn, spec, meta, values).await;
    }

    let target = conflict_target(spec, values)?;
    let insert_values = writable_values(spec, values);
    let cols: Vec<&str> = insert_values.keys().map(String::as_str).collect();
    let placeholders: Vec<String> = cols
        .iter()
        .enumerate()
        .map(|(i, col)| Ok(format!("${}::{}", i + 1, column_cast(meta, col)?)))
        .collect::<DataResult<Vec<_>>>()?;
    // 先尝试原子插入；仅命中本表真实业务键时 DO NOTHING。其它唯一约束
    //（如 MAC、CIDR、IP）仍会报错，不会被误当成业务键冲突吞掉。
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT {target} DO NOTHING RETURNING id::text",
        spec.table,
        cols.join(", "),
        placeholders.join(", "),
    );
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
    let mut query = qb.build_query_scalar::<String>().persistent(false);
    for value in insert_values.values() {
        query = query.bind(value);
    }
    if let Some(id) = query
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)?
    {
        return Ok((id, false));
    }

    // 冲突后在新语句中按同一业务键取回已提交行，再按主键更新。
    let existing_id = find_existing_id(conn, spec, meta, values)
        .await?
        .ok_or_else(|| DataError::Conflict(msg("server.db.conflict").with("table", spec.table)))?;
    update_by_id(conn, spec, meta, values, &existing_id).await?;
    Ok((existing_id, true))
}

/// 按主键更新业务键以外的列；没有可更新列时直接返回。
pub(super) async fn update_by_id(
    conn: &mut PgConnection,
    spec: &TableSpec,
    meta: &TableMeta,
    values: &ResolvedValues,
    existing_id: &str,
) -> DataResult<()> {
    let identity = identity_columns(spec, values);
    let updates = updatable_values(spec, values);
    let update_cols: Vec<&str> = updates
        .keys()
        .map(String::as_str)
        .filter(|c| !identity.contains(c))
        .collect();
    if update_cols.is_empty() {
        return Ok(());
    }
    let assignments = update_cols
        .iter()
        .enumerate()
        .map(|(i, col)| Ok(format!("{col} = ${}::{}", i + 1, column_cast(meta, col)?)))
        .collect::<DataResult<Vec<_>>>()?
        .join(", ");
    let sql = format!(
        "UPDATE {} SET {} WHERE id = ${}::uuid",
        spec.table,
        assignments,
        update_cols.len() + 1
    );
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
    let mut query = qb.build().persistent(false);
    for col in &update_cols {
        query = query.bind(updates.get(*col).cloned().flatten());
    }
    query = query.bind(existing_id);
    let result = query.execute(&mut *conn).await.map_err(DataError::from)?;
    if result.rows_affected() != 1 {
        return Err(DataError::Conflict(
            msg("server.db.conflict").with("table", spec.table),
        ));
    }
    Ok(())
}

/// 设备秘密字段（SNMP 与 IPMI 口令）在 CSV 导出时固定为空。
/// 更新已有行时省略空值，避免导出再导入误清凭据；插入新行时仍为 NULL。
pub(super) fn writable_values(spec: &TableSpec, values: &ResolvedValues) -> ResolvedValues {
    let mut filtered = values.clone();
    if spec.table == "devices" {
        for col in crate::spec::DEVICE_SECRET_COLUMNS {
            if filtered.get(*col).is_some_and(|value| value.is_none()) {
                filtered.remove(*col);
            }
        }
    }
    filtered
}

/// 更新已有行时额外排除的列：`interface_ips.source` 表示本实例的地址来源，
/// 跨实例新增时随 CSV 保留；同实例再次导入不得用文件中的来源覆盖现态。
pub(super) fn updatable_values(spec: &TableSpec, values: &ResolvedValues) -> ResolvedValues {
    let mut filtered = writable_values(spec, values);
    if spec.table == "interface_ips" {
        filtered.remove("source");
    }
    filtered
}

/// 不同连接类型的业务键不同：逻辑连接忽略主端口，物理连接包含端口。
pub(super) fn identity_columns(spec: &TableSpec, values: &ResolvedValues) -> Vec<&'static str> {
    if spec.table == "topology_connections" {
        let conn_type = values
            .get("connection_type")
            .cloned()
            .flatten()
            .unwrap_or_else(|| "physical".to_string());
        let mut identity = vec!["source_device_id", "target_device_id", "connection_type"];
        if conn_type == "physical" {
            identity.extend(["source_device_port_id", "target_device_port_id"]);
        }
        return identity;
    }
    spec.key.to_vec()
}

/// 列的绑定类型转换，元数据缺失属于规格漂移，不能静默按 text 处理。
pub(super) fn column_cast(meta: &TableMeta, col: &str) -> DataResult<String> {
    meta.columns
        .get(col)
        .map(|m| udt_cast(&m.udt))
        .ok_or_else(|| {
            DataError::Internal(msg("server.import_export.spec_missing").with("column", col))
        })
}

/// 返回与真实唯一索引完全对应的 ON CONFLICT 仲裁列/表达式。
/// 禁止仅凭 spec.key 猜测：拓扑是部分表达式索引，网段列顺序也与规格不同。
pub(super) fn conflict_target(spec: &TableSpec, values: &ResolvedValues) -> DataResult<String> {
    if spec.table == "topology_connections" {
        let conn_type = values
            .get("connection_type")
            .cloned()
            .flatten()
            .unwrap_or_else(|| "physical".to_string());
        let pair = "(LEAST(source_device_id, target_device_id), \
                    GREATEST(source_device_id, target_device_id)";
        return match conn_type.as_str() {
            "logical" => Ok(format!("{pair}) WHERE connection_type = 'logical'")),
            "physical" => Ok(format!(
                "{pair}, \
                 (CASE WHEN source_device_id <= target_device_id \
                       THEN source_device_port_id ELSE target_device_port_id END), \
                 (CASE WHEN source_device_id <= target_device_id \
                       THEN target_device_port_id ELSE source_device_port_id END)) \
                 WHERE connection_type = 'physical'"
            )),
            other => Err(DataError::Validation(
                msg("server.import_export.field_not_allowed")
                    .with("column", "connection_type")
                    .with("value", other),
            )),
        };
    }
    if spec.table == "network_cidrs" {
        return Ok("(name, network_region_id)".to_string());
    }
    if spec.key.is_empty() {
        return Err(DataError::Internal(
            msg("server.import_export.spec_missing").with("table", spec.table),
        ));
    }
    Ok(format!("({})", spec.key.join(", ")))
}

/// 无唯一约束可仲裁（snmp_events）或业务键含 NULL（positions.cabinet_id/
/// device_cdps.neighbor_device_id）的行：按业务键取最早已存在行更新，
/// 未命中即插入。
pub(super) async fn upsert_existing_then_update(
    conn: &mut PgConnection,
    spec: &TableSpec,
    meta: &TableMeta,
    values: &ResolvedValues,
) -> DataResult<(String, bool)> {
    if let Some(existing_id) = find_existing_id(conn, spec, meta, values).await? {
        update_by_id(conn, spec, meta, values, &existing_id).await?;
        return Ok((existing_id, true));
    }

    let insert_values = writable_values(spec, values);
    let cols: Vec<&str> = insert_values.keys().map(String::as_str).collect();
    let placeholders = cols
        .iter()
        .enumerate()
        .map(|(i, col)| Ok(format!("${}::{}", i + 1, column_cast(meta, col)?)))
        .collect::<DataResult<Vec<_>>>()?;
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({}) RETURNING id::text",
        spec.table,
        cols.join(", "),
        placeholders.join(", ")
    );
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
    let mut query = qb.build_query_scalar::<String>().persistent(false);
    for value in insert_values.values() {
        query = query.bind(value);
    }
    let id = query.fetch_one(&mut *conn).await.map_err(DataError::from)?;
    Ok((id, false))
}

/// 按业务键取回最早一行，只用于 DO NOTHING 或 NULL 机位分支。
pub(super) async fn find_existing_id(
    conn: &mut PgConnection,
    spec: &TableSpec,
    meta: &TableMeta,
    values: &ResolvedValues,
) -> DataResult<Option<String>> {
    if spec.table == "topology_connections" {
        let (matched, binds) = topology_match(values)?;
        let sql = format!(
            "SELECT id::text FROM topology_connections WHERE {matched} \
             ORDER BY created_at LIMIT 1"
        );
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
        let mut query = qb.build_query_scalar::<String>().persistent(false);
        for value in binds {
            query = query.bind(value);
        }
        return query
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from);
    }
    let mut where_sql = String::new();
    for (i, col) in spec.key.iter().enumerate() {
        if i > 0 {
            where_sql.push_str(" AND ");
        }
        let cast = column_cast(meta, col)?;
        where_sql.push_str(&format!("{col} IS NOT DISTINCT FROM ${}::{cast}", i + 1));
    }
    let sql = format!(
        "SELECT id::text FROM {} WHERE {where_sql} ORDER BY created_at LIMIT 1",
        spec.table
    );
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
    let mut query = qb.build_query_scalar::<String>().persistent(false);
    for col in spec.key {
        query = query.bind(values.get(*col).cloned().flatten());
    }
    query
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)
}
