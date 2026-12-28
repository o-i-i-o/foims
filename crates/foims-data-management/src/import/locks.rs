//! 导入前置锁顺序、设备代次与空间父级快照。
//!
//! 本模块集中维护组织、网络、房间和设备的加锁顺序；新增引用目标必须
//! 纳入房间/设备引用收集，避免先写子行后反向等待房间或设备。

use super::support::*;

/// 规范化 UUID 文本（小写标准形式）；非法值返回 None。
fn canonical_uuid(value: &str) -> Option<String> {
    uuid::Uuid::parse_str(value).ok().map(|id| id.to_string())
}

/// 收集规格中指向目标表的 UUID 引用列原始值（未解析别名）。
pub(super) fn collect_ref_values(
    bundles: &[TableBundle],
    target_table: &'static str,
) -> Vec<String> {
    let mut values = Vec::new();
    for bundle in bundles {
        for row in &bundle.rows {
            for column in bundle.spec.columns {
                let Col::Ref { csv, target, .. } = column else {
                    continue;
                };
                let Target::Table(table) = target else {
                    continue;
                };
                if *table != target_table {
                    continue;
                }
                if let Some(value) = row.cells.get(*csv)
                    && !value.is_empty()
                {
                    values.push(value.clone());
                }
            }
        }
    }
    values
}

/// 收集跳接线路端点引用（类型 + 原始 UUID），用于推导端点所属房间预锁。
fn collect_endpoint_values(bundles: &[TableBundle]) -> Vec<(String, String)> {
    let mut values = Vec::new();
    for bundle in bundles {
        for row in &bundle.rows {
            for column in bundle.spec.columns {
                let Col::Ref {
                    csv,
                    target: Target::Endpoint { type_col },
                    ..
                } = column
                else {
                    continue;
                };
                let (Some(kind), Some(value)) = (
                    row.cells.get(*type_col).filter(|value| !value.is_empty()),
                    row.cells.get(*csv).filter(|value| !value.is_empty()),
                ) else {
                    continue;
                };
                values.push((kind.clone(), value.clone()));
            }
        }
    }
    values
}

/// 查询已存在的房间：返回（按名称解析出的房间 id 列表, rooms 行导出 UUID → 存量房间 id）。
async fn load_existing_rooms(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
) -> DataResult<(Vec<uuid::Uuid>, HashMap<String, String>)> {
    let room_names: Vec<String> = bundles
        .iter()
        .filter(|bundle| bundle.spec.table == "rooms")
        .flat_map(|bundle| bundle.rows.iter())
        .filter_map(|row| {
            row.cells
                .get("name")
                .filter(|name| !name.is_empty())
                .cloned()
        })
        .collect();
    if room_names.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, id::text FROM rooms WHERE name = ANY($1)")
            .bind(&room_names)
            .fetch_all(&mut *conn)
            .await
            .map_err(DataError::from)?;
    let by_name: HashMap<String, String> = rows.into_iter().collect();
    let ids = by_name
        .values()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect();
    let mut aliases = HashMap::new();
    for bundle in bundles.iter().filter(|bundle| bundle.spec.table == "rooms") {
        for row in &bundle.rows {
            let Some(own) = row.cells.get(OWN_UUID_COL).and_then(|v| canonical_uuid(v)) else {
                continue;
            };
            let Some(name) = row.cells.get("name") else {
                continue;
            };
            if let Some(id) = by_name.get(name) {
                aliases.insert(own, id.clone());
            }
        }
    }
    Ok((ids, aliases))
}

/// 解析引用值：优先使用本批已登记的旧 UUID → 存量主键映射，否则按原 UUID。
fn resolve_prelock_id(value: &str, aliases: &HashMap<String, String>) -> Option<String> {
    let canonical = canonical_uuid(value)?;
    Some(aliases.get(&canonical).cloned().unwrap_or(canonical))
}

