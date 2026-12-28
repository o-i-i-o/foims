//! 名称引用解析与按业务键的 UPSERT 写入。
//!
//! 解析在事务内进行：目标资源要么已在库中，要么是本事务先前步骤
//! 刚导入的行（对同一事务可见）。解析不到即报校验错误并整体回滚，
//! 避免半成品数据。写入按业务键匹配：已存在则 UPDATE，否则 INSERT
//! （主键 UUID 由数据库生成）。绑定为文本并附 `::类型` 显式转换，
//! 与库内 inet/cidr/jsonb 等列类型精确对齐。

use crate::names;
use crate::spec::Target;
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;
use std::collections::{BTreeMap, HashMap, HashSet};

mod key;
mod preload;
mod topology;
mod write;

pub use key::{key_tuple, normalize_row_key};
pub use write::upsert_row;

#[cfg(test)]
mod tests;

/// 一行数据解析后的数据库值：列 → 值（None 表示显式 NULL，
/// 不在映射中的列表示缺省、由数据库默认值填充）。
pub type ResolvedValues = BTreeMap<String, Option<String>>;

/// 拓扑连接端点信息，供成员行校验 side 与端口归属。
#[derive(Clone, Debug)]
struct ConnectionEndpoints {
    source_device_id: String,
    target_device_id: String,
}

/// 名称引用解析缓存（与连接分离，跨行复用；连接由调用方传入）。
///
/// `loaded` 记录已经批量预载的引用集合。预载只缓存已存在的行；组织树
/// 在本批导入中会继续新增节点，因此未命中时仍允许按父节点即时查询。
pub struct Resolver {
    cache: HashMap<String, String>,
    loaded: HashSet<String>,
    connection_keys: HashMap<String, (String, ConnectionEndpoints)>,
    port_devices: HashMap<String, String>,
}

/// 引用解析失败：区分"格式错误"与"目标不存在"，均带表/行/列上下文。
fn ref_error(
    kind: &'static str,
    table: &str,
    row_no: usize,
    column: &str,
    value: &str,
) -> DataError {
    DataError::Validation(
        msg(kind)
            .with("table", table)
            .with("row", row_no)
            .with("column", column)
            .with("value", value),
    )
}

/// 只把明确的引用格式/未找到错误转换成带行列上下文的引用错误。
/// 连接故障、SQL 状态异常等必须原样传播，不能误报为“记录不存在”。
fn contextual_lookup_error(
    error: DataError,
    table: &str,
    row_no: usize,
    column: &str,
    value: &str,
) -> DataError {
    match error {
        DataError::NotFound(_) => ref_error(
            "server.import_export.ref_not_found",
            table,
            row_no,
            column,
            value,
        ),
        DataError::Validation(message)
            if message.key() == "server.import_export.invalid_ref_format" =>
        {
            ref_error(
                "server.import_export.invalid_ref_format",
                table,
                row_no,
                column,
                value,
            )
        }
        DataError::Validation(message) if message.key() == "server.import_export.ref_not_found" => {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                column,
                value,
            )
        }
        other => other,
    }
}

/// 成员设备、端口或 side 与所属连接不一致。
fn invalid_member(table: &str, row_no: usize, column: &str) -> DataError {
    DataError::Validation(
        msg("server.visualization.connection_ports_invalid")
            .with("table", table)
            .with("row", row_no)
            .with("column", column),
    )
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}

/// 构造引用缓存键：各段以长度前缀拼接。名称中允许出现 `|`/`/` 等
/// 字符，裸分隔符拼接会使不同引用生成相同键（如 region="a|b",cidr="c"
/// 与 region="a",cidr="b|c"），缓存命中后错引外键
fn cache_key(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| format!("{}:{}", p.len(), p))
        .collect::<Vec<_>>()
        .join("|")
}

