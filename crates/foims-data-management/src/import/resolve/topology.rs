//! 拓扑连接、成员端口与多态端点解析。

use super::*;
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;

impl Resolver {
    /// 解析成员行所指向的拓扑连接，并校验设备、端口与 side 的归属。
    pub(super) async fn resolve_topology_connection(
        &mut self,
        conn: &mut PgConnection,
        cells: &HashMap<String, String>,
        table: &str,
        row_no: usize,
        own_col: &str,
    ) -> DataResult<String> {
        let source = cells.get("source_device").cloned().unwrap_or_default();
        let target = cells.get("target_device").cloned().unwrap_or_default();
        let conn_type = cells.get("connection_type").cloned().unwrap_or_default();
        let source_port = cells.get("source_port").cloned().unwrap_or_default();
        let target_port = cells.get("target_port").cloned().unwrap_or_default();
        if conn_type != "logical" {
            // 成员表只承载逻辑链路聚合；物理连接没有成员语义，也不应占用
            // topology_connection_members.device_port_id 的全局唯一索引。
            return Err(invalid_member(table, row_no, "connection_type"));
        }
        let miss = |value: &str, column: &str| {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                column,
                value,
            )
        };

        let source_id = self
            .resolve_device(conn, &source)
            .await
            .map_err(|e| contextual_lookup_error(e, table, row_no, "source_device", &source))?
            .ok_or_else(|| miss(&source, "source_device"))?;
        let target_id = self
            .resolve_device(conn, &target)
            .await
            .map_err(|e| contextual_lookup_error(e, table, row_no, "target_device", &target))?
            .ok_or_else(|| miss(&target, "target_device"))?;

        // 与真实部分唯一索引一致：逻辑连接只按无序设备对；物理连接还要
        // 匹配有方向的端口组合。label 不参与匹配。
        let connection_cache_key = if conn_type == "logical" {
            cache_key(&["topology", &source_id, &target_id, &conn_type])
        } else {
            let source_port_hint = cells.get("source_port").cloned().unwrap_or_default();
            let target_port_hint = cells.get("target_port").cloned().unwrap_or_default();
            cache_key(&[
                "topology",
                &source_id,
                &target_id,
                &conn_type,
                &source_port_hint,
                &target_port_hint,
            ])
        };
        if let Some((id, endpoints)) = self.connection_keys.get(&connection_cache_key) {
            return self
                .validate_topology_member(conn, cells, table, row_no, id.clone(), endpoints.clone())
                .await;
        }
        let connection = if conn_type == "logical" {
            let row: Option<(String, String, String)> = sqlx::query_as(
                r"SELECT id::text, source_device_id::text, target_device_id::text
                   FROM topology_connections
                   WHERE connection_type = 'logical'
                     AND LEAST(source_device_id, target_device_id) = LEAST($1::uuid, $2::uuid)
                     AND GREATEST(source_device_id, target_device_id) = GREATEST($1::uuid, $2::uuid)
                   ORDER BY created_at LIMIT 1",
            )
            .bind(&source_id)
            .bind(&target_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            row.map(|(id, s, t)| {
                (
                    id,
                    ConnectionEndpoints {
                        source_device_id: s,
                        target_device_id: t,
                    },
                )
            })
        } else if conn_type == "physical" {
            let source_port_id = self
                .resolve_optional_named_port(conn, &source_port, &source_id)
                .await
                .map_err(|e| {
                    contextual_lookup_error(e, table, row_no, "source_port", &source_port)
                })?;
            let target_port_id = self
                .resolve_optional_named_port(conn, &target_port, &target_id)
                .await
                .map_err(|e| {
                    contextual_lookup_error(e, table, row_no, "target_port", &target_port)
                })?;
            let row: Option<(String, String, String)> = sqlx::query_as(
                r"SELECT id::text, source_device_id::text, target_device_id::text
                   FROM topology_connections
                   WHERE connection_type = 'physical'
                     AND ((source_device_id = $1::uuid
                           AND source_device_port_id IS NOT DISTINCT FROM $3::uuid
                           AND target_device_id = $2::uuid
                           AND target_device_port_id IS NOT DISTINCT FROM $4::uuid)
                       OR (source_device_id = $2::uuid
                           AND source_device_port_id IS NOT DISTINCT FROM $4::uuid
                           AND target_device_id = $1::uuid
                           AND target_device_port_id IS NOT DISTINCT FROM $3::uuid))
                   ORDER BY created_at LIMIT 1",
            )
            .bind(&source_id)
            .bind(&target_id)
            .bind(&source_port_id)
            .bind(&target_port_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            row.map(|(id, s, t)| {
                (
                    id,
                    ConnectionEndpoints {
                        source_device_id: s,
                        target_device_id: t,
                    },
                )
            })
        } else {
            return Err(ref_error(
                "server.import_export.field_not_allowed",
                table,
                row_no,
                "connection_type",
                &conn_type,
            ));
        };

        let Some((id, endpoints)) = connection else {
            return Err(miss(
                cells.get(own_col).map(String::as_str).unwrap_or_default(),
                own_col,
            ));
        };
        self.connection_keys
            .insert(connection_cache_key, (id.clone(), endpoints.clone()));
        self.validate_topology_member(conn, cells, table, row_no, id, endpoints)
            .await
    }

    /// 校验成员设备属于连接对应端，且成员端口属于该设备。
    pub(super) async fn validate_topology_member(
        &mut self,
        conn: &mut PgConnection,
        cells: &HashMap<String, String>,
        table: &str,
        row_no: usize,
        connection_id: String,
        endpoints: ConnectionEndpoints,
    ) -> DataResult<String> {
        let miss = |value: &str, column: &str| {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                column,
                value,
            )
        };
        let device_id = cells.get("device").cloned().unwrap_or_default();
        let resolved_device_id = self
            .resolve_device(conn, &device_id)
            .await
            .map_err(|e| contextual_lookup_error(e, table, row_no, "device", &device_id))?
            .ok_or_else(|| miss(&device_id, "device"))?;
        let side = cells.get("side").cloned().unwrap_or_default();
        let expected_device = match side.as_str() {
            "source" => &endpoints.source_device_id,
            "target" => &endpoints.target_device_id,
            _ => return Err(invalid_member(table, row_no, "side")),
        };
        if expected_device != &resolved_device_id {
            return Err(invalid_member(table, row_no, "device"));
        }

        let port_path = cells.get("port").cloned().unwrap_or_default();
        let Some((room, device, port_name)) = names::split_device_scoped(&port_path) else {
            return Err(ref_error(
                "server.import_export.invalid_ref_format",
                table,
                row_no,
                "port",
                &port_path,
            ));
        };
        let port_device_path = format!("{room}/{device}");
        let port_device_id = self
            .resolve_device(conn, &port_device_path)
            .await
            .map_err(|e| contextual_lookup_error(e, table, row_no, "port", &port_path))?
            .ok_or_else(|| miss(&port_path, "port"))?;
        if port_device_id != resolved_device_id {
            return Err(invalid_member(table, row_no, "port"));
        }
        let port_id = self
            .resolve_interface(conn, &port_device_id, port_name)
            .await
            .map_err(|e| contextual_lookup_error(e, table, row_no, "port", &port_path))?
            .ok_or_else(|| miss(&port_path, "port"))?;
        if self.port_devices.get(&port_id) != Some(&resolved_device_id) {
            return Err(invalid_member(table, row_no, "port"));
        }

        Ok(connection_id)
    }

