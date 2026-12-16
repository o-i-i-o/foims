//! 设备 CRUD 与跨设备列表查询。

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::crypto::{decrypt_credential_async, encrypt_password_async};
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, msg};
use foims_models::{Device, DeviceCreate, DeviceUpdate, DeviceWithDetails};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

use super::sync::DEVICE_DETAIL_COLUMNS;
use super::validate_device_type;

/// 保存模板所需的设备属性，创建与更新路径共用。
struct DeviceTemplateValues<'a> {
    device_type: &'a str,
    brand: Option<&'a str>,
    model: Option<&'a str>,
    description: Option<&'a str>,
}

/// 保存为模板：插入模板并回写设备关联，返回真实模板 id。
async fn save_device_template(
    tx: &mut sqlx::PgConnection,
    device_id: Uuid,
    template_name: &str,
    values: DeviceTemplateValues<'_>,
    now: DateTime<Utc>,
) -> Result<Uuid, AppError> {
    let template_name = template_name.trim();
    if template_name.is_empty() {
        return Err(AppError::Validation(msg(
            "server.device.validation.template_name_length",
        )));
    }
    let template_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO device_templates (id, name, device_type, brand, model, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(template_id)
    .bind(template_name)
    .bind(values.device_type)
    .bind(values.brand)
    .bind(values.model)
    .bind(values.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.device_template.name_exists"));
        }
        AppError::from(e)
    })?;

    sqlx::query("UPDATE devices SET template_id = $1 WHERE id = $2")
        .bind(template_id)
        .bind(device_id)
        .execute(&mut *tx)
        .await?;
    Ok(template_id)
}

/// 保存为模板后优先返回真实新模板 id，否则保留请求中的关联。
fn effective_template_id(requested: Option<Uuid>, saved: Option<Uuid>) -> Option<Uuid> {
    saved.or(requested)
}

