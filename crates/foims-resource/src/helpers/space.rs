use super::*;

// 空间归属与责任人校验

/// 房间空间属性：组织归属与房型。
///
/// 「组织 → 房间 → 工位/机柜/设备」链上的所有子资源校验都以此为准，
/// 避免各路径各自查一遍 room_type/org_id 后口径不一致。
pub(crate) struct RoomSpace {
    pub(crate) org_id: Uuid,
    pub(crate) room_type: String,
}

/// 读取房间空间属性；房间不存在返回校验错误（房间由弹窗同步创建，
/// 引用不存在的房间属于前端构造错误，不是 404 语义）。
pub(crate) async fn load_room_space<'e, E>(
    executor: E,
    room_id: Uuid,
) -> Result<RoomSpace, AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT org_id, room_type FROM rooms WHERE id = $1")
            .bind(room_id)
            .fetch_optional(executor)
            .await?;
    let Some((org_id, room_type)) = row else {
        return Err(AppError::Validation(msg("server.room.not_found")));
    };
    Ok(RoomSpace { org_id, room_type })
}

/// 该房型是否允许工位（办公类 + 其他）。
///
/// 与房间弹窗的子项分区（`showWorkstations`）保持同一判定：
/// 办公类空间才有人坐，机房/弱电井只放机柜。
pub(crate) fn room_allows_workstation(room_type: &str) -> bool {
    matches!(room_type, "OFFICE" | "LOBBY" | "RECEPTION" | "OTHER")
}

/// 该房型是否允许机柜（机房类 + 其他）。
pub(crate) fn room_allows_cabinet(room_type: &str) -> bool {
    matches!(room_type, "DATA_CENTER" | "TELECOM_CLOSET" | "OTHER")
}

/// 责任人同组织校验：管理人员工必须属于指定组织。
///
/// 与触发器 `trg_validate_workstation_manager_org` 同口径（应用层预检把非法
/// 引用从 500 降为 400）。`not_found_key` / `mismatch_key` 按调用方资源域传入。
///
/// 管理人可空：`None` 表示未指定责任人（工位允许不配管理人），不参与校验。
pub(crate) async fn ensure_employee_in_org<'e, E>(
    executor: E,
    employee_id: Option<Uuid>,
    org_id: Uuid,
    not_found_key: &'static str,
    mismatch_key: &'static str,
) -> Result<(), AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let Some(employee_id) = employee_id else {
        return Ok(());
    };
    let employee_org: Option<Uuid> =
        sqlx::query_scalar("SELECT org_id FROM employees WHERE id = $1")
            .bind(employee_id)
            .fetch_optional(executor)
            .await?;
    match employee_org {
        None => Err(AppError::Validation(msg(not_found_key))),
        Some(actual) if actual != org_id => Err(AppError::Validation(msg(mismatch_key))),
        Some(_) => Ok(()),
    }
}

