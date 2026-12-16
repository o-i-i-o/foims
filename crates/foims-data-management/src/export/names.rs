//! 导出名称上下文加载与 UUID → 业务名称编码。

use crate::spec::Target;
use crate::types::{DataError, DataResult};
use foims_common::{log_warn, msg};
use serde_json::Value;
use sqlx::PgConnection;
use std::collections::HashMap;

/// 拓扑连接数据库行。
#[derive(sqlx::FromRow)]
pub(super) struct ConnectionRow {
    id: String,
    source_device_id: String,
    target_device_id: String,
    connection_type: String,
    source_device_port_id: Option<String>,
    target_device_port_id: Option<String>,
}

/// 拓扑连接导出所需的端点信息。
pub(super) struct ConnectionNames {
    pub(super) source_device_id: String,
    pub(super) target_device_id: String,
    pub(super) connection_type: String,
    pub(super) source_port_id: Option<String>,
    pub(super) target_port_id: Option<String>,
}

/// 名称上下文：导出时 UUID → 业务名称的映射集合。
#[derive(Default)]
pub(super) struct NameContext {
    /// 单列名称表：rooms / net_outlets / org_templates / device_templates / network_regions
    simple: HashMap<&'static str, HashMap<String, String>>,
    /// 组织节点：id → (parent_id, name)
    orgs: HashMap<String, (Option<String>, String)>,
    /// network_cidrs：id → (区域名, 网段名)
    cidrs: HashMap<String, (String, String)>,
    /// employees：id → 姓名（工位管理人引用导出）
    employees: HashMap<String, String>,
    /// 房间内名称表：workstations / cabinets：id → "房间/名称"
    room_scoped: HashMap<&'static str, HashMap<String, String>>,
    /// positions：id → "房间/机柜/机位名"
    positions: HashMap<String, String>,
    /// patch_panels：id → "房间/机柜/配线架名"
    patch_panels: HashMap<String, String>,
    /// devices：id → "房间/设备名"
    devices: HashMap<String, String>,
    /// device_nics：id → 网卡名
    nics: HashMap<String, String>,
    /// device_interfaces：id → (设备 id, 接口名)
    interfaces: HashMap<String, (String, String)>,
    /// topology_connections：id → 源/目标设备、类型与端口
    connections: HashMap<String, ConnectionNames>,
}

impl NameContext {
    /// 组织全路径（自根起 "/" 连接）。
    fn org_path(&self, id: &str) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut current = id;
        for _ in 0..1000 {
            let (parent, name) = self.orgs.get(current)?;
            parts.push(name);
            match parent {
                Some(parent) => current = parent,
                None => {
                    parts.reverse();
                    return Some(parts.join("/"));
                }
            }
        }
        // 深度超限视为脏数据（成环），按未找到处理
        None
    }

    /// 端口/接口统一编码为 "房间/设备名:端口名"（device_interfaces）。
    fn port_path(&self, id: &str) -> Option<String> {
        self.interface_path(id)
    }

    /// 接口编码为 "房间/设备名:接口名"。
    fn interface_path(&self, id: &str) -> Option<String> {
        let (device_id, name) = self.interfaces.get(id)?;
        Some(format!("{}:{}", self.devices.get(device_id)?, name))
    }

    fn simple_name(&self, table: &'static str, id: &str) -> Option<&String> {
        self.simple.get(table).and_then(|names| names.get(id))
    }

    fn device_name(&self, id: &str) -> Option<&String> {
        self.devices.get(id)
    }
}

