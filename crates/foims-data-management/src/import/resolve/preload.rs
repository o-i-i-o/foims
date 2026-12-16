//! 引用目标的批量预载与跨行名称缓存。

use super::*;
use crate::spec::{Col, TableSpec, Target};
use crate::types::{DataError, DataResult};
use sqlx::PgConnection;

impl Resolver {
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

    pub(super) async fn query_pairs(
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

    pub(super) async fn query_triples(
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

    pub(super) async fn query_quads(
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

    pub(super) async fn preload_simple(
        &mut self,
        conn: &mut PgConnection,
        table: &str,
    ) -> DataResult<()> {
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

    pub(super) async fn preload_devices(&mut self, conn: &mut PgConnection) -> DataResult<()> {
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

    pub(super) async fn preload_rooms(&mut self, conn: &mut PgConnection) -> DataResult<()> {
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

    pub(super) async fn preload_interfaces(&mut self, conn: &mut PgConnection) -> DataResult<()> {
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
    pub(super) async fn query_id(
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
    pub(super) async fn cached_lookup(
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
}