/// GET /api/resources/devices：分页获取设备列表（关键字/类型/工位/机位/房间/机柜过滤与白名单排序，
/// 响应脱敏 SNMP 凭据）。
pub async fn get_devices<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    // 非法 UUID 显式 400（与 network.rs 口径一致），不静默退化为全量列表
    let workstation_id = crate::helpers::parse_optional_uuid(&query, "workstation_id")?;
    let position_id = crate::helpers::parse_optional_uuid(&query, "position_id")?;
    let device_type = query.get("device_type").cloned();
    let room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;
    let cabinet_id = crate::helpers::parse_optional_uuid(&query, "cabinet_id")?;
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY d.name DESC, d.id DESC",
        ("device_type", "desc") => "ORDER BY d.device_type DESC, d.name ASC, d.id ASC",
        ("device_type", _) => "ORDER BY d.device_type ASC, d.name ASC, d.id ASC",
        ("brand", "desc") => "ORDER BY d.brand DESC NULLS LAST, d.name ASC, d.id ASC",
        ("brand", _) => "ORDER BY d.brand ASC NULLS LAST, d.name ASC, d.id ASC",
        ("model", "desc") => "ORDER BY d.model DESC NULLS LAST, d.name ASC, d.id ASC",
        ("model", _) => "ORDER BY d.model ASC NULLS LAST, d.name ASC, d.id ASC",
        ("room_name", "desc") => "ORDER BY d.room_name DESC NULLS LAST, d.name ASC, d.id ASC",
        ("room_name", _) => "ORDER BY d.room_name ASC NULLS LAST, d.name ASC, d.id ASC",
        ("created_at", "desc") => "ORDER BY d.created_at DESC, d.id DESC",
        ("created_at", _) => "ORDER BY d.created_at ASC, d.id ASC",
        _ => "ORDER BY d.name ASC, d.id ASC",
    };

    let search_pattern = foims_common::net::escape_like(&search);

    // 动态过滤条件统一参数化构建：全部值经 push_bind 传参，
    // 不拼接用户输入原文
    fn push_device_filters(
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
        search_pattern: Option<&str>,
        workstation_id: Option<Uuid>,
        position_id: Option<Uuid>,
        device_type: Option<&str>,
        room_id: Option<Uuid>,
        cabinet_id: Option<Uuid>,
    ) {
        if let Some(pattern) = search_pattern {
            qb.push(" AND (d.name ILIKE ")
                .push_bind(pattern)
                .push(" OR d.brand ILIKE ")
                .push_bind(pattern)
                .push(" OR d.model ILIKE ")
                .push_bind(pattern)
                .push(" OR d.serial_number ILIKE ")
                .push_bind(pattern)
                .push(" OR d.description ILIKE ")
                .push_bind(pattern)
                .push(")");
        }
        if let Some(ws_id) = workstation_id {
            qb.push(" AND d.workstation_id = ").push_bind(ws_id);
        }
        if let Some(pos_id) = position_id {
            qb.push(" AND d.position_id = ").push_bind(pos_id);
        }
        if let Some(dt) = device_type {
            qb.push(" AND d.device_type = ").push_bind(dt);
        }
        if let Some(r_id) = room_id {
            qb.push(" AND d.room_id = ").push_bind(r_id);
        }
        if let Some(c_id) = cabinet_id {
            qb.push(" AND d.cabinet_id = ").push_bind(c_id);
        }
    }

    let mut count_qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT COUNT(*) FROM devices_with_details d WHERE 1=1",
    );
    push_device_filters(
        &mut count_qb,
        (!search.is_empty()).then_some(search_pattern.as_str()),
        workstation_id,
        position_id,
        device_type.as_deref(),
        room_id,
        cabinet_id,
    );
    let total: i64 = count_qb
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
        "SELECT {DEVICE_DETAIL_COLUMNS} FROM devices_with_details d WHERE 1=1"
    ));
    push_device_filters(
        &mut qb,
        (!search.is_empty()).then_some(search_pattern.as_str()),
        workstation_id,
        position_id,
        device_type.as_deref(),
        room_id,
        cabinet_id,
    );
    // 排序段为白名单常量，经 push 拼接
    qb.push(" ").push(order_clause);
    qb.push(" LIMIT ").push_bind(page_size);
    qb.push(" OFFSET ").push_bind(offset);
    let devices = qb
        .build_query_as::<DeviceWithDetails>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    let items: Vec<serde_json::Value> = devices
        .into_iter()
        .map(|d| sanitize_device_response(&d))
        .collect::<Result<Vec<_>, AppError>>()?;

    Ok(foims_common::ok_json(
        paged_response(items, total, &pagination),
        "server.device.list_retrieved",
    ))
}

/// 响应脱敏：SNMP 凭据密文不出现在任何 JSON 响应中（列表/create/update
/// 同口径），同时提供 snmp_configured 供前端判定设备是否已配置 SNMP 凭据
///（v2c 设备仅有 community，snmp_version 列有 DEFAULT 'v2c' 不能作依据）。
/// IPMI 同口径：ipmi_password 密文脱敏为 null（username 明文保留供回显），
/// ipmi_configured = username 与 password 均非空（与「已配置」判定一致）。
fn sanitize_device_response<T: serde::Serialize>(
    device: &T,
) -> Result<serde_json::Value, AppError> {
    let mut v = serde_json::to_value(device)
        .map_err(|e| AppError::Internal(msg("server.common.serialize_failed").with("error", e)))?;
    let snmp_configured = v["snmp_community"].is_string() || v["snmp_username"].is_string();
    v["snmp_configured"] = serde_json::Value::Bool(snmp_configured);
    v["snmp_community"] = serde_json::Value::Null;
    v["snmp_auth_password"] = serde_json::Value::Null;
    v["snmp_priv_password"] = serde_json::Value::Null;
    let ipmi_configured = v["ipmi_username"].is_string() && v["ipmi_password"].is_string();
    v["ipmi_configured"] = serde_json::Value::Bool(ipmi_configured);
    v["ipmi_password"] = serde_json::Value::Null;
    Ok(v)
}