/// 校验工位布局声明的房间与工位实际所属房间一致。
///
/// `workstation_layouts.room_id` 是画布分区用的去规范化副本，不能独立于
/// `workstations.room_id` 写入。导入路径应在布局 UPSERT 后调用，并自行
/// 补充表名、行号等上下文；布局坐标与旋转范围仍由 models 规则校验。
pub async fn validate_workstation_layout_room(
    conn: &mut sqlx::PgConnection,
    workstation_id: Uuid,
    room_id: Uuid,
) -> Result<(), AppError> {
    let actual_room_id: Option<Uuid> =
        sqlx::query_scalar("SELECT room_id FROM workstations WHERE id = $1")
            .bind(workstation_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(actual_room_id) = actual_room_id else {
        return Err(AppError::NotFound(msg("server.workstation.not_found")));
    };
    if actual_room_id != room_id {
        return Err(AppError::Validation(msg(
            "server.visualization.workstation_room_mismatch",
        )));
    }
    Ok(())
}

// 空间归属联动

/// 设备的空间挂载点：父侧房间变更时据此定位需要跟随迁移的设备。
pub(crate) enum DeviceScope {
    /// 工位下的设备（`devices.workstation_id`）
    Workstation(Uuid),
    /// 机柜下全部机位上的设备（`devices.position_id` → `positions.cabinet_id`）
    Cabinet(Uuid),
    /// 单个机位上的设备（`devices.position_id`）
    Position(Uuid),
}

/// 父侧空间换房后同步设备 `room_id`，并清理不再合法的 IP。
///
/// 必须由调用方**在父侧 UPDATE 之后**调用：设备行的 BEFORE 触发器
/// `trg_validate_device_room_consistency` 会回查父侧房间，先改设备会
/// 撞旧房间。提交时的兜底由延迟约束触发器
/// `trg_cabinets_devices_room` / `trg_workstations_devices_room` /
/// `trg_positions_devices_room`（函数 `check_devices_follow_parent_room`）完成。
///
/// 房间绑定网段集合变了，原 IP 可能已不属于新房间：按本项目
/// 「IP 必须属于设备所在房间已绑定网段」的不变量，直接删除这些 IP
/// （不做跨房间改挂），由设备保存/自动分配路径重新分配。
/// 搬入设备的功耗同时计入目标房间上限校验。
pub(crate) async fn sync_devices_room(
    conn: &mut sqlx::PgConnection,
    scope: DeviceScope,
    target_room_id: Uuid,
) -> Result<(), AppError> {
    let device_ids: Vec<Uuid> = {
        let mut builder =
            sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT id FROM devices WHERE ");
        match scope {
            DeviceScope::Workstation(id) => {
                builder.push("workstation_id = ").push_bind(id);
            }
            DeviceScope::Cabinet(id) => {
                builder.push("position_id IN (SELECT id FROM positions WHERE cabinet_id = ");
                builder.push_bind(id);
                builder.push(")");
            }
            DeviceScope::Position(id) => {
                builder.push("position_id = ").push_bind(id);
            }
        }
        builder
            .build_query_scalar::<Uuid>()
            .persistent(false)
            .fetch_all(&mut *conn)
            .await?
    };
    if device_ids.is_empty() {
        return Ok(());
    }

    // 目标房间功率上限（锁序与设备写入路径一致：先房间行 FOR UPDATE）
    let room_limit: Option<i32> = sqlx::query_scalar::<_, Option<i32>>(
        "SELECT total_power_watts FROM rooms WHERE id = $1 FOR UPDATE",
    )
    .bind(target_room_id)
    .fetch_one(&mut *conn)
    .await?;
    if let Some(total) = room_limit {
        let moving: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(power_watts), 0) FROM devices WHERE id = ANY($1)",
        )
        .bind(&device_ids)
        .fetch_one(&mut *conn)
        .await?;
        let allocated: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(power_watts), 0) FROM devices \
             WHERE room_id = $1 AND NOT (id = ANY($2))",
        )
        .bind(target_room_id)
        .bind(&device_ids)
        .fetch_one(&mut *conn)
        .await?;
        if allocated + moving > i64::from(total) {
            return Err(AppError::Validation(
                msg("server.device.room_power_exceeded")
                    .with("allocated", allocated)
                    .with("power", moving)
                    .with("total", total),
            ));
        }
    }

    sqlx::query(
        "UPDATE devices SET room_id = $1, updated_at = NOW() \
         WHERE id = ANY($2) AND room_id IS DISTINCT FROM $1",
    )
    .bind(target_room_id)
    .bind(&device_ids)
    .execute(&mut *conn)
    .await?;

    // 清除不落在新房间已绑定网段上的 IP（IP 归属不变量 I4）
    sqlx::query(
        "DELETE FROM interface_ips m \
         USING device_interfaces di \
         WHERE m.device_interface_id = di.id \
           AND di.device_id = ANY($1) \
           AND NOT EXISTS (\
               SELECT 1 FROM room_networks rn \
               WHERE rn.room_id = $2 AND rn.subnet_id = m.subnet_id)",
    )
    .bind(&device_ids)
    .bind(target_room_id)
    .execute(&mut *conn)
    .await?;

    // 房间网段变化后原管理地址可能被清理：逐个刷新设备在主机监控
    // （SNMP 来源）中的 ip
    for device_id in &device_ids {
        crate::device::sync_snmp_host_ip(conn, *device_id).await?;
    }

    Ok(())
}