/// 查询导入涉及的存量设备：返回（设备 id 列表, devices 行导出 UUID → 存量设备 id）。
async fn load_existing_devices(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
    room_aliases: &HashMap<String, String>,
) -> DataResult<(Vec<uuid::Uuid>, HashMap<String, String>)> {
    let mut keys: Vec<(String, String)> = Vec::new();
    for bundle in bundles
        .iter()
        .filter(|bundle| bundle.spec.table == "devices")
    {
        for row in &bundle.rows {
            let Some(room) = row
                .cells
                .get("room_uuid")
                .and_then(|value| resolve_prelock_id(value, room_aliases))
            else {
                continue;
            };
            let Some(name) = row.cells.get("name").filter(|name| !name.is_empty()) else {
                continue;
            };
            keys.push((room, name.clone()));
        }
    }
    let mut aliases = HashMap::new();
    let mut ids = Vec::new();
    if !keys.is_empty() {
        let room_ids: Vec<uuid::Uuid> = keys
            .iter()
            .filter_map(|(room, _)| uuid::Uuid::parse_str(room).ok())
            .collect();
        let names: Vec<String> = keys.iter().map(|(_, name)| name.clone()).collect();
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT d.id::text, d.room_id::text, d.name FROM devices d \
             JOIN unnest($1::uuid[], $2::text[]) AS k(room_id, name) \
               ON d.room_id = k.room_id AND d.name = k.name",
        )
        .bind(&room_ids)
        .bind(&names)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        let mut by_key: HashMap<(String, String), String> = HashMap::new();
        for (id, room_id, name) in &rows {
            by_key.insert((room_id.clone(), name.clone()), id.clone());
            if let Ok(id) = uuid::Uuid::parse_str(id) {
                ids.push(id);
            }
        }
        for bundle in bundles
            .iter()
            .filter(|bundle| bundle.spec.table == "devices")
        {
            for row in &bundle.rows {
                let Some(own) = row.cells.get(OWN_UUID_COL).and_then(|v| canonical_uuid(v)) else {
                    continue;
                };
                let Some(room) = row
                    .cells
                    .get("room_uuid")
                    .and_then(|value| resolve_prelock_id(value, room_aliases))
                else {
                    continue;
                };
                let Some(name) = row.cells.get("name") else {
                    continue;
                };
                if let Some(id) = by_key.get(&(room, name.clone())) {
                    aliases.insert(own, id.clone());
                }
            }
        }
    }

    // 其它表引用设备的 UUID（子表、布局、拓扑、线路成员等）
    for value in collect_ref_values(bundles, "devices") {
        if let Some(id) = resolve_prelock_id(&value, &aliases)
            && let Ok(id) = uuid::Uuid::parse_str(&id)
        {
            ids.push(id);
        }
    }
    // 仅保留库中真实存在的设备，避免锁接口对不存在的 id 报错
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok((Vec::new(), aliases));
    }
    let existing: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM devices WHERE id = ANY($1::uuid[])")
            .bind(&ids)
            .fetch_all(&mut *conn)
            .await
            .map_err(DataError::from)?;
    Ok((existing, aliases))
}

/// 导入涉及设备表或设备子资源时，锁住对应设备的人工写代次。
/// 新设备尚不存在，无需等待旧采集批次；已存在设备按 UUID 过滤后排序去重，
/// 避免不同导入请求之间形成锁顺序反转。
pub(super) async fn lock_imported_devices(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
) -> DataResult<Vec<foims_resource::device::ManualInterfaceWrite>> {
    let touches_devices = bundles.iter().any(|bundle| {
        matches!(
            bundle.spec.table,
            "devices"
                | "device_nics"
                | "device_interfaces"
                | "interface_ips"
                | "topology_connections"
                | "topology_connection_members"
        )
    });
    if !touches_devices {
        return Ok(Vec::new());
    }
    let (_, room_aliases) = load_existing_rooms(conn, bundles).await?;
    let (device_ids, _) = load_existing_devices(conn, bundles, &room_aliases).await?;
    let mut locks = Vec::with_capacity(device_ids.len());
    for id in device_ids {
        locks.push(
            foims_resource::device::lock_manual_interface_write(id)
                .await
                .map_err(|error| DataError::Validation(error_message(error)))?,
        );
    }
    Ok(locks)
}

