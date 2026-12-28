//! 导入前置锁顺序、设备代次与空间父级快照。
//!
//! 本模块集中维护组织、网络、房间和设备的加锁顺序；新增引用目标必须
//! 纳入房间路径收集，避免先写子行后反向等待房间。

use super::support::*;

/// 导入涉及设备表或设备子资源时，锁住对应设备的人工写代次。
/// 新设备尚不存在，无需等待旧采集批次；已存在设备按路径解析后排序去重，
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
    let paths = collect_imported_device_paths(bundles);
    let mut ids = Vec::new();
    for path in paths {
        let Some((room, name)) = crate::names::split_room_scoped(&path) else {
            continue;
        };
        let id: Option<uuid::Uuid> = sqlx::query_scalar(
            "SELECT d.id FROM devices d JOIN rooms r ON r.id = d.room_id \
             WHERE r.name = $1 AND d.name = $2",
        )
        .bind(room)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)?;
        if let Some(id) = id {
            ids.push(id);
        }
    }
    ids.sort();
    ids.dedup();
    let mut locks = Vec::with_capacity(ids.len());
    for id in ids {
        locks.push(
            foims_resource::device::lock_manual_interface_write(id)
                .await
                .map_err(|error| DataError::Validation(error_message(error)))?,
        );
    }
    Ok(locks)
}

/// 收集会改变接口、IP、拓扑或设备 SNMP 配置的设备路径。
/// devices 行本身只有分开的 room_name/name，其余设备子表和拓扑行使用
/// 已编码的 `房间/设备` 引用；成员行的 source/target 仅为导出信息列，
/// 真正的设备路径在 device 列，需一并覆盖。
pub(super) fn device_business_key(row: &CsvRow) -> Option<(&str, &str)> {
    let room = row.cells.get("room_name")?;
    let name = row.cells.get("name")?;
    (!room.is_empty() && !name.is_empty()).then_some((room.as_str(), name.as_str()))
}

pub(super) fn imported_device_business_keys(bundles: &[TableBundle]) -> Vec<(&str, &str)> {
    bundles
        .iter()
        .filter(|bundle| bundle.spec.table == "devices")
        .flat_map(|bundle| bundle.rows.iter())
        .filter_map(device_business_key)
        .collect()
}

pub(super) fn collect_imported_device_paths(bundles: &[TableBundle]) -> HashSet<String> {
    let mut paths = HashSet::new();
    for bundle in bundles {
        for row in &bundle.rows {
            if bundle.spec.table == "devices"
                && let Some((room, name)) = device_business_key(row)
            {
                paths.insert(format!("{room}/{name}"));
            }
            for column in ["device", "source_device", "target_device"] {
                if let Some(value) = row.cells.get(column)
                    && !value.is_empty()
                {
                    paths.insert(value.clone());
                }
            }
        }
    }
    paths
}

/// 在任何空间子行、设备或 IP 写入前，按名称收集并锁定本批涉及的房间。
///
/// 房间/工位/机柜/机位 API 的固定顺序是“房间→子行”。若先 UPSERT 子行
/// 再补锁房间，会形成子行→房间的反向等待。此处只依据 CSV 原始引用做
/// 预锁；解析不到的名称仍交给正式引用解析返回原有校验错误。
pub(super) fn collect_imported_room_names(bundles: &[TableBundle]) -> HashSet<String> {
    let mut names = HashSet::new();
    for bundle in bundles {
        for row in &bundle.rows {
            // rooms 自身的业务键列是 name；其余房间外键在下方按 Target
            // 统一识别，避免手写 CSV 列清单随规格演进漏项。
            if bundle.spec.table == "rooms"
                && let Some(name) = row.cells.get("name")
                && !name.is_empty()
            {
                names.insert(name.clone());
            }
            for column in bundle.spec.columns {
                let Col::Ref { csv, target, .. } = column else {
                    continue;
                };
                let Some(value) = row.cells.get(*csv) else {
                    continue;
                };
                let room = match target {
                    Target::ByName { table: "rooms", .. } => Some(value.as_str()),
                    // device_nics/device_interfaces/interface_ips 的网卡或
                    // 接口列是同设备内名称，房间必须取同行 device 路径。
                    Target::DeviceNic | Target::DeviceInterface => row
                        .cells
                        .get("device")
                        .and_then(|path| path.split_once('/'))
                        .map(|(room, _)| room),
                    // 这些引用自身以房间名作为第一段，后续可以是设备、端口、
                    // 机柜、机位或配线架；此处只取第一段用于房间预锁。
                    Target::Device
                    | Target::DevicePort
                    | Target::RoomScoped { .. }
                    | Target::Position
                    | Target::Endpoint { .. } => value.split_once('/').map(|(room, _)| room),
                    // 组织路径使用 "/" 分隔组织层级，Cidr 是区域/网段，
                    // 员工由同行 room_name 引用解析，均不能当作房间名。
                    Target::ByName { .. }
                    | Target::Cidr
                    | Target::EmployeeInRoomOrg
                    | Target::OrgPath
                    | Target::TopologyConnection => None,
                };
                if let Some(room) = room.filter(|room| !room.is_empty()) {
                    names.insert(room.to_string());
                }
            }
        }
    }
    names
}

pub(super) async fn lock_imported_rooms(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
) -> DataResult<()> {
    let names = collect_imported_room_names(bundles)
        .into_iter()
        .collect::<Vec<_>>();
    let mut room_ids: Vec<uuid::Uuid> = if names.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT id FROM rooms WHERE name = ANY($1)")
            .bind(&names)
            .fetch_all(&mut *conn)
            .await
            .map_err(DataError::from)?
    };

    let device_keys = imported_device_business_keys(bundles);
    if !device_keys.is_empty() {
        let old_rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT d.room_id FROM devices d \
             JOIN rooms r ON r.id = d.room_id \
             JOIN unnest($1::text[], $2::text[]) AS k(room_name, name) \
               ON r.name = k.room_name AND d.name = k.name",
        )
        .bind(
            device_keys
                .iter()
                .map(|(room, _)| *room)
                .collect::<Vec<_>>(),
        )
        .bind(
            device_keys
                .iter()
                .map(|(_, name)| *name)
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        room_ids.extend(old_rooms);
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
        if let (Some(room_id), Some(name)) = (
            values.get("room_id").and_then(|value| value.as_deref()),
            values.get("name").and_then(|value| value.as_deref()),
        ) {
            keys.push((room_id.to_string(), name.to_string()));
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
    keys: &[(String, String)],
) -> DataResult<Vec<OldDeviceParent>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, OldDeviceParent>(
        "SELECT d.id AS device_id, d.room_id, d.position_id, d.workstation_id FROM devices d \
         JOIN rooms r ON r.id = d.room_id \
         JOIN unnest($1::text[], $2::text[]) AS k(room_name, name) \
           ON r.name = k.room_name AND d.name = k.name",
    )
    .bind(
        keys.iter()
            .map(|(room, _)| room.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(
        keys.iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)
}