/// 校验设备最终生效的 SNMP 参数：直接复用采集侧 `build_auth`，确保协议、
/// 密码最小长度、auth/priv 配对和半配置状态与实际建连完全一致。
fn validate_snmp_effective(
    version: Option<&str>,
    username: Option<&str>,
    auth_protocol: Option<&str>,
    auth_password: Option<&str>,
    priv_protocol: Option<&str>,
    priv_password: Option<&str>,
) -> Result<(), AppError> {
    let version = version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("v2c");
    if version != "v3" {
        return Ok(());
    }
    // build_auth 只区分 None/Some，纯空白用户名需在此按未配置拒绝；
    // 非空白值保持原样，确保校验的就是实际建连使用的用户名。
    let username = username.filter(|value| !value.trim().is_empty());
    let params = foims_snmp::core::SnmpParams {
        ip: String::new(),
        port: 161,
        version: version.to_string(),
        community: None,
        username: username.map(str::to_string),
        auth_proto: auth_protocol.map(str::to_string),
        auth_pass: auth_password.map(str::to_string),
        priv_proto: priv_protocol.map(str::to_string),
        priv_pass: priv_password.map(str::to_string),
        timeout_secs: 1,
        retries: 0,
    };
    foims_snmp::core::build_auth(&params)
        .map(|_| ())
        .map_err(AppError::Validation)
}

/// 双层 Option 的最终文本值：None 沿用 current，Some(None) 清空，
/// Some(Some(v)) 使用新值；空白按未配置处理，与解密后的旧凭据口径一致。
fn effective_secret<'a>(
    requested: &'a Option<Option<String>>,
    current: Option<&'a str>,
) -> Option<&'a str> {
    match requested {
        None => current.filter(|value| !value.trim().is_empty()),
        Some(Some(value)) if !value.trim().is_empty() => Some(value.as_str()),
        _ => None,
    }
}

/// CSV 导入的 SNMP 最终配置校验。
///
/// 所有密码字段均为数据库密文；None 表示未提供或沿用旧值。
/// 导出脱敏空值在 upsert 前已被省略，USM 协议、密码长度和配对规则
/// 继续复用 API 的唯一实现。
pub struct ImportedSnmpSecrets<'a> {
    pub auth_password: Option<&'a str>,
    pub priv_password: Option<&'a str>,
    pub existing_auth_password: Option<&'a str>,
    pub existing_priv_password: Option<&'a str>,
}

pub async fn validate_imported_snmp_config(
    version: Option<&str>,
    username: Option<&str>,
    auth_protocol: Option<&str>,
    priv_protocol: Option<&str>,
    secrets: ImportedSnmpSecrets<'_>,
) -> Result<(), AppError> {
    let decrypt = |value: Option<&str>| {
        let value = value.map(str::to_string);
        async move {
            match value {
                Some(encrypted) if !encrypted.trim().is_empty() => {
                    foims_common::crypto::decrypt_credential_async(Some(encrypted.as_str())).await
                }
                _ => Ok(None),
            }
        }
    };
    // 本次 CSV 非空密码在 resolve_row 中已加密，必须先解密；不能把密文
    // 当明文做长度/协议校验。未提供的列沿用数据库旧密文。
    let new_auth = decrypt(secrets.auth_password).await?;
    let new_priv = decrypt(secrets.priv_password).await?;
    let old_auth = decrypt(secrets.existing_auth_password).await?;
    let old_priv = decrypt(secrets.existing_priv_password).await?;
    let final_auth = new_auth.as_deref().or(old_auth.as_deref());
    let final_priv = new_priv.as_deref().or(old_priv.as_deref());
    validate_snmp_effective(
        version,
        username,
        auth_protocol,
        final_auth,
        priv_protocol,
        final_priv,
    )
}