/// 在任何空间子行、设备或 IP 写入前，按存量名称与 UUID 引用收集并锁定本批
/// 涉及的房间。
///
/// 房间/工位/机柜/机位 API 的固定顺序是“房间→子行”。若先 UPSERT 子行
/// 再补锁房间，会形成子行→房间的反向等待。此处只依据 CSV 原始引用做
/// 预锁；解析不到的引用仍交给正式引用解析返回原有校验错误。
pub(super) async fn lock_imported_rooms(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
) -> DataResult<()> {
    let (mut room_ids, room_aliases) = load_existing_rooms(conn, bundles).await?;
    let mut candidate_ids: Vec<uuid::Uuid> = Vec::new();
    for value in collect_ref_values(bundles, "rooms") {
        if let Some(id) = resolve_prelock_id(&value, &room_aliases)
            && let Ok(id) = uuid::Uuid::parse_str(&id)
        {
            candidate_ids.push(id);
        }
    }
    // 设备子表、布局、拓扑通过设备引用间接挂到房间；跳接端点同理。
    let (device_ids, _) = load_existing_devices(conn, bundles, &room_aliases).await?;
    if !device_ids.is_empty() {
        let device_rooms: Vec<uuid::Uuid> =
            sqlx::query_scalar("SELECT DISTINCT room_id FROM devices WHERE id = ANY($1::uuid[])")
                .bind(&device_ids)
                .fetch_all(&mut *conn)
                .await
                .map_err(DataError::from)?;
        candidate_ids.extend(device_rooms);
    }
    let mut interface_ids = Vec::new();
    let mut net_outlet_ids = Vec::new();
    let mut patch_panel_ids = Vec::new();
    for (kind, value) in collect_endpoint_values(bundles) {
        let Some(id) = canonical_uuid(&value).and_then(|id| uuid::Uuid::parse_str(&id).ok()) else {
            continue;
        };
        match kind.as_str() {
            "device_interface" => interface_ids.push(id),
            "net_outlet" => net_outlet_ids.push(id),
            "patch_panel" => patch_panel_ids.push(id),
            _ => {}
        }
    }
    if !interface_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT d.room_id FROM device_interfaces di \
             JOIN devices d ON d.id = di.device_id WHERE di.id = ANY($1::uuid[])",
        )
        .bind(&interface_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    if !net_outlet_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT room_id FROM net_outlets WHERE id = ANY($1::uuid[])",
        )
        .bind(&net_outlet_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    if !patch_panel_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT c.room_id FROM patch_panels pp \
             JOIN cabinets c ON c.id = pp.cabinet_id WHERE pp.id = ANY($1::uuid[])",
        )
        .bind(&patch_panel_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    // 设备子表、布局、拓扑通过设备引用间接挂到房间；跳接端点同理。
    let (device_ids, _) = load_existing_devices(conn, bundles, &room_aliases).await?;
    if !device_ids.is_empty() {
        let device_rooms: Vec<uuid::Uuid> =
            sqlx::query_scalar("SELECT DISTINCT room_id FROM devices WHERE id = ANY($1::uuid[])")
                .bind(&device_ids)
                .fetch_all(&mut *conn)
                .await
                .map_err(DataError::from)?;
        candidate_ids.extend(device_rooms);
    }
    let mut interface_ids = Vec::new();
    let mut net_outlet_ids = Vec::new();
    let mut patch_panel_ids = Vec::new();
    for (kind, value) in collect_endpoint_values(bundles) {
        let Some(id) = canonical_uuid(&value).and_then(|id| uuid::Uuid::parse_str(&id).ok()) else {
            continue;
        };
        match kind.as_str() {
            "device_interface" => interface_ids.push(id),
            "net_outlet" => net_outlet_ids.push(id),
            "patch_panel" => patch_panel_ids.push(id),
            _ => {}
        }
    }
    if !interface_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT d.room_id FROM device_interfaces di \
             JOIN devices d ON d.id = di.device_id WHERE di.id = ANY($1::uuid[])",
        )
        .bind(&interface_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    if !net_outlet_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT room_id FROM net_outlets WHERE id = ANY($1::uuid[])",
        )
        .bind(&net_outlet_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    if !patch_panel_ids.is_empty() {
        let rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT c.room_id FROM patch_panels pp \
             JOIN cabinets c ON c.id = pp.cabinet_id WHERE pp.id = ANY($1::uuid[])",
        )
        .bind(&patch_panel_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        candidate_ids.extend(rooms);
    }
    candidate_ids.sort();
    candidate_ids.dedup();
    if !candidate_ids.is_empty() {
        let existing: Vec<uuid::Uuid> =
            sqlx::query_scalar("SELECT id FROM rooms WHERE id = ANY($1::uuid[])")
                .bind(&candidate_ids)
                .fetch_all(&mut *conn)
                .await
                .map_err(DataError::from)?;
        room_ids.extend(existing);
    }
    room_ids.sort();
    room_ids.dedup();
    // 统一按 UUID 排序，避免多房间批次之间互相等待；空机位/工位列表
    // 使该入口只执行房间锁。
    foims_resource::position::lock_device_space_parents(conn, &room_ids, &[], &[])
        .await
        .map_err(DataError::from)
}

/// 导入设备的旧空间挂载点；用于加锁后确认快照未被并发设备更新改变。
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, sqlx::FromRow)]
struct OldDeviceParent {
    device_id: uuid::Uuid,
    room_id: Option<uuid::Uuid>,
    position_id: Option<uuid::Uuid>,
    workstation_id: Option<uuid::Uuid>,
}