/// 加载全部名称映射（各表数据量为运维规模，一次性载入内存）。
pub(super) async fn load_name_context(conn: &mut PgConnection) -> DataResult<NameContext> {
    let mut simple: HashMap<&'static str, HashMap<String, String>> = HashMap::new();
    for table in [
        "rooms",
        "net_outlets",
        "org_templates",
        "device_templates",
        "network_regions",
    ] {
        // 表名来自静态白名单，经 QueryBuilder push 拼接
        let rows: Vec<(String, String)> =
            sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT id::text, name FROM ")
                .push(table)
                .build_query_as()
                .persistent(false)
                .fetch_all(&mut *conn)
                .await?;
        simple.insert(table, rows.into_iter().collect());
    }

    let orgs: Vec<(String, Option<String>, String)> =
        sqlx::query_as("SELECT id::text, parent_id::text, name FROM organizations")
            .fetch_all(&mut *conn)
            .await?;

    let cidrs: Vec<(String, String, String)> = sqlx::query_as(
        r"SELECT c.id::text, r.name, c.name
           FROM network_cidrs c JOIN network_regions r ON r.id = c.network_region_id",
    )
    .fetch_all(&mut *conn)
    .await?;

    let employees: Vec<(String, String)> = sqlx::query_as("SELECT id::text, name FROM employees")
        .fetch_all(&mut *conn)
        .await?;

    let mut room_scoped: HashMap<&'static str, HashMap<String, String>> = HashMap::new();
    for table in ["workstations", "cabinets"] {
        // 表名来自静态白名单，经 QueryBuilder push 拼接
        let rows: Vec<(String, String)> = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r"SELECT t.id::text, r.name || '/' || t.name
               FROM ",
        )
        .push(table)
        .push(" t JOIN rooms r ON r.id = t.room_id")
        .build_query_as()
        .persistent(false)
        .fetch_all(&mut *conn)
        .await?;
        room_scoped.insert(table, rows.into_iter().collect());
    }

    let positions: Vec<(String, String)> = sqlx::query_as(
        r"SELECT p.id::text, r.name || '/' || c.name || '/' || p.name
           FROM positions p
           JOIN cabinets c ON c.id = p.cabinet_id
           JOIN rooms r ON r.id = c.room_id
           WHERE p.cabinet_id IS NOT NULL",
    )
    .fetch_all(&mut *conn)
    .await?;

    let patch_panels: Vec<(String, String)> = sqlx::query_as(
        r"SELECT pp.id::text, r.name || '/' || c.name || '/' || pp.name
           FROM patch_panels pp
           JOIN cabinets c ON c.id = pp.cabinet_id
           JOIN rooms r ON r.id = c.room_id",
    )
    .fetch_all(&mut *conn)
    .await?;

    let devices: Vec<(String, String)> = sqlx::query_as(
        r"SELECT d.id::text, r.name || '/' || d.name
           FROM devices d JOIN rooms r ON r.id = d.room_id",
    )
    .fetch_all(&mut *conn)
    .await?;

    let nics: Vec<(String, String)> = sqlx::query_as("SELECT id::text, name FROM device_nics")
        .fetch_all(&mut *conn)
        .await?;

    let interfaces: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id::text, device_id::text, name FROM device_interfaces")
            .fetch_all(&mut *conn)
            .await?;

    let connection_rows: Vec<ConnectionRow> = sqlx::query_as(
        r"SELECT id::text, source_device_id::text, target_device_id::text,
                 connection_type, source_device_port_id::text, target_device_port_id::text
           FROM topology_connections",
    )
    .fetch_all(&mut *conn)
    .await?;

    Ok(NameContext {
        simple,
        orgs: orgs.into_iter().map(|(i, p, n)| (i, (p, n))).collect(),
        cidrs: cidrs.into_iter().map(|(i, r, n)| (i, (r, n))).collect(),
        employees: employees.into_iter().collect(),
        room_scoped,
        positions: positions.into_iter().collect(),
        patch_panels: patch_panels.into_iter().collect(),
        devices: devices.into_iter().collect(),
        nics: nics.into_iter().collect(),
        interfaces: interfaces
            .into_iter()
            .map(|(i, d, n)| (i, (d, n)))
            .collect(),
        connections: connection_rows
            .into_iter()
            .map(|row| {
                (
                    row.id,
                    ConnectionNames {
                        source_device_id: row.source_device_id,
                        target_device_id: row.target_device_id,
                        connection_type: row.connection_type,
                        source_port_id: row.source_device_port_id,
                        target_port_id: row.target_device_port_id,
                    },
                )
            })
            .collect(),
    })
}

fn resolve_error(id: &str) -> DataError {
    DataError::Internal(msg("server.import_export.name_resolve_failed").with("id", id))
}

/// 行中外键 UUID → 名称。
pub(super) fn ref_to_csv(
    ctx: &NameContext,
    target: &Target,
    row: &Value,
    db_col: &str,
) -> DataResult<String> {
    let id = row.get(db_col).and_then(Value::as_str).unwrap_or_default();
    if id.is_empty() {
        return Ok(String::new());
    }
    let resolved = match target {
        Target::ByName { table, .. } => ctx
            .simple_name(table, id)
            .cloned()
            .ok_or_else(|| resolve_error(id))?,
        Target::OrgPath => ctx.org_path(id).ok_or_else(|| resolve_error(id))?,
        Target::Cidr => ctx
            .cidrs
            .get(id)
            .map(|(_, name)| name.clone())
            .ok_or_else(|| resolve_error(id))?,
        Target::EmployeeInRoomOrg => ctx
            .employees
            .get(id)
            .cloned()
            .ok_or_else(|| resolve_error(id))?,
        Target::RoomScoped { table } => ctx
            .room_scoped
            .get(*table)
            .and_then(|names| names.get(id))
            .cloned()
            .ok_or_else(|| resolve_error(id))?,
        Target::Position => ctx
            .positions
            .get(id)
            .cloned()
            .ok_or_else(|| resolve_error(id))?,
        Target::Device => ctx
            .device_name(id)
            .cloned()
            .ok_or_else(|| resolve_error(id))?,
        Target::DeviceNic => ctx.nics.get(id).cloned().ok_or_else(|| resolve_error(id))?,
        Target::DeviceInterface => ctx
            .interfaces
            .get(id)
            .map(|(_, name)| name.clone())
            .ok_or_else(|| resolve_error(id))?,
        Target::DevicePort => ctx.port_path(id).ok_or_else(|| resolve_error(id))?,
        Target::Endpoint { .. } => endpoint_to_csv(ctx, row, db_col)?,
        Target::TopologyConnection => {
            // 值由伴随列表达，本列输出可读回显
            ctx.connections
                .get(id)
                .map(|connection| {
                    // 关键字段（设备名）缺失时告警而非静默占位 "?"，
                    // 便于发现导出数据不完整的行
                    let name_of = |device_id: &str| match ctx.devices.get(device_id) {
                        Some(name) => name.as_str(),
                        None => {
                            log_warn!("log.import_export.export_ref_missing", id = device_id);
                            "?"
                        }
                    };
                    format!(
                        "{} -> {}",
                        name_of(&connection.source_device_id),
                        name_of(&connection.target_device_id)
                    )
                })
                .unwrap_or_default()
        }
    };
    Ok(resolved)
}