    /// 成员表中的源/目标端口是 Info 列：物理连接用于定位，空串表示 NULL。
    pub(super) async fn resolve_optional_named_port(
        &mut self,
        conn: &mut PgConnection,
        value: &str,
        expected_device_id: &str,
    ) -> DataResult<Option<String>> {
        if value.is_empty() {
            return Ok(None);
        }
        let Some((room, device, port)) = names::split_device_scoped(value) else {
            return Err(DataError::Validation(msg(
                "server.import_export.invalid_ref_format",
            )));
        };
        let device_id = self
            .resolve_device(conn, &format!("{room}/{device}"))
            .await?
            .ok_or_else(|| DataError::Validation(msg("server.import_export.ref_not_found")))?;
        if device_id != expected_device_id {
            return Err(DataError::Validation(msg(
                "server.visualization.connection_ports_invalid",
            )));
        }
        let port_id = self
            .resolve_interface(conn, &device_id, port)
            .await?
            .ok_or_else(|| DataError::Validation(msg("server.import_export.ref_not_found")))?;
        Ok(Some(port_id))
    }

    /// 跳接线路多态端点解析。
    pub(super) async fn resolve_endpoint(
        &mut self,
        conn: &mut PgConnection,
        kind: &str,
        value: &str,
    ) -> DataResult<String> {
        let not_found = || DataError::Validation(msg("server.import_export.ref_not_found"));
        match kind {
            "device_interface" => {
                let Some((room, device, ident)) = names::split_device_scoped(value) else {
                    return Err(not_found());
                };
                let device_id = self
                    .resolve_device(conn, &format!("{room}/{device}"))
                    .await?
                    .ok_or_else(not_found)?;
                self.resolve_interface(conn, &device_id, ident)
                    .await?
                    .ok_or_else(not_found)
            }
            "net_outlet" => self
                .cached_lookup(
                    conn,
                    cache_key(&["byname", "net_outlets", "name", value]),
                    "SELECT id::text FROM net_outlets WHERE name = $1".to_string(),
                    vec![value.to_string()],
                )
                .await?
                .ok_or_else(not_found),
            "patch_panel" => {
                let Some((room, cabinet, panel)) = names::split_cabinet_scoped(value) else {
                    return Err(not_found());
                };
                self.cached_lookup(
                    conn,
                    cache_key(&["patchpanel", room, cabinet, panel]),
                    r"SELECT pp.id::text
                       FROM patch_panels pp
                       JOIN cabinets c ON c.id = pp.cabinet_id
                       JOIN rooms r ON r.id = c.room_id
                       WHERE r.name = $1 AND c.name = $2 AND pp.name = $3"
                        .to_string(),
                    vec![room.to_string(), cabinet.to_string(), panel.to_string()],
                )
                .await?
                .ok_or_else(not_found)
            }
            _ => Err(DataError::Validation(
                msg("server.import_export.unknown_endpoint_type").with("type", kind),
            )),
        }
    }
}