impl Resolver {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            loaded: HashSet::new(),
            connection_keys: HashMap::new(),
            port_devices: HashMap::new(),
        }
    }

    /// 解析引用列：返回目标 id。空值处理（可空列写 NULL）由调用方完成。
    pub async fn resolve(
        &mut self,
        conn: &mut PgConnection,
        target: &Target,
        cells: &HashMap<String, String>,
        own_col: &str,
        table: &str,
        row_no: usize,
    ) -> DataResult<String> {
        let value = cells.get(own_col).cloned().unwrap_or_default();
        let miss = |v: &str| {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                own_col,
                v,
            )
        };
        let bad = |v: &str| {
            ref_error(
                "server.import_export.invalid_ref_format",
                table,
                row_no,
                own_col,
                v,
            )
        };
        let display = value.clone();

        let id = match target {
            Target::ByName {
                table: ref_table,
                name_col,
            } => {
                // 表名来自静态规格白名单
                let sql = format!("SELECT id::text FROM {ref_table} WHERE {name_col} = $1");
                self.cached_lookup(
                    conn,
                    cache_key(&["byname", ref_table, name_col, &value]),
                    sql,
                    vec![value],
                )
                .await?
            }
            Target::OrgPath => {
                return self
                    .resolve_org_path(conn, &value, table, row_no, own_col)
                    .await;
            }
            Target::Cidr => {
                let region = cells.get("region_name").cloned().unwrap_or_default();
                if region.is_empty() {
                    return Err(bad(&value));
                }
                self.cached_lookup(
                    conn,
                    cache_key(&["cidr", &region, &value]),
                    r"SELECT c.id::text
                       FROM network_cidrs c
                       JOIN network_regions r ON r.id = c.network_region_id
                       WHERE r.name = $1 AND c.name = $2"
                        .to_string(),
                    vec![region, value],
                )
                .await?
            }
            Target::EmployeeInRoomOrg => {
                // 员工姓名仅组织内唯一（uq_employees_org_name）：组织取本行
                // room_name 所指房间的组织（房间名全局唯一，与 room_id 解析同口径）
                let room = cells.get("room_name").cloned().unwrap_or_default();
                if room.is_empty() {
                    return Err(bad(&value));
                }
                let room_org = self
                    .cached_lookup(
                        conn,
                        cache_key(&["roomorg", &room]),
                        "SELECT org_id::text FROM rooms WHERE name = $1".to_string(),
                        vec![room.clone()],
                    )
                    .await?;
                let Some(org_id) = room_org else {
                    return Err(ref_error(
                        "server.import_export.ref_not_found",
                        table,
                        row_no,
                        "room_name",
                        &room,
                    ));
                };
                self.resolve_employee_in_org(conn, &value, &org_id).await?
            }
            Target::RoomScoped { table: ref_table } => {
                let Some((room, name)) = names::split_room_scoped(&value) else {
                    return Err(bad(&value));
                };
                self.cached_lookup(
                    conn,
                    cache_key(&["roomscoped", ref_table, room, name]),
                    // 表名来自静态规格白名单
                    format!(
                        r"SELECT t.id::text
                           FROM {ref_table} t JOIN rooms r ON r.id = t.room_id
                           WHERE r.name = $1 AND t.name = $2"
                    ),
                    vec![room.to_string(), name.to_string()],
                )
                .await?
            }
            Target::Position => {
                let Some((room, cabinet, position)) = names::split_cabinet_scoped(&value) else {
                    return Err(bad(&value));
                };
                self.cached_lookup(
                    conn,
                    cache_key(&["position", room, cabinet, position]),
                    r"SELECT p.id::text
                       FROM positions p
                       JOIN cabinets c ON c.id = p.cabinet_id
                       JOIN rooms r ON r.id = c.room_id
                       WHERE r.name = $1 AND c.name = $2 AND p.name = $3"
                        .to_string(),
                    vec![room.to_string(), cabinet.to_string(), position.to_string()],
                )
                .await?
            }
            Target::Device => {
                return self
                    .resolve_device(conn, &value)
                    .await
                    .map_err(|e| contextual_lookup_error(e, table, row_no, own_col, &display))?
                    .ok_or_else(|| miss(&display));
            }
            Target::DeviceNic => {
                let device = cells.get("device").cloned().unwrap_or_default();
                let device_id = self
                    .resolve_required_device(conn, &device, table, row_no, "device")
                    .await?;
                self.cached_lookup(
                    conn,
                    cache_key(&["nic", &device_id, &value]),
                    r"SELECT id::text FROM device_nics
                       WHERE device_id = $1 AND name = $2"
                        .to_string(),
                    vec![device_id, value],
                )
                .await?
            }
            Target::DeviceInterface => {
                let device = cells.get("device").cloned().unwrap_or_default();
                let device_id = self
                    .resolve_required_device(conn, &device, table, row_no, "device")
                    .await?;
                self.resolve_interface(conn, &device_id, &value).await?
            }
            Target::DevicePort => {
                let Some((room, device, port)) = names::split_device_scoped(&value) else {
                    return Err(bad(&value));
                };
                let device_path = format!("{room}/{device}");
                let device_id = self
                    .resolve_device(conn, &device_path)
                    .await
                    .map_err(|e| contextual_lookup_error(e, table, row_no, own_col, &value))?
                    .ok_or_else(|| miss(&value))?;
                let interface_id = self
                    .resolve_interface(conn, &device_id, port)
                    .await?
                    .ok_or_else(|| miss(&value))?;
                // 拓扑主连接的端口必须与同行 source/target 设备一致；
                // 仅按端口自身路径解析会漏掉 "A 设备 + B 设备端口"。
                if matches!(table, "topology_connections") {
                    let expected_col = match own_col {
                        "source_port" => Some("source_device"),
                        "target_port" => Some("target_device"),
                        _ => None,
                    };
                    if let Some(expected_col) = expected_col {
                        let expected_path = cells.get(expected_col).cloned().unwrap_or_default();
                        let expected_id = self
                            .resolve_device(conn, &expected_path)
                            .await
                            .map_err(|e| {
                                contextual_lookup_error(
                                    e,
                                    table,
                                    row_no,
                                    expected_col,
                                    &expected_path,
                                )
                            })?
                            .ok_or_else(|| miss(&value))?;
                        if expected_id != device_id
                            || self.port_devices.get(&interface_id) != Some(&expected_id)
                        {
                            return Err(invalid_member(table, row_no, own_col));
                        }
                    }
                }
                Some(interface_id)
            }
            Target::Endpoint { type_col } => {
                let kind = cells.get(*type_col).cloned().unwrap_or_default();
                return self
                    .resolve_endpoint(conn, &kind, &value)
                    .await
                    .map_err(|e| contextual_lookup_error(e, table, row_no, own_col, &value));
            }
            Target::TopologyConnection => {
                return self
                    .resolve_topology_connection(conn, cells, table, row_no, own_col)
                    .await;
            }
        };
        id.ok_or_else(|| miss(&display))
    }

    /// 组织路径解析：逐段下钻（根段 parent 为 NULL）。
    /// `column` 仅用于错误定位（各表该列的 CSV 名不同：parent_path/org_path）。
    async fn resolve_org_path(
        &mut self,
        conn: &mut PgConnection,
        path: &str,
        table: &str,
        row_no: usize,
        column: &str,
    ) -> DataResult<String> {
        let bad = || {
            ref_error(
                "server.import_export.invalid_ref_format",
                table,
                row_no,
                column,
                path,
            )
        };
        let miss = || {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                column,
                path,
            )
        };
        if path.is_empty() {
            return Err(bad());
        }
        if let Some(hit) = self.cache.get(&cache_key(&["orgpath", path])) {
            return Ok(hit.clone());
        }
        let mut parent: Option<String> = None;
        for segment in path.split('/') {
            if segment.is_empty() {
                return Err(bad());
            }
            let id = match &parent {
                None => {
                    let sql =
                        "SELECT id::text FROM organizations WHERE parent_id IS NULL AND name = $1";
                    Self::query_id(conn, sql.to_string(), vec![segment.to_string()]).await?
                }
                Some(p) => {
                    let sql =
                        "SELECT id::text FROM organizations WHERE parent_id = $1 AND name = $2";
                    Self::query_id(conn, sql.to_string(), vec![p.clone(), segment.to_string()])
                        .await?
                }
            }
            .ok_or_else(miss)?;
            parent = Some(id);
        }
        let Some(result) = parent else {
            return Err(bad());
        };
        self.cache
            .insert(cache_key(&["orgpath", path]), result.clone());
        Ok(result)
    }

    /// 同组织内按姓名解析员工：姓名仅在组织内唯一（uq_employees_org_name），
    /// 跨组织同名必须靠行内组织上下文消歧，故不做全库姓名匹配。
    async fn resolve_employee_in_org(
        &mut self,
        conn: &mut PgConnection,
        name: &str,
        org_id: &str,
    ) -> DataResult<Option<String>> {
        self.cached_lookup(
            conn,
            cache_key(&["employee_in_org", org_id, name]),
            "SELECT id::text FROM employees WHERE name = $1 AND org_id = $2".to_string(),
            vec![name.to_string(), org_id.to_string()],
        )
        .await
    }

    /// 设备引用 "房间/设备名" → id；None 表示格式正确但目标不存在。
    async fn resolve_device(
        &mut self,
        conn: &mut PgConnection,
        value: &str,
    ) -> DataResult<Option<String>> {
        let Some((room, device)) = names::split_room_scoped(value) else {
            return Err(DataError::Validation(msg(
                "server.import_export.invalid_ref_format",
            )));
        };
        self.cached_lookup(
            conn,
            cache_key(&["device", room, device]),
            r"SELECT d.id::text
               FROM devices d JOIN rooms r ON r.id = d.room_id
               WHERE r.name = $1 AND d.name = $2"
                .to_string(),
            vec![room.to_string(), device.to_string()],
        )
        .await
    }

    /// 解析必须存在的设备，并把格式/未找到定位到指定 CSV 列。
    async fn resolve_required_device(
        &mut self,
        conn: &mut PgConnection,
        value: &str,
        table: &str,
        row_no: usize,
        column: &str,
    ) -> DataResult<String> {
        self.resolve_device(conn, value)
            .await
            .map_err(|error| contextual_lookup_error(error, table, row_no, column, value))?
            .ok_or_else(|| {
                ref_error(
                    "server.import_export.ref_not_found",
                    table,
                    row_no,
                    column,
                    value,
                )
            })
    }

    /// 设备接口按所属设备与名称解析，同时缓存端口→设备归属。
    async fn resolve_interface(
        &mut self,
        conn: &mut PgConnection,
        device_id: &str,
        name: &str,
    ) -> DataResult<Option<String>> {
        let id = self
            .cached_lookup(
                conn,
                cache_key(&["iface", device_id, name]),
                r"SELECT id::text FROM device_interfaces
                   WHERE device_id = $1 AND name = $2"
                    .to_string(),
                vec![device_id.to_string(), name.to_string()],
            )
            .await?;
        if let Some(id) = &id {
            self.port_devices.insert(id.clone(), device_id.to_string());
        }
        Ok(id)
    }
}