/// 在任何设备 UPSERT 前统一锁定新旧空间父级。
///
/// 不能先锁目标房间再收集其他房间的机位，否则两个跨房间批次可能形成
/// 反向等待。这里先做无锁快照，把所有房间交给 resource 统一入口按
/// UUID 排序加锁，再锁机柜、机位和工位；最后重读旧设备挂载点，若等待
/// 锁期间发生变化则返回冲突，由整批回滚，而不是持设备后反向补锁。
pub(super) async fn lock_imported_device_parents<'a>(
    conn: &mut PgConnection,
    values: impl IntoIterator<Item = &'a ResolvedValues>,
) -> DataResult<()> {
    let parse_id = |value: &Option<String>| -> DataResult<Option<uuid::Uuid>> {
        value
            .as_deref()
            .map(uuid::Uuid::parse_str)
            .transpose()
            .map_err(|error| {
                DataError::Internal(
                    msg("server.import_export.spec_missing").with("error", error.to_string()),
                )
            })
    };
    let mut rooms = HashSet::new();
    let mut positions = HashSet::new();
    let mut workstations = HashSet::new();
    let mut keys = Vec::new();
    for values in values {
        if let Some(room_id) = parse_id(values.get("room_id").unwrap_or(&None))? {
            rooms.insert(room_id);
        }
        if let Some(position_id) = parse_id(values.get("position_id").unwrap_or(&None))? {
            positions.insert(position_id);
        }
        if let Some(workstation_id) = parse_id(values.get("workstation_id").unwrap_or(&None))? {
            workstations.insert(workstation_id);
        }
        if let Some(room_id) = parse_id(values.get("room_id").unwrap_or(&None))?
            && let Some(name) = values.get("name").and_then(|value| value.as_deref())
        {
            keys.push((room_id, name.to_string()));
        }
    }

    let old_parents = load_old_device_parents(conn, &keys).await?;
    for parent in &old_parents {
        if let Some(room_id) = parent.room_id {
            rooms.insert(room_id);
        }
        if let Some(position_id) = parent.position_id {
            positions.insert(position_id);
        }
        if let Some(workstation_id) = parent.workstation_id {
            workstations.insert(workstation_id);
        }
    }

    let rooms = rooms.into_iter().collect::<Vec<_>>();
    let positions = positions.into_iter().collect::<Vec<_>>();
    let workstations = workstations.into_iter().collect::<Vec<_>>();
    foims_resource::position::lock_device_space_parents(conn, &rooms, &positions, &workstations)
        .await
        .map_err(DataError::from)?;

    let mut locked_parents = load_old_device_parents(conn, &keys).await?;
    let mut old_parents = old_parents;
    locked_parents.sort();
    old_parents.sort();
    if locked_parents != old_parents {
        return Err(DataError::Conflict(msg("server.db.conflict")));
    }
    Ok(())
}

/// 在本批 cable_links 的任何 UPSERT 前锁定全部已解析端点。
///
/// 必须汇总整批后一次排序去重，不能逐行加锁；否则反向的两批 CSV 会
/// 互相等待。缺失或尚未解析的字段留给正常行校验报告，不在这里改错误口径。
pub(super) async fn lock_imported_cable_link_endpoints<'a>(
    conn: &mut PgConnection,
    values: impl IntoIterator<Item = &'a ResolvedValues>,
) -> DataResult<()> {
    let mut endpoints = Vec::new();
    for values in values {
        for prefix in ["a", "b"] {
            let kind = values
                .get(&format!("{prefix}_endpoint_type"))
                .and_then(|value| value.as_deref());
            let id = values
                .get(&format!("{prefix}_endpoint_id"))
                .and_then(|value| value.as_deref());
            let (Some(kind), Some(id)) = (kind, id) else {
                continue;
            };
            let id = uuid::Uuid::parse_str(id).map_err(|_| {
                DataError::Internal(
                    msg("server.import_export.spec_missing")
                        .with("table", "cable_links")
                        .with("column", format!("{prefix}_endpoint_id")),
                )
            })?;
            endpoints.push((kind, id));
        }
    }
    foims_common::db::lock_cable_link_endpoints(conn, &mut endpoints)
        .await
        .map_err(DataError::from)
}

/// 按 devices 业务键 `(room_id, name)` 读取当前旧挂载点。
async fn load_old_device_parents(
    conn: &mut PgConnection,
    keys: &[(uuid::Uuid, String)],
) -> DataResult<Vec<OldDeviceParent>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, OldDeviceParent>(
        "SELECT d.id AS device_id, d.room_id, d.position_id, d.workstation_id FROM devices d \
         JOIN unnest($1::uuid[], $2::text[]) AS k(room_id, name) \
           ON d.room_id = k.room_id AND d.name = k.name",
    )
    .bind(keys.iter().map(|(room, _)| *room).collect::<Vec<_>>())
    .bind(
        keys.iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)
}
