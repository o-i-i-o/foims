//! 名称引用解析与按业务键的 UPSERT 写入。
//!
//! 解析在事务内进行：目标资源要么已在库中，要么是本事务先前步骤
//! 刚导入的行（对同一事务可见）。解析不到即报校验错误并整体回滚，
//! 避免半成品数据。写入按业务键匹配：已存在则 UPDATE，否则 INSERT
//! （主键 UUID 由数据库生成）。绑定为文本并附 `::类型` 显式转换，
//! 与库内 inet/cidr/jsonb 等列类型精确对齐。

use crate::import::rows::{TableMeta, udt_cast};
use crate::names;
use crate::spec::{Col, TableSpec, Target};
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;
use std::collections::{BTreeMap, HashMap, HashSet};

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

    /// 按当前表的引用目标批量预载名称映射。只加载静态规格明确需要的
    /// 小表；未命中的组织等仍可在本事务导入新行后即时解析。
    pub async fn preload(&mut self, conn: &mut PgConnection, spec: &TableSpec) -> DataResult<()> {
        for col in spec.columns {
            let Col::Ref { target, .. } = col else {
                continue;
            };
            match target {
                Target::ByName { table, name_col } => {
                    let marker = cache_key(&["preload-byname", table, name_col]);
                    if self.loaded.insert(marker) {
                        let sql = format!("SELECT {name_col}, id::text FROM {table}");
                        let rows = Self::query_pairs(conn, sql).await?;
                        for (name, id) in rows {
                            self.cache
                                .insert(cache_key(&["byname", table, name_col, &name]), id);
                        }
                    }
                }
                Target::Device => self.preload_devices(conn).await?,
                Target::DeviceNic | Target::DeviceInterface | Target::DevicePort => {
                    self.preload_devices(conn).await?;
                    self.preload_interfaces(conn).await?;
                }
                Target::Cidr => {
                    if self.loaded.insert("preload-cidr".to_string()) {
                        let rows = Self::query_triples(
                            conn,
                            r"SELECT r.name, c.name, c.id::text
                               FROM network_cidrs c
                               JOIN network_regions r ON r.id = c.network_region_id"
                                .to_string(),
                        )
                        .await?;
                        for (region, name, id) in rows {
                            self.cache.insert(cache_key(&["cidr", &region, &name]), id);
                        }
                    }
                }
                Target::RoomScoped { table } => {
                    let marker = cache_key(&["preload-roomscoped", table]);
                    if self.loaded.insert(marker.clone()) {
                        let sql = format!(
                            r"SELECT r.name, t.name, t.id::text
                               FROM {table} t JOIN rooms r ON r.id = t.room_id"
                        );
                        let rows = Self::query_triples(conn, sql).await?;
                        for (room, name, id) in rows {
                            self.cache
                                .insert(cache_key(&["roomscoped", table, &room, &name]), id);
                        }
                    }
                }
                Target::Position => {
                    if self.loaded.insert("preload-position".to_string()) {
                        let rows = Self::query_quads(
                            conn,
                            r"SELECT r.name, c.name, p.name, p.id::text
                               FROM positions p
                               JOIN cabinets c ON c.id = p.cabinet_id
                               JOIN rooms r ON r.id = c.room_id"
                                .to_string(),
                        )
                        .await?;
                        for (room, cabinet, position, id) in rows {
                            self.cache
                                .insert(cache_key(&["position", &room, &cabinet, &position]), id);
                        }
                    }
                }
                Target::EmployeeInRoomOrg => {
                    self.preload_rooms(conn).await?;
                    if self.loaded.insert("preload-employee".to_string()) {
                        let rows = Self::query_triples(
                            conn,
                            "SELECT org_id::text, name, id::text FROM employees".to_string(),
                        )
                        .await?;
                        for (org_id, name, id) in rows {
                            self.cache
                                .insert(cache_key(&["employee_in_org", &org_id, &name]), id);
                        }
                    }
                }
                Target::Endpoint { .. } => {
                    self.preload_devices(conn).await?;
                    self.preload_interfaces(conn).await?;
                    self.preload_simple(conn, "net_outlets").await?;
                    if self.loaded.insert("preload-patch-panel".to_string()) {
                        let rows = Self::query_quads(
                            conn,
                            r"SELECT r.name, c.name, pp.name, pp.id::text
                               FROM patch_panels pp
                               JOIN cabinets c ON c.id = pp.cabinet_id
                               JOIN rooms r ON r.id = c.room_id"
                                .to_string(),
                        )
                        .await?;
                        for (room, cabinet, panel, id) in rows {
                            self.cache
                                .insert(cache_key(&["patchpanel", &room, &cabinet, &panel]), id);
                        }
                    }
                }
                Target::OrgPath | Target::TopologyConnection => {}
            }
        }
        if spec.table == "topology_connection_members" {
            self.preload_devices(conn).await?;
            self.preload_interfaces(conn).await?;
        }
        Ok(())
    }

    async fn query_pairs(
        conn: &mut PgConnection,
        sql: String,
    ) -> DataResult<Vec<(String, String)>> {
        sqlx::QueryBuilder::<sqlx::Postgres>::new(sql)
            .build_query_as::<(String, String)>()
            .persistent(false)
            .fetch_all(conn)
            .await
            .map_err(DataError::from)
    }

    async fn query_triples(
        conn: &mut PgConnection,
        sql: String,
    ) -> DataResult<Vec<(String, String, String)>> {
        sqlx::QueryBuilder::<sqlx::Postgres>::new(sql)
            .build_query_as::<(String, String, String)>()
            .persistent(false)
            .fetch_all(conn)
            .await
            .map_err(DataError::from)
    }

    async fn query_quads(
        conn: &mut PgConnection,
        sql: String,
    ) -> DataResult<Vec<(String, String, String, String)>> {
        sqlx::QueryBuilder::<sqlx::Postgres>::new(sql)
            .build_query_as::<(String, String, String, String)>()
            .persistent(false)
            .fetch_all(conn)
            .await
            .map_err(DataError::from)
    }

    async fn preload_simple(&mut self, conn: &mut PgConnection, table: &str) -> DataResult<()> {
        let marker = cache_key(&["preload-byname", table]);
        if !self.loaded.insert(marker) {
            return Ok(());
        }
        let rows = Self::query_pairs(conn, format!("SELECT name, id::text FROM {table}")).await?;
        for (name, id) in rows {
            self.cache
                .insert(cache_key(&["byname", table, "name", &name]), id);
        }
        Ok(())
    }

    async fn preload_devices(&mut self, conn: &mut PgConnection) -> DataResult<()> {
        if !self.loaded.insert("preload-device".to_string()) {
            return Ok(());
        }
        let rows = Self::query_triples(
            conn,
            r"SELECT r.name, d.name, d.id::text
               FROM devices d JOIN rooms r ON r.id = d.room_id"
                .to_string(),
        )
        .await?;
        for (room, device, id) in rows {
            self.cache
                .insert(cache_key(&["device", &room, &device]), id);
        }
        Ok(())
    }

    async fn preload_rooms(&mut self, conn: &mut PgConnection) -> DataResult<()> {
        if !self.loaded.insert("preload-roomorg".to_string()) {
            return Ok(());
        }
        let rows = Self::query_pairs(
            conn,
            "SELECT name, COALESCE(org_id::text, '') FROM rooms".to_string(),
        )
        .await?;
        for (room, org_id) in rows {
            self.cache.insert(cache_key(&["roomorg", &room]), org_id);
        }
        Ok(())
    }

    async fn preload_interfaces(&mut self, conn: &mut PgConnection) -> DataResult<()> {
        if !self.loaded.insert("preload-interface".to_string()) {
            return Ok(());
        }
        let rows = Self::query_triples(
            conn,
            "SELECT device_id::text, name, id::text FROM device_interfaces".to_string(),
        )
        .await?;
        for (device_id, name, id) in rows {
            self.port_devices.insert(id.clone(), device_id.clone());
            self.cache
                .insert(cache_key(&["iface", &device_id, &name]), id);
        }
        Ok(())
    }

    /// 执行单值查询（返回 id 文本）。SQL 由静态规格拼接，参数全部绑定。
    async fn query_id(
        conn: &mut PgConnection,
        sql: String,
        binds: Vec<String>,
    ) -> DataResult<Option<String>> {
        // SQL 文本由静态规格（白名单表/列名）拼接，值经参数绑定传入
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(sql);
        let mut query = qb.build_query_scalar::<String>().persistent(false);
        for value in binds {
            query = query.bind(value);
        }
        query.fetch_optional(conn).await.map_err(DataError::from)
    }

    /// 带缓存的查询：命中直接返回；未命中查库，目标不存在返回 None。
    async fn cached_lookup(
        &mut self,
        conn: &mut PgConnection,
        key: String,
        sql: String,
        binds: Vec<String>,
    ) -> DataResult<Option<String>> {
        if let Some(hit) = self.cache.get(&key) {
            return Ok(Some(hit.clone()));
        }
        let Some(id) = Self::query_id(conn, sql, binds).await? else {
            return Ok(None);
        };
        self.cache.insert(key, id.clone());
        Ok(Some(id))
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

    /// 解析成员行所指向的拓扑连接，并校验设备、端口与 side 的归属。
    async fn resolve_topology_connection(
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
    async fn validate_topology_member(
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
    async fn resolve_optional_named_port(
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
    async fn resolve_endpoint(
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

/// 一行数据解析后的数据库值：列 → 值（None 表示显式 NULL，
/// 不在映射中的列表示缺省、由数据库默认值填充）。
pub type ResolvedValues = BTreeMap<String, Option<String>>;

/// 规范化一行的方向与业务键。
///
/// 线缆按 `(endpoint_type, endpoint_id)` 的稳定字典序交换 A/B；物理拓扑
/// 将“设备+端口”作为整体按设备 ID 规范化，逻辑连接只排序设备对。
/// 规范化同时用于批内去重、ON CONFLICT 仲裁和已有行匹配。
pub fn normalize_row_key(table: &str, values: &mut ResolvedValues) {
    if table == "snmp_neighbor_entries" {
        // 这里的结果不仅用于比较，还会直接 INSERT 和等值查找，因此 MAC
        // 必须与采集落库一样写成冒号分隔的规范形式；无分隔符形式只适合
        // 事件 diff。IP 统一标准文本，避免展开/压缩写法绕过批内去重。
        if let Some(Some(mac)) = values.get_mut("mac_address") {
            *mac = foims_common::net::canonical_mac(mac);
        }
        if let Some(Some(ip)) = values.get_mut("ip_address")
            && let Ok(parsed) = ip.trim().parse::<std::net::IpAddr>()
        {
            *ip = parsed.to_string();
        }
    }
    if table == "topology_connections"
        && values.get("connection_type").and_then(|v| v.as_deref()) == Some("physical")
    {
        // 与 uq_topology_connections_physical 的表达式顺序一致：
        // 设备 ID 较小的一端固定为 source，同时交换对应端口。
        let source = values.get("source_device_id").cloned().flatten();
        let target = values.get("target_device_id").cloned().flatten();
        if let (Some(source), Some(target)) = (source, target)
            && source > target
        {
            for (left, right) in [
                ("source_device_id", "target_device_id"),
                ("source_device_port_id", "target_device_port_id"),
            ] {
                let a = values.get(left).cloned();
                let b = values.get(right).cloned();
                if let (Some(a), Some(b)) = (a, b) {
                    values.insert(left.to_string(), b);
                    values.insert(right.to_string(), a);
                }
            }
        }
    }
    if table == "cable_links" {
        let ord = |prefix: &str| {
            let kind = values
                .get(&format!("{prefix}_endpoint_type"))
                .cloned()
                .flatten()
                .unwrap_or_default();
            let id = values
                .get(&format!("{prefix}_endpoint_id"))
                .cloned()
                .flatten()
                .unwrap_or_default();
            (kind, id)
        };
        if ord("a") > ord("b") {
            for suffix in ["endpoint_type", "endpoint_id"] {
                let a = values.get(&format!("a_{suffix}")).cloned();
                let b = values.get(&format!("b_{suffix}")).cloned();
                if let (Some(a), Some(b)) = (a, b) {
                    values.insert(format!("a_{suffix}"), b);
                    values.insert(format!("b_{suffix}"), a);
                }
            }
        }
    }
}

/// 拓扑连接的匹配条件：逻辑连接忽略端口；物理连接包含方向端口。
/// 返回 `(SQL 片段, 绑定列)`，调用方按元数据添加类型转换。
/// 拓扑匹配片段及其按位置绑定的值。
type TopologyBinds = Vec<Option<String>>;

fn topology_match(values: &ResolvedValues) -> DataResult<(String, TopologyBinds)> {
    let read = |col: &str| values.get(col).cloned().flatten();
    let source = read("source_device_id");
    let target = read("target_device_id");
    let conn_type = read("connection_type").unwrap_or_else(|| "physical".to_string());
    if source.is_none() || target.is_none() {
        return Err(DataError::Validation(msg(
            "server.import_export.required_field_missing",
        )));
    }
    let pair = r"(LEAST(source_device_id, target_device_id) = LEAST($1::uuid, $2::uuid)
                  AND GREATEST(source_device_id, target_device_id) = GREATEST($1::uuid, $2::uuid))";
    let mut sql = format!("connection_type = $3 AND {pair}");
    let mut binds = vec![source, target, Some(conn_type.clone())];
    if conn_type == "physical" {
        // 物理方向可能在 CSV 中反转：必须把“设备+端口”作为整体交换，
        // 不能只排序设备 ID。两个方向任一匹配均视为同一条连接。
        sql.push_str(
            " AND ((source_device_id = $1::uuid \
                   AND source_device_port_id IS NOT DISTINCT FROM $4::uuid \
                   AND target_device_id = $2::uuid \
                   AND target_device_port_id IS NOT DISTINCT FROM $5::uuid) \
               OR (source_device_id = $2::uuid \
                   AND source_device_port_id IS NOT DISTINCT FROM $5::uuid \
                   AND target_device_id = $1::uuid \
                   AND target_device_port_id IS NOT DISTINCT FROM $4::uuid))",
        );
        binds.push(read("source_device_port_id"));
        binds.push(read("target_device_port_id"));
    } else if conn_type != "logical" {
        return Err(DataError::Validation(
            msg("server.import_export.field_not_allowed")
                .with("column", "connection_type")
                .with("value", conn_type),
        ));
    }
    Ok((sql, binds))
}

/// 业务键的元组表示（用于批内去重）。拓扑连接将无序设备对放在前面，
/// 逻辑/物理再分别加入类型或端口，保证反向行也判为重复。
pub fn key_tuple(spec: &TableSpec, values: &ResolvedValues) -> Vec<Option<String>> {
    if spec.table == "topology_connections" {
        let read = |col: &str| values.get(col).cloned().flatten();
        let conn_type = read("connection_type").or_else(|| Some("physical".to_string()));
        let source = read("source_device_id");
        let target = read("target_device_id");
        if conn_type.as_deref() == Some("physical") {
            let source_port = read("source_device_port_id");
            let target_port = read("target_device_port_id");
            let mut endpoints = [(source, source_port), (target, target_port)];
            endpoints.sort_by(|a, b| a.0.cmp(&b.0));
            return vec![
                endpoints[0].0.clone(),
                endpoints[1].0.clone(),
                conn_type,
                endpoints[0].1.clone(),
                endpoints[1].1.clone(),
            ];
        }
        let mut devices = [source, target];
        devices.sort();
        return vec![devices[0].clone(), devices[1].clone(), conn_type];
    }
    spec.key
        .iter()
        .map(|k| values.get(*k).cloned().flatten())
        .collect()
}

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
        query = query.bind(value.clone());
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
async fn update_by_id(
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

/// 设备 SNMP 凭据是敏感字段：CSV 导出固定为空。更新已有行时必须省略
/// 这些列，不能把脱敏空值当成“清空密码”；插入新行时空值仍为 NULL。
fn writable_values(spec: &TableSpec, values: &ResolvedValues) -> ResolvedValues {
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
fn updatable_values(spec: &TableSpec, values: &ResolvedValues) -> ResolvedValues {
    let mut filtered = writable_values(spec, values);
    if spec.table == "interface_ips" {
        filtered.remove("source");
    }
    filtered
}

/// 不同连接类型的业务键不同：逻辑连接忽略主端口，物理连接包含端口。
fn identity_columns(spec: &TableSpec, values: &ResolvedValues) -> Vec<&'static str> {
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
fn column_cast(meta: &TableMeta, col: &str) -> DataResult<String> {
    meta.columns
        .get(col)
        .map(|m| udt_cast(&m.udt))
        .ok_or_else(|| {
            DataError::Internal(msg("server.import_export.spec_missing").with("column", col))
        })
}

/// 返回与真实唯一索引完全对应的 ON CONFLICT 仲裁列/表达式。
/// 禁止仅凭 spec.key 猜测：拓扑是部分表达式索引，网段列顺序也与规格不同。
fn conflict_target(spec: &TableSpec, values: &ResolvedValues) -> DataResult<String> {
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
async fn upsert_existing_then_update(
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
        query = query.bind(value.clone());
    }
    let id = query.fetch_one(&mut *conn).await.map_err(DataError::from)?;
    Ok((id, false))
}

/// 按业务键取回最早一行，只用于 DO NOTHING 或 NULL 机位分支。
async fn find_existing_id(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, Option<&str>)]) -> ResolvedValues {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.map(str::to_string)))
            .collect()
    }

    #[test]
    fn 邻居业务键规范化_mac与ipv6() {
        let mut row = values(&[
            ("mac_address", Some("aabb.ccdd.ee01")),
            ("ip_address", Some("2001:0db8:0:0:0:0:0:1")),
        ]);
        normalize_row_key("snmp_neighbor_entries", &mut row);
        assert_eq!(
            row.get("mac_address").and_then(|v| v.as_deref()),
            Some("AA:BB:CC:DD:EE:01")
        );
        assert_eq!(
            row.get("ip_address").and_then(|v| v.as_deref()),
            Some("2001:db8::1")
        );
    }

    #[test]
    fn 线缆反向端点规范化为同一业务键() {
        let spec = crate::spec::find_spec("cable_links");
        let Some(spec) = spec else {
            panic!("cable_links 规格应存在");
        };
        let mut forward = values(&[
            ("a_endpoint_type", Some("device_interface")),
            ("a_endpoint_id", Some("0002")),
            ("b_endpoint_type", Some("net_outlet")),
            ("b_endpoint_id", Some("0001")),
        ]);
        let mut reverse = values(&[
            ("a_endpoint_type", Some("net_outlet")),
            ("a_endpoint_id", Some("0001")),
            ("b_endpoint_type", Some("device_interface")),
            ("b_endpoint_id", Some("0002")),
        ]);
        normalize_row_key("cable_links", &mut forward);
        normalize_row_key("cable_links", &mut reverse);
        assert_eq!(forward, reverse);
        assert_eq!(key_tuple(spec, &forward), key_tuple(spec, &reverse));
        assert_eq!(
            forward.get("a_endpoint_type").and_then(|v| v.as_deref()),
            Some("device_interface")
        );
    }

    #[test]
    fn 拓扑逻辑键忽略方向端口和标签() {
        let spec = crate::spec::find_spec("topology_connections");
        let Some(spec) = spec else {
            panic!("topology_connections 规格应存在");
        };
        let forward = values(&[
            ("source_device_id", Some("dev-a")),
            ("target_device_id", Some("dev-b")),
            ("connection_type", Some("logical")),
            ("source_device_port_id", Some("p1")),
            ("target_device_port_id", Some("p2")),
            ("label", Some("聚合一")),
        ]);
        let reverse = values(&[
            ("source_device_id", Some("dev-b")),
            ("target_device_id", Some("dev-a")),
            ("connection_type", Some("logical")),
            ("source_device_port_id", None),
            ("target_device_port_id", None),
            ("label", Some("另一个名称")),
        ]);
        assert_eq!(key_tuple(spec, &forward), key_tuple(spec, &reverse));
    }

    #[test]
    fn 拓扑物理键区分端口且反向设备对一致() {
        let spec = crate::spec::find_spec("topology_connections");
        let Some(spec) = spec else {
            panic!("topology_connections 规格应存在");
        };
        let first = values(&[
            ("source_device_id", Some("dev-a")),
            ("target_device_id", Some("dev-b")),
            ("connection_type", Some("physical")),
            ("source_device_port_id", Some("p1")),
            ("target_device_port_id", Some("p2")),
            ("label", Some("l1")),
        ]);
        let reversed_devices_same_port_positions = values(&[
            ("source_device_id", Some("dev-b")),
            ("target_device_id", Some("dev-a")),
            ("connection_type", Some("physical")),
            ("source_device_port_id", Some("p1")),
            ("target_device_port_id", Some("p2")),
        ]);
        let reversed_ports = values(&[
            ("source_device_id", Some("dev-b")),
            ("target_device_id", Some("dev-a")),
            ("connection_type", Some("physical")),
            ("source_device_port_id", Some("p2")),
            ("target_device_port_id", Some("p1")),
        ]);
        // 只交换设备、不交换端口是另一条物理连接；设备与端口整体反转才是同一键。
        assert_ne!(
            key_tuple(spec, &first),
            key_tuple(spec, &reversed_devices_same_port_positions)
        );
        assert_eq!(key_tuple(spec, &first), key_tuple(spec, &reversed_ports));
    }

    #[test]
    fn lldp业务键包含邻居索引() {
        let spec = crate::spec::find_spec("device_lldps");
        let Some(spec) = spec else {
            panic!("device_lldps 规格应存在");
        };
        let first = values(&[
            ("device_id", Some("dev-a")),
            ("local_port", Some("Gi1/0/1")),
            ("rem_index", Some("1")),
        ]);
        let second = values(&[
            ("device_id", Some("dev-a")),
            ("local_port", Some("Gi1/0/1")),
            ("rem_index", Some("2")),
        ]);
        assert_eq!(spec.key, &["device_id", "local_port", "rem_index"]);
        assert_ne!(key_tuple(spec, &first), key_tuple(spec, &second));
    }

    #[test]
    fn 空设备凭据在写入值中被省略但非空值保留() {
        let spec = crate::spec::find_spec("devices");
        let Some(spec) = spec else {
            panic!("devices 规格应存在");
        };
        let mut row = values(&[
            ("room_id", Some("room-a")),
            ("name", Some("switch")),
            ("snmp_community", None),
            ("snmp_auth_password", None),
            ("snmp_priv_password", Some("encrypted")),
        ]);
        let writable = writable_values(spec, &row);
        assert!(!writable.contains_key("snmp_community"));
        assert!(!writable.contains_key("snmp_auth_password"));
        assert_eq!(
            writable
                .get("snmp_priv_password")
                .and_then(|value| value.as_deref()),
            Some("encrypted")
        );
        row.remove("snmp_priv_password");
        assert!(!writable_values(spec, &row).contains_key("snmp_priv_password"));
    }

    #[test]
    fn ip来源仅新增写入而更新保持现态() {
        let spec = crate::spec::find_spec("interface_ips");
        let Some(spec) = spec else {
            panic!("interface_ips 规格应存在");
        };
        let row = values(&[
            ("ip_address", Some("192.0.2.10")),
            ("source", Some("manual")),
            ("status", Some("active")),
        ]);

        let inserted = writable_values(spec, &row);
        assert_eq!(
            inserted.get("source").and_then(|value| value.as_deref()),
            Some("manual")
        );
        let updated = updatable_values(spec, &row);
        assert!(!updated.contains_key("source"));
        assert_eq!(
            updated.get("status").and_then(|value| value.as_deref()),
            Some("active")
        );
    }

    #[test]
    fn 数据库错误只有未找到会转为引用错误() {
        let missing = DataError::NotFound(msg("server.common.not_found"));
        let converted = contextual_lookup_error(missing, "devices", 7, "device", "机房/不存在");
        let DataError::Validation(message) = converted else {
            panic!("未找到应转成引用校验错误");
        };
        assert_eq!(message.key(), "server.import_export.ref_not_found");

        let database = DataError::Database(msg("server.db.operation_failed"));
        let kept = contextual_lookup_error(database, "devices", 7, "device", "x");
        assert!(matches!(kept, DataError::Database(_)));
    }
}
