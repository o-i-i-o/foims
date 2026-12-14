use super::*;

/// 设备更新依赖的当前行快照。父级锁后必须以 `FOR UPDATE` 重读并比较，
/// 防止等待期间另一请求已换房、迁移挂载点或修改功率/SNMP 配置。
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct DeviceUpdateSnapshot {
    workstation_id: Option<Uuid>,
    position_id: Option<Uuid>,
    room_id: Uuid,
    power_watts: Option<i32>,
    snmp_version: Option<String>,
    snmp_username: Option<String>,
    snmp_auth_protocol: Option<String>,
    snmp_priv_protocol: Option<String>,
    snmp_auth_password: Option<String>,
    snmp_priv_password: Option<String>,
}

const DEVICE_UPDATE_SNAPSHOT_SQL: &str = "SELECT workstation_id, position_id, room_id, power_watts, \
            snmp_version, snmp_username, snmp_auth_protocol, snmp_priv_protocol, \
            snmp_auth_password, snmp_priv_password \
       FROM devices WHERE id = $1";

/// PUT /api/resources/devices/{id}：更新设备（缺省字段保留旧值、null 清空，
/// 事务内复核位置/功率/房间一致性，重提 cards 整体替换网卡）：工位与机位互斥
/// 或位置/网段跨房间不一致 400、设备或引用对象不存在 404、重名 409。
pub async fn update_device<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<DeviceUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    if let Some(ref dt) = req.device_type {
        validate_device_type(dt)?;
    }

    // 含 cards 的设备编辑与 SNMP 落库共用设备写锁；在开启事务前等待，
    // 避免持有数据库连接等待前一批次。人工保存提交后推进端口代次。
    let ports_generation = req
        .cards
        .is_some()
        .then(crate::device::sync::next_generation);
    let ports_sync_guard = if let Some(generation) = ports_generation {
        Some(
            crate::device::sync::lock_fresh_sync(
                id,
                crate::device::sync::INTERFACE_SYNC_KIND,
                generation,
            )
            .await?,
        )
    } else {
        None
    };

    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing: Option<Uuid> =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM devices WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;

    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    // room_id 引用存在性校验（None 表示不修改）
    if let Some(room_id) = req.room_id {
        let room_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM rooms WHERE id = $1)")
                .bind(room_id)
                .fetch_one(&mut *tx)
                .await?;
        if !room_exists {
            return Err(AppError::Validation(msg("server.room.not_found")));
        }
    }

    let snapshot: DeviceUpdateSnapshot = sqlx::query_as(DEVICE_UPDATE_SNAPSHOT_SQL)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;

    let current_ws_id = snapshot.workstation_id;
    let current_pos_id = snapshot.position_id;
    let current_room_id = snapshot.room_id;
    let current_power_watts = snapshot.power_watts;
    let effective_version = req
        .snmp_version
        .as_deref()
        .or(snapshot.snmp_version.as_deref())
        .unwrap_or("v2c");
    // 协议、用户名和密码均按“请求覆盖后的最终值”校验：update 缺省沿用库内
    // 现值，null/空串表示清空；不能只校验协议而漏掉密码缺失或长度不足。
    let effective_auth = match &req.snmp_auth_protocol {
        None => snapshot.snmp_auth_protocol.as_deref(),
        Some(value) => value.as_deref(),
    };
    let effective_priv = match &req.snmp_priv_protocol {
        None => snapshot.snmp_priv_protocol.as_deref(),
        Some(value) => value.as_deref(),
    };
    let effective_username = match &req.snmp_username {
        None => snapshot.snmp_username.as_deref(),
        Some(value) => value.as_deref(),
    };
    // 仅在 v3 且请求未提供新密码、最终协议仍要求该密码时解密旧值。
    // v1/v2c、显式替换/清除密码或关闭协议都不应被历史坏密文阻塞。
    let need_current_auth = effective_version == "v3"
        && req.snmp_auth_password.is_none()
        && effective_auth.is_some_and(|value| !value.trim().is_empty());
    let need_current_priv = effective_version == "v3"
        && req.snmp_priv_password.is_none()
        && effective_priv.is_some_and(|value| !value.trim().is_empty());
    let current_auth_password = if need_current_auth {
        decrypt_credential_async(snapshot.snmp_auth_password.as_deref()).await?
    } else {
        None
    };
    let current_priv_password = if need_current_priv {
        decrypt_credential_async(snapshot.snmp_priv_password.as_deref()).await?
    } else {
        None
    };
    validate_snmp_effective(
        Some(effective_version),
        effective_username,
        effective_auth,
        effective_secret(&req.snmp_auth_password, current_auth_password.as_deref()),
        effective_priv,
        effective_secret(&req.snmp_priv_password, current_priv_password.as_deref()),
    )?;

    if req.cards.is_some() {
        crate::network::acquire_network_cidr_write_lock(&mut tx).await?;
    }

    let resolved_workstation_id = match &req.workstation_id {
        None => current_ws_id,
        Some(Some(ws_id)) => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workstations WHERE id = $1)")
                    .bind(ws_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if !exists {
                return Err(AppError::NotFound(msg("server.workstation.not_found")));
            }
            Some(*ws_id)
        }
        Some(None) => None,
    };

    let resolved_position_id = match &req.position_id {
        None => current_pos_id,
        Some(Some(pos_id)) => {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM positions WHERE id = $1)")
                    .bind(pos_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if !exists {
                return Err(AppError::NotFound(msg("server.position.not_found")));
            }
            Some(*pos_id)
        }
        Some(None) => None,
    };

    if resolved_workstation_id.is_some() && resolved_position_id.is_some() {
        return Err(AppError::Validation(msg(
            "server.device.workstation_position_exclusive",
        )));
    }

    let old_workstation_id = current_ws_id;
    let old_position_id = current_pos_id;
    let resolved_room_id = req.room_id.unwrap_or(current_room_id);
    crate::position::lock_device_space_parents(
        &mut tx,
        &[current_room_id, resolved_room_id],
        &[old_position_id, resolved_position_id]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        &[old_workstation_id, resolved_workstation_id]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
    )
    .await?;

    if let Some(Some(template_id)) = req.template_id {
        crate::device::lock_device_template_rows(&mut tx, &[template_id]).await?;
        let template_exists: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM device_templates WHERE id = $1")
                .bind(template_id)
                .fetch_optional(&mut *tx)
                .await?;
        if template_exists.is_none() {
            return Err(AppError::NotFound(msg("server.device_template.not_found")));
        }
    }

    let locked_snapshot: DeviceUpdateSnapshot =
        sqlx::QueryBuilder::<sqlx::Postgres>::new(DEVICE_UPDATE_SNAPSHOT_SQL)
            .push(" FOR UPDATE")
            .build_query_as::<DeviceUpdateSnapshot>()
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if locked_snapshot != snapshot {
        return Err(AppError::Conflict(msg("server.db.conflict")));
    }

    // 房间一致性预检（与 trg_validate_device_room_consistency 同口径，
    // 预检返回 400，触发器仅兜底并发窗口）
    if let Some(ws_id) = resolved_workstation_id {
        let ws_room: Uuid = sqlx::query_scalar("SELECT room_id FROM workstations WHERE id = $1")
            .bind(ws_id)
            .fetch_one(&mut *tx)
            .await?;
        if ws_room != resolved_room_id {
            return Err(AppError::Validation(msg(
                "server.device.workstation_room_mismatch",
            )));
        }
    }
    if let Some(pos_id) = resolved_position_id {
        let pos_room: Uuid = sqlx::query_scalar(
            "SELECT c.room_id FROM positions p JOIN cabinets c ON c.id = p.cabinet_id WHERE p.id = $1",
        )
        .bind(pos_id)
        .fetch_one(&mut *tx)
        .await?;
        if pos_room != resolved_room_id {
            return Err(AppError::Validation(msg(
                "server.device.position_room_mismatch",
            )));
        }
    }

    // 最终功耗：None 不修改，Some(_) 为新值（含 null 清空）
    let resolved_power_watts = match &req.power_watts {
        None => current_power_watts,
        Some(v) => *v,
    };

    // 功率容量校验：最终功耗不得超过房间/机柜总功率上限
    // （锁序：房间行 → 机柜行；更新路径排除自身功耗）
    crate::helpers::ensure_device_power_capacity(
        &mut tx,
        resolved_room_id,
        resolved_position_id,
        Some(id),
        resolved_power_watts,
    )
    .await?;

    let now = Utc::now();

    // 双层 Option 文本字段：Some(Some(v)) 设置新值（加密列存密文）、
    // Some(None) 清空（SET NULL）、None 不修改
    let encrypted_community = match req.snmp_community.as_ref().map(|v| v.as_deref()) {
        Some(Some(c)) if !c.is_empty() => Some(encrypt_password_async(c.to_string()).await?),
        _ => None,
    };
    let encrypted_auth_password = match req.snmp_auth_password.as_ref().map(|v| v.as_deref()) {
        Some(Some(p)) if !p.is_empty() => Some(encrypt_password_async(p.to_string()).await?),
        _ => None,
    };
    let encrypted_priv_password = match req.snmp_priv_password.as_ref().map(|v| v.as_deref()) {
        Some(Some(p)) if !p.is_empty() => Some(encrypt_password_async(p.to_string()).await?),
        _ => None,
    };
    // IPMI 口令：Some(Some(非空)) 加密新值、Some(None) 清空、None 不修改（与 SNMP 同口径）
    let encrypted_ipmi_password = match req.ipmi_password.as_ref().map(|v| v.as_deref()) {
        Some(Some(p)) if !p.is_empty() => Some(encrypt_password_async(p.to_string()).await?),
        _ => None,
    };

    let final_room_id: Uuid = sqlx::query(
        "UPDATE devices SET
         name = COALESCE($1, name),
         hostname = CASE WHEN $2::boolean THEN $3 ELSE hostname END,
         device_type = COALESCE($4, device_type),
         brand = CASE WHEN $5::boolean THEN $6 ELSE brand END,
         model = CASE WHEN $7::boolean THEN $8 ELSE model END,
         serial_number = CASE WHEN $9::boolean THEN $10 ELSE serial_number END,
         workstation_id = CASE WHEN $11::boolean THEN $12 ELSE workstation_id END,
         position_id = CASE WHEN $13::boolean THEN $14 ELSE position_id END,
         room_id = COALESCE($15, room_id),
         seller = CASE WHEN $16::boolean THEN $17 ELSE seller END,
         template_id = CASE WHEN $18::boolean THEN $19 ELSE template_id END,
         snmp_version = COALESCE($20, snmp_version),
         snmp_community = CASE WHEN $21::boolean THEN $22 ELSE snmp_community END,
         snmp_username = CASE WHEN $23::boolean THEN $24 ELSE snmp_username END,
         snmp_auth_protocol = CASE WHEN $25::boolean THEN $26 ELSE snmp_auth_protocol END,
         snmp_auth_password = CASE WHEN $27::boolean THEN $28 ELSE snmp_auth_password END,
         snmp_priv_protocol = CASE WHEN $29::boolean THEN $30 ELSE snmp_priv_protocol END,
         snmp_priv_password = CASE WHEN $31::boolean THEN $32 ELSE snmp_priv_password END,
         snmp_port = COALESCE($33, snmp_port),
         ipmi_username = CASE WHEN $34::boolean THEN $35 ELSE ipmi_username END,
         ipmi_password = CASE WHEN $36::boolean THEN $37 ELSE ipmi_password END,
         ipmi_port = CASE WHEN $38::boolean THEN $39 ELSE ipmi_port END,
         ipmi_auth_algo = CASE WHEN $40::boolean THEN $41 ELSE ipmi_auth_algo END,
         power_watts = CASE WHEN $42::boolean THEN $43 ELSE power_watts END,
         description = CASE WHEN $44::boolean THEN $45 ELSE description END,
         updated_at = $46
         WHERE id = $47
         RETURNING room_id",
    )
    .bind(&req.name)
    // 所有双层 Option 均为 Some(_) 时 SET（内层 None 绑定 NULL），None 保留旧值
    .bind(req.hostname.is_some())
    .bind(req.hostname.as_ref().and_then(|value| value.as_deref()))
    .bind(&req.device_type)
    .bind(req.brand.is_some())
    .bind(req.brand.as_ref().and_then(|value| value.as_deref()))
    .bind(req.model.is_some())
    .bind(req.model.as_ref().and_then(|value| value.as_deref()))
    .bind(req.serial_number.is_some())
    .bind(
        req.serial_number
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.workstation_id.is_some())
    .bind(resolved_workstation_id)
    .bind(req.position_id.is_some())
    .bind(resolved_position_id)
    .bind(req.room_id)
    .bind(req.seller.is_some())
    .bind(req.seller.as_ref().and_then(|value| value.as_deref()))
    .bind(req.template_id.is_some())
    .bind(req.template_id.flatten())
    .bind(&req.snmp_version)
    .bind(req.snmp_community.is_some())
    .bind(&encrypted_community)
    .bind(req.snmp_username.is_some())
    .bind(
        req.snmp_username
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.snmp_auth_protocol.is_some())
    .bind(
        req.snmp_auth_protocol
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.snmp_auth_password.is_some())
    .bind(&encrypted_auth_password)
    .bind(req.snmp_priv_protocol.is_some())
    .bind(
        req.snmp_priv_protocol
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.snmp_priv_password.is_some())
    .bind(&encrypted_priv_password)
    .bind(req.snmp_port)
    .bind(req.ipmi_username.is_some())
    .bind(
        req.ipmi_username
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.ipmi_password.is_some())
    .bind(&encrypted_ipmi_password)
    .bind(req.ipmi_port.is_some())
    .bind(req.ipmi_port.flatten())
    .bind(req.ipmi_auth_algo.is_some())
    .bind(
        req.ipmi_auth_algo
            .as_ref()
            .and_then(|value| value.as_deref()),
    )
    .bind(req.power_watts.is_some())
    .bind(req.power_watts.flatten())
    .bind(req.description.is_some())
    .bind(req.description.as_ref().and_then(|value| value.as_deref()))
    .bind(now)
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map(|updated_room_row| updated_room_row.get::<Uuid, _>("room_id"))
    .map_err(|e| {
        // 并发同房间同名设备由 uq_devices_room_name 兜底，映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            if db_err.constraint() == Some("uq_devices_position_id") {
                return AppError::Conflict(msg("server.position.occupied_by_device"));
            }
            return AppError::Conflict(msg("server.device.name_exists"));
        }
        AppError::from(e)
    })?;
    if let Some(cards) = &req.cards {
        crate::device::nic::apply_network_config(&mut tx, id, final_room_id, cards, now).await?;
    }

    // 必须在网卡差量同步之后检查最终仍存在的全部 IP：cards 只覆盖托管
    // 网口，非托管 SNMP/端口模态框网口及其 IP 可能原样保留。只要设备
    // 换房，就不允许这些遗留地址继续挂在未绑定新房的子网上；本次 cards
    // 已删除或迁移的 IP 不在最终 COUNT 中，不会被误拒。
    if final_room_id != current_room_id {
        let stale_ip_count: i64 = sqlx::query_scalar(
            r"SELECT COUNT(*)
               FROM interface_ips i
               JOIN device_interfaces di ON di.id = i.device_interface_id
               WHERE di.device_id = $1
                 AND NOT EXISTS (
                    SELECT 1 FROM room_networks rn
                    WHERE rn.room_id = $2 AND rn.subnet_id = i.subnet_id
                 )",
        )
        .bind(id)
        .bind(final_room_id)
        .fetch_one(&mut *tx)
        .await?;
        if stale_ip_count > 0 {
            return Err(AppError::Validation(
                msg("server.device.ip_subnet_not_in_new_room").with("count", stale_ip_count),
            ));
        }
    }

    if req.save_as_template == Some(true) {
        // 保存的是本次更新后的设备属性；单行读取避免四次往返
        let (current_device_type, current_brand, current_model, current_description) =
            sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<String>)>(
                "SELECT device_type, brand, model, description FROM devices WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let template_name = req
            .template_name
            .as_deref()
            .unwrap_or(req.name.as_deref().unwrap_or(""));
        save_device_template(
            &mut tx,
            id,
            template_name,
            DeviceTemplateValues {
                device_type: &current_device_type,
                brand: current_brand.as_deref(),
                model: current_model.as_deref(),
                description: current_description.as_deref(),
            },
            now,
        )
        .await?;
    }

    tx.commit().await?;
    if let Some(generation) = ports_generation {
        crate::device::sync::mark_sync_applied(
            id,
            crate::device::sync::INTERFACE_SYNC_KIND,
            generation,
        );
    }
    drop(ports_sync_guard);

    let updated_device = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
        "SELECT {DEVICE_DETAIL_COLUMNS} FROM devices_with_details d WHERE d.id = "
    ))
    .push_bind(id)
    .build_query_as::<DeviceWithDetails>()
    .persistent(false)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let cards =
        crate::device::nic::fetch_device_network_config(&state.pool()?.get_conn(), id).await?;

    // SNMP 凭据密文脱敏（与列表/create 响应同口径）
    let mut result = sanitize_device_response(&updated_device)?;
    result["cards"] = serde_json::to_value(cards)
        .map_err(|e| AppError::Internal(msg("server.common.serialize_failed").with("error", e)))?;

    let details = serde_json::json!({
        "name": updated_device.name,
        "device_type": updated_device.device_type,
        "brand": updated_device.brand,
        "model": updated_device.model,
        "description": updated_device.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "device",
        Some(&id),
        &details,
    )
    .await;

    // 尽力而为的旁路通知：设备编辑完成且匹配工位时邮件通知管理人 IP 信息
    crate::device::notify::spawn_ip_notification(state.pool()?.get_conn(), id);

    Ok(foims_common::ok_json(result, "server.device.updated"))
}
