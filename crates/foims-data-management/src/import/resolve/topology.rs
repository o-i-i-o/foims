//! 拓扑连接的端口归属与成员一致性校验。

use crate::spec::TableSpec;
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;

use super::ResolvedValues;
use crate::import::rows::CsvRow;

fn invalid_member(table: &str, row_no: usize, column: &str) -> DataError {
    DataError::Validation(
        msg("server.visualization.connection_ports_invalid")
            .with("table", table)
            .with("row", row_no)
            .with("column", column),
    )
}

/// 读取接口所属设备 UUID。
async fn interface_device(
    conn: &mut PgConnection,
    interface_id: &str,
) -> DataResult<Option<String>> {
    sqlx::query_scalar("SELECT device_id::text FROM device_interfaces WHERE id = $1::uuid")
        .bind(interface_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)
}

/// 解析后的拓扑行专项校验：端口必须属于对应设备，成员必须与所属逻辑连接匹配。
pub async fn validate_topology_row(
    conn: &mut PgConnection,
    spec: &TableSpec,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let read = |column: &str| values.get(column).cloned().flatten();
    match spec.table {
        "topology_connections" => {
            for (port_db, device_db, csv_col) in [
                (
                    "source_device_port_id",
                    "source_device_id",
                    "source_port_uuid",
                ),
                (
                    "target_device_port_id",
                    "target_device_id",
                    "target_port_uuid",
                ),
            ] {
                let Some(port_id) = read(port_db) else {
                    continue;
                };
                let expected_device = read(device_db);
                let actual_device = interface_device(conn, &port_id).await?;
                if actual_device.is_none() || actual_device != expected_device {
                    return Err(invalid_member(spec.table, row.row_no, csv_col));
                }
            }
        }
        "topology_connection_members" => {
            let connection_id = read("connection_id").ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.required_field_missing")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("column", "connection_uuid"),
                )
            })?;
            let record: Option<(String, String, String)> = sqlx::query_as(
                r"SELECT connection_type, source_device_id::text, target_device_id::text
                   FROM topology_connections WHERE id = $1::uuid",
            )
            .bind(&connection_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            let Some((connection_type, source_device, target_device)) = record else {
                return Err(DataError::Validation(
                    msg("server.import_export.ref_not_found")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("column", "connection_uuid")
                        .with("value", &connection_id),
                ));
            };
            if connection_type != "logical" {
                // 成员表只承载逻辑链路聚合；物理连接没有成员语义，也不应占用
                // topology_connection_members.device_port_id 的全局唯一索引。
                return Err(invalid_member(spec.table, row.row_no, "connection_uuid"));
            }
            let device_id = read("device_id").ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.required_field_missing")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("column", "device_uuid"),
                )
            })?;
            let side = read("side").unwrap_or_default();
            let expected_device = match side.as_str() {
                "source" => source_device,
                "target" => target_device,
                _ => return Err(invalid_member(spec.table, row.row_no, "side")),
            };
            if expected_device != device_id {
                return Err(invalid_member(spec.table, row.row_no, "device_uuid"));
            }
            let port_id = read("device_port_id").ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.required_field_missing")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("column", "port_uuid"),
                )
            })?;
            let actual_device = interface_device(conn, &port_id).await?;
            if actual_device.as_deref() != Some(device_id.as_str()) {
                return Err(invalid_member(spec.table, row.row_no, "port_uuid"));
            }
        }
        _ => {}
    }
    Ok(())
}