/// POST /api/resources/devices：创建设备（事务内校验位置引用与房间一致性，同房间重名返回 409，
/// 网卡配置必须随请求提交）。
pub async fn create_device<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<DeviceCreate>,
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
        super::lock_device_template_rows(&mut tx, &[template_id]).await?;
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

    let encrypted_community = match &req.snmp_community {
        Some(c) if !c.is_empty() => Some(encrypt_password_async(c.clone()).await?),
        _ => None,
    };
    let encrypted_auth_password = match &req.snmp_auth_password {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p.clone()).await?),
        _ => None,
    };
    let encrypted_priv_password = match &req.snmp_priv_password {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p.clone()).await?),
        _ => None,
    };
    // IPMI 口令密文落库（AES-GCM），username/端口/算法明文；端口缺省 623
    //（ruipmi 会话端口固定 623），认证算法缺省 sha256（套件 17）。
    let encrypted_ipmi_password = match &req.ipmi_password {
        Some(p) if !p.is_empty() => Some(encrypt_password_async(p.clone()).await?),
        _ => None,
    };
    let ipmi_port = req.ipmi_port.unwrap_or(623);
    let ipmi_auth_algo = req
        .ipmi_auth_algo
        .clone()
        .unwrap_or_else(|| "sha256".to_string());

    let snmp_version = req
        .snmp_version
        .clone()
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
    super::nic::apply_network_config(&mut tx, id, req.room_id, cards, now).await?;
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
    super::notify::spawn_ip_notification(state.pool()?.get_conn(), id);

    let sanitized = sanitize_device_response(&device)?;
    Ok(foims_common::ok_json(sanitized, "server.device.created"))
}

/// GET /api/resources/devices/{id}：获取单个设备详情（网卡配置并行拉取，SNMP 凭据脱敏不回传；
/// 设备不存在返回 404）。
pub async fn get_device<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    let mut detail_query = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
        "SELECT {DEVICE_DETAIL_COLUMNS} FROM devices_with_details d WHERE d.id = "
    ));
    // 设备行与网卡配置并行拉取；三个 SNMP 凭据解密（AES-GCM）亦并行，
    // 替代原先 1(设备)+N(网卡)+M(网口)+K(IP)+3(解密) 的串行等待
    let (device_opt, cards) = tokio::join!(
        detail_query
            .push_bind(id)
            .build_query_as::<DeviceWithDetails>()
            .persistent(false)
            .fetch_optional(&conn),
        super::nic::fetch_device_network_config(&conn, id)
    );

    let device = device_opt?.ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;
    let cards = cards?;

    // SNMP 凭据不再解密回传：单条详情与列表/create/update 同口径脱敏
    //（明文凭据出 API 会把网络设备的共同体字/v3 口令暴露给所有
    // 可调用本端点的用户）；编辑态由前端以“留空表示不变更”提交
    let mut result = sanitize_device_response(&device)?;
    result["cards"] = serde_json::to_value(cards)
        .map_err(|e| AppError::Internal(msg("server.common.serialize_failed").with("error", e)))?;

    Ok(foims_common::ok_json(result, "server.device.fetched"))
}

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
    let ports_generation = req.cards.is_some().then(super::sync::next_generation);
    let ports_sync_guard = if let Some(generation) = ports_generation {
        Some(super::sync::lock_fresh_sync(id, super::sync::INTERFACE_SYNC_KIND, generation).await?)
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
        super::lock_device_template_rows(&mut tx, &[template_id]).await?;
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
        super::nic::apply_network_config(&mut tx, id, final_room_id, cards, now).await?;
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
        super::sync::mark_sync_applied(id, super::sync::INTERFACE_SYNC_KIND, generation);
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

    let cards = super::nic::fetch_device_network_config(&state.pool()?.get_conn(), id).await?;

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
    super::notify::spawn_ip_notification(state.pool()?.get_conn(), id);

    Ok(foims_common::ok_json(result, "server.device.updated"))
}

