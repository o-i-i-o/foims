use super::*;

/// POST /api/resources/devices：创建设备（事务内校验位置引用与房间一致性，同房间重名返回 409，
/// 网卡配置必须随请求提交）。
pub async fn create_device<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<DeviceCreate>,
) -> Result<Response, AppError> {
    req.validate()?;
    validate_snmp_effective(
        req.snmp_version.as_deref(),
        req.snmp_username.as_deref(),
        req.snmp_auth_protocol.as_deref(),
        req.snmp_auth_password.as_deref(),
        req.snmp_priv_protocol.as_deref(),
        req.snmp_priv_password.as_deref(),
    )?;

    let device_type = match &req.device_type {
        Some(dt) => {
            validate_device_type(dt)?;
            dt.clone()
        }
        None => "other".to_string(),
    };

    if req.workstation_id.is_some() && req.position_id.is_some() {
        return Err(AppError::Validation(msg(
            "server.device.workstation_position_exclusive",
        )));
    }

    let mut tx = state.pool()?.get_conn().begin().await?;
    // 网卡配置会校验/写入 IP，统一先取网络 CIDR 锁，再取空间父级，
    // 避免“父级→网络”与网段/IP 路径的“网络→房间”反转。
    if req.cards.as_deref().is_some_and(|cards| !cards.is_empty()) {
        crate::network::acquire_network_cidr_write_lock(&mut tx).await?;
    }

    // 与机位/工位/房间删除使用同一锁序，关闭“占用检查后父资源被删除”的窗口。
    crate::position::lock_device_space_parents(
        &mut tx,
        &[req.room_id],
        &req.position_id.into_iter().collect::<Vec<_>>(),
        &req.workstation_id.into_iter().collect::<Vec<_>>(),
    )
    .await?;

    if let Some(template_id) = req.template_id {
        crate::device::lock_device_template_rows(&mut tx, &[template_id]).await?;
    }

    if let Some(ws_id) = req.workstation_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workstations WHERE id = $1)")
                .bind(ws_id)
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            return Err(AppError::NotFound(msg("server.workstation.not_found")));
        }
        // 房间一致性预检（与 trg_validate_device_room_consistency 同口径，
        // 预检返回 400，触发器仅兜底并发窗口）
        let ws_room: Uuid = sqlx::query_scalar("SELECT room_id FROM workstations WHERE id = $1")
            .bind(ws_id)
            .fetch_one(&mut *tx)
            .await?;
        if ws_room != req.room_id {
            return Err(AppError::Validation(msg(
                "server.device.workstation_room_mismatch",
            )));
        }
    }

    if let Some(pos_id) = req.position_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM positions WHERE id = $1)")
                .bind(pos_id)
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            return Err(AppError::NotFound(msg("server.position.not_found")));
        }
        let pos_room: Uuid = sqlx::query_scalar(
            "SELECT c.room_id FROM positions p JOIN cabinets c ON c.id = p.cabinet_id WHERE p.id = $1",
        )
        .bind(pos_id)
        .fetch_one(&mut *tx)
        .await?;
        if pos_room != req.room_id {
            return Err(AppError::Validation(msg(
                "server.device.position_room_mismatch",
            )));
        }
    }

    // room_id 引用存在性校验（非法引用返回校验错误而非 FK 500 兜底）
    let room_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM rooms WHERE id = $1)")
        .bind(req.room_id)
        .fetch_one(&mut *tx)
        .await?;
    if !room_exists {
        return Err(AppError::Validation(msg("server.room.not_found")));
    }

    // 同房间同名设备预检（与写入同事务，避免 TOCTOU）：
    // 重名设备在同一房间内干扰识别与检索
    let name_dup: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM devices WHERE room_id = $1 AND name = $2")
            .bind(req.room_id)
            .bind(&req.name)
            .fetch_optional(&mut *tx)
            .await?;
    if name_dup.is_some() {
        return Err(AppError::Conflict(msg("server.device.name_exists")));
    }

    // 功率容量校验：设备功耗不得超过房间/机柜总功率上限
    // （锁序：房间行 → 机柜行；机柜经机位定位）
    crate::helpers::ensure_device_power_capacity(
        &mut tx,
        req.room_id,
        req.position_id,
        None,
        req.power_watts,
    )
    .await?;

    let (final_device_type, final_brand, final_model) = if let Some(tmpl_id) = req.template_id {
        let (tmpl_type, tmpl_brand, tmpl_model) =
            sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
                "SELECT device_type, brand, model FROM device_templates WHERE id = $1 FOR UPDATE",
            )
            .bind(tmpl_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.device_template.not_found")))?;

        let dt = req
            .device_type
            .as_deref()
            .or(Some(tmpl_type.as_str()))
            .unwrap_or("other")
            .to_string();
        let br = req.brand.as_ref().or(tmpl_brand.as_ref()).cloned();
        let md = req.model.as_ref().or(tmpl_model.as_ref()).cloned();

        (dt, br, md)
    } else {
        (device_type, req.brand.clone(), req.model.clone())
    };

    validate_device_type(&final_device_type)?;

    let id = Uuid::new_v4();
    let now = Utc::now();

    let encrypted_community = match req.snmp_community.take() {
        Some(c) if !c.is_empty() => Some(encrypt_password_async(c).await?),
        _ => None,
    };
    let encrypted_auth_password = match req.snmp_auth_password.take() {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p).await?),
        _ => None,
    };
    let encrypted_priv_password = match req.snmp_priv_password.take() {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p).await?),
        _ => None,
    };
    // IPMI 口令密文落库（AES-GCM），username/端口/算法明文；端口缺省 623
    //（ruipmi 会话端口固定 623），认证算法缺省 sha256（套件 17）。
    let encrypted_ipmi_password = match req.ipmi_password.take() {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p).await?),
        _ => None,
    };
    let ipmi_port = req.ipmi_port.unwrap_or(623);
    let ipmi_auth_algo = req
        .ipmi_auth_algo
        .take()
        .unwrap_or_else(|| "sha256".to_string());

    let snmp_version = req
        .snmp_version
        .take()
        .unwrap_or_else(|| "v2c".to_string());
    let snmp_port = req.snmp_port.unwrap_or(161);

    sqlx::query(
        "INSERT INTO devices (id, name, hostname, device_type, brand, model, serial_number, workstation_id, position_id, room_id, template_id, seller, snmp_version, snmp_community, snmp_username, snmp_auth_protocol, snmp_auth_password, snmp_priv_protocol, snmp_priv_password, snmp_port, ipmi_username, ipmi_password, ipmi_port, ipmi_auth_algo, power_watts, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(&req.hostname)
    .bind(&final_device_type)
    .bind(&final_brand)
    .bind(&final_model)
    .bind(&req.serial_number)
    .bind(req.workstation_id)
    .bind(req.position_id)
    .bind(req.room_id)
    .bind(req.template_id)
    .bind(&req.seller)
    .bind(&snmp_version)
    .bind(&encrypted_community)
    .bind(&req.snmp_username)
    .bind(&req.snmp_auth_protocol)
    .bind(&encrypted_auth_password)
    .bind(&req.snmp_priv_protocol)
    .bind(&encrypted_priv_password)
    .bind(snmp_port)
    .bind(&req.ipmi_username)
    .bind(&encrypted_ipmi_password)
    .bind(ipmi_port)
    .bind(&ipmi_auth_algo)
    .bind(req.power_watts)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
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

    // 应用网卡配置（网卡 → 网口 → IP）：网卡配置为必填项，空/未提供
    // 由 apply_network_config 统一校验拒绝（不回退默认网卡/网口）
    let cards = req.cards.as_deref().unwrap_or(&[]);
    crate::device::nic::apply_network_config(&mut tx, id, req.room_id, cards, now).await?;
    let ip_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM interface_ips WHERE device_interface_id IN (SELECT id FROM device_interfaces WHERE device_id = $1)",
    )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;

    let mut new_template_id = None;
    if req.save_as_template == Some(true) {
        // 模板名缺省回退设备名；空串（含全空白）由统一助手拒绝
        let template_name = req.template_name.as_deref().unwrap_or(&req.name);
        new_template_id = Some(
            save_device_template(
                &mut tx,
                id,
                template_name,
                DeviceTemplateValues {
                    device_type: &final_device_type,
                    brand: final_brand.as_deref(),
                    model: final_model.as_deref(),
                    description: req.description.as_deref(),
                },
                now,
            )
            .await?,
        );
    }
    let response_template_id = effective_template_id(req.template_id, new_template_id);

    tx.commit().await?;

    // req 在此之后不再使用，字段直接移动，避免逐字段克隆
    let device = Device {
        id,
        name: req.name,
        hostname: req.hostname,
        device_type: final_device_type,
        brand: final_brand,
        model: final_model,
        serial_number: req.serial_number,
        workstation_id: req.workstation_id,
        position_id: req.position_id,
        room_id: req.room_id,
        template_id: response_template_id,
        seller: req.seller,
        snmp_version: Some(snmp_version),
        snmp_community: encrypted_community,
        snmp_username: req.snmp_username,
        snmp_auth_protocol: req.snmp_auth_protocol,
        snmp_auth_password: encrypted_auth_password,
        snmp_priv_protocol: req.snmp_priv_protocol,
        snmp_priv_password: encrypted_priv_password,
        snmp_port: Some(snmp_port),
        ipmi_username: req.ipmi_username,
        ipmi_password: encrypted_ipmi_password,
        ipmi_port: Some(ipmi_port),
        ipmi_auth_algo: Some(ipmi_auth_algo),
        power_watts: req.power_watts,
        description: req.description,
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": device.name,
        "device_type": device.device_type,
        "brand": device.brand,
        "model": device.model,
        "serial_number": device.serial_number,
        "description": device.description,
        "ip_count": ip_count
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "device",
        Some(&id),
        &details,
    )
    .await;

    // 尽力而为的旁路通知：设备匹配工位且有 IP 时邮件通知管理人
    crate::device::notify::spawn_ip_notification(state.pool()?.get_conn(), id);

    let sanitized = sanitize_device_response(&device)?;
    Ok(foims_common::ok_json(sanitized, "server.device.created"))
}