/// 跳接线路端点 UUID → 按端点类型的名称路径。
fn endpoint_to_csv(ctx: &NameContext, row: &Value, id_col: &str) -> DataResult<String> {
    let id = row.get(id_col).and_then(Value::as_str).unwrap_or_default();
    let endpoint_type = row
        .get(id_col.replace("_id", "_type"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let resolved = match endpoint_type {
        "device_interface" => ctx.interface_path(id),
        "net_outlet" => ctx.simple_name("net_outlets", id).cloned(),
        "patch_panel" => ctx.patch_panels.get(id).cloned(),
        _ => None,
    };
    resolved.ok_or_else(|| {
        DataError::Internal(
            msg("server.import_export.name_resolve_failed")
                .with("id", id)
                .with("type", endpoint_type),
        )
    })
}

/// 伴随列取值（Info 列不写库，导出时由其他映射推导）。
/// 引用 ID 非空但名称解析失败时记告警，避免行数据静默不完整。
pub(super) fn info_to_csv(
    ctx: &NameContext,
    table: &str,
    csv_col: &str,
    row: &Value,
) -> DataResult<String> {
    let id_of = |col: &str| -> &str { row.get(col).and_then(Value::as_str).unwrap_or_default() };
    // 引用 id 非空却解析不到名称 → 输出空串并告警
    let resolve_or_warn = |id: &str, name: Option<&str>| -> String {
        if !id.is_empty() && name.is_none() {
            log_warn!("log.import_export.export_ref_missing", id = id);
        }
        name.unwrap_or_default().to_string()
    };
    match (table, csv_col) {
        ("room_networks", "region_name") => {
            let subnet_id = id_of("subnet_id");
            Ok(resolve_or_warn(
                subnet_id,
                ctx.cidrs.get(subnet_id).map(|(region, _)| region.as_str()),
            ))
        }
        ("interface_ips", "device") => {
            let iface = id_of("device_interface_id");
            let device = ctx
                .interfaces
                .get(iface)
                .and_then(|(device_id, _)| ctx.devices.get(device_id));
            Ok(resolve_or_warn(iface, device.map(String::as_str)))
        }
        ("interface_ips", "region_name") => {
            let subnet_id = id_of("subnet_id");
            Ok(resolve_or_warn(
                subnet_id,
                ctx.cidrs.get(subnet_id).map(|(region, _)| region.as_str()),
            ))
        }
        ("topology_connection_members", "source_device") => {
            let connection_id = id_of("connection_id");
            let device = ctx
                .connections
                .get(connection_id)
                .and_then(|connection| ctx.devices.get(&connection.source_device_id));
            Ok(resolve_or_warn(connection_id, device.map(String::as_str)))
        }
        ("topology_connection_members", "target_device") => {
            let connection_id = id_of("connection_id");
            let device = ctx
                .connections
                .get(connection_id)
                .and_then(|connection| ctx.devices.get(&connection.target_device_id));
            Ok(resolve_or_warn(connection_id, device.map(String::as_str)))
        }
        ("topology_connection_members", "source_port") => {
            let connection_id = id_of("connection_id");
            let port_id = ctx
                .connections
                .get(connection_id)
                .and_then(|connection| connection.source_port_id.as_deref());
            Ok(resolve_or_warn(
                port_id.unwrap_or_default(),
                port_id.and_then(|id| ctx.port_path(id)).as_deref(),
            ))
        }
        ("topology_connection_members", "target_port") => {
            let connection_id = id_of("connection_id");
            let port_id = ctx
                .connections
                .get(connection_id)
                .and_then(|connection| connection.target_port_id.as_deref());
            Ok(resolve_or_warn(
                port_id.unwrap_or_default(),
                port_id.and_then(|id| ctx.port_path(id)).as_deref(),
            ))
        }
        ("topology_connection_members", "connection_type") => {
            let connection_id = id_of("connection_id");
            Ok(resolve_or_warn(
                connection_id,
                ctx.connections
                    .get(connection_id)
                    .map(|connection| connection.connection_type.as_str()),
            ))
        }
        _ => Ok(String::new()),
    }
}