/// DELETE /api/resources/devices/{id}：删除设备（先清理线路与拓扑引用再删主记录，规避防删触发器报错；
/// 不存在返回 404）。
pub async fn delete_device<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;

    let current: Option<(Uuid, Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as("SELECT room_id, position_id, workstation_id FROM devices WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((room_id, position_id, workstation_id)) = current else {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    };
    crate::position::lock_device_space_parents(
        &mut tx,
        &[room_id],
        &position_id.into_iter().collect::<Vec<_>>(),
        &workstation_id.into_iter().collect::<Vec<_>>(),
    )
    .await?;

    // 设备下全部网口按 UUID 排序一次锁定，再清理链路，与链路写入共序。
    let interface_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM device_interfaces WHERE device_id = $1 ORDER BY id")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    crate::cable_link::lock_device_interface_rows(&mut tx, &interface_ids).await?;

    // 预清理引用本设备接口的线路：devices 级联删除 device_interfaces
    // 时会触发 cable_links 的防删触发器，直接 DELETE 会报 500 且设备
    // 永远无法删除（db-schema-review R1，已实测确认）。
    // 与 delete_device_interface / apply_network_config 的清理口径一致。
    sqlx::query(
        r"DELETE FROM cable_links
         WHERE (a_endpoint_type = 'device_interface' AND a_endpoint_id IN (SELECT id FROM device_interfaces WHERE device_id = $1))
            OR (b_endpoint_type = 'device_interface' AND b_endpoint_id IN (SELECT id FROM device_interfaces WHERE device_id = $1))",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;

    // 拓扑逻辑连线成员引用本设备端口：随设备删除一并清理
    sqlx::query(
        "DELETE FROM topology_connection_members WHERE device_id = $1 OR device_port_id IN (SELECT id FROM device_interfaces WHERE device_id = $1)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM topology_nodes WHERE device_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("DELETE FROM devices WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let details = serde_json::json!({
        "device_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "device",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.device.deleted"))
}

#[cfg(test)]
mod tests {
    use super::{effective_secret, effective_template_id, validate_snmp_effective};
    use uuid::Uuid;

    #[test]
    fn snmp最终校验_密码缺失或过短拒绝() {
        let result = validate_snmp_effective(Some("v3"), Some("  "), None, None, None, None);
        assert!(result.is_err(), "空白用户名应拒绝");

        let result =
            validate_snmp_effective(Some("v3"), Some("tester"), Some("SHA256"), None, None, None);
        assert!(result.is_err(), "有认证协议但无密码应拒绝");

        let result = validate_snmp_effective(
            Some("v3"),
            Some("tester"),
            Some("SHA256"),
            Some("short"),
            None,
            None,
        );
        assert!(result.is_err(), "少于 8 字节应拒绝");

        let result = validate_snmp_effective(
            Some("v3"),
            Some("tester"),
            Some("SHA256"),
            Some("password123"),
            Some("AES128"),
            Some("password123"),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn effective_secret_三态语义() {
        let unchanged = None;
        assert_eq!(
            effective_secret(&unchanged, Some("oldpass")),
            Some("oldpass")
        );
        let cleared = Some(None);
        assert_eq!(effective_secret(&cleared, Some("oldpass")), None);
        let replaced = Some(Some("newpass".to_string()));
        assert_eq!(
            effective_secret(&replaced, Some("oldpass")),
            Some("newpass")
        );
    }

    #[test]
    fn template_response_prefers_newly_saved_id() {
        let requested = Uuid::new_v4();
        let created = Uuid::new_v4();
        assert_eq!(
            effective_template_id(Some(requested), Some(created)),
            Some(created)
        );
        assert_eq!(
            effective_template_id(Some(requested), None),
            Some(requested)
        );
        assert_eq!(effective_template_id(None, Some(created)), Some(created));
        assert_eq!(effective_template_id(None, None), None);
    }
}
