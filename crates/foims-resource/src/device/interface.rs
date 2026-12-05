//! 统一端口模型（device_interfaces）资源管理。
//!
//! 设备端口与设备网口已合并：接口按 `physical_type`（物理形态：
//! rj45/sfp/.../virtual）与 `interface_role`（角色：management/
//! business/...）两个正交维度描述；网络设备的二层属性（port_type/
//! status/speed/vlan_id）由 SNMP 同步维护。`device_managed` 标记
//! 网口是否由设备编辑模态框托管（设备模态框新建为 true，端口模态框
//! 与 SNMP 同步生成的为 false）。未显式指定网卡的端口按名称前缀
//! 自动生成板卡网卡（如 `xg1/0/0/1` → `设备名-xg1`）。
//!
//! 更新时字段缺失表示不修改，可空字段（MAC/描述等）以 `Some(None)`
//! 显式置空。列表过滤使用 sqlx `QueryBuilder` 动态拼接，全部用户
//! 输入经 `push_bind` 参数绑定，搜索关键字先经 `escape_like` 转义。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;
use validator::Validate;

use super::nic::{
    get_or_create_auto_nic, port_group_prefix, validate_interface_role, validate_physical_type,
};
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, msg};
use foims_models::{
    DeviceInterface, DeviceInterfaceCreate, DeviceInterfaceUpdate, DeviceInterfaceWithDevice,
    SnmpPort,
};
use foims_snmp::collect::topology::ports::get_device_ports_via_snmp;
use foims_snmp::core::DeviceForSnmp;
use foims_snmp::core::truncate_to_column_width;

/// 接口联表查询列（含所属设备名），列表与单条查询共用。
const INTERFACE_WITH_DEVICE_COLUMNS: &str = "di.id, di.device_id, d.name as device_name,
                di.nic_id, di.name, di.physical_type, di.interface_role, di.mac_address, di.vlan_id,
                di.description, di.sort_order, di.port_type, di.status, di.speed, di.native_vlan_id,
                di.device_managed, di.created_at, di.updated_at";

/// 校验二层端口类型枚举（与 device_interfaces.port_type CHECK 一致）。
fn validate_port_type(port_type: &str) -> Result<(), AppError> {
    if !matches!(
        port_type,
        "access" | "trunk" | "hybrid" | "uplink" | "stack" | "console"
    ) {
        return Err(AppError::Validation(msg(
            "server.device.interface.port_type_invalid",
        )));
    }
    Ok(())
}

/// 校验端口状态枚举（SNMP 维护，应用层兜底校验）。
fn validate_port_status(status: &str) -> Result<(), AppError> {
    if !matches!(status, "up" | "down" | "admin-down") {
        return Err(AppError::Validation(msg(
            "server.device.interface.status_invalid",
        )));
    }
    Ok(())
}

/// GET /api/resources/devices/{id}/interfaces：分页获取指定设备的接口列表。
pub async fn get_device_interfaces<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);

    let total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM device_interfaces WHERE device_id = $1")
            .bind(device_id)
            .fetch_one(&state.pool()?.get_conn())
            .await?;

    let data = sqlx::query_as::<_, DeviceInterface>(
        r"SELECT * FROM device_interfaces WHERE device_id = $1 ORDER BY name LIMIT $2 OFFSET $3",
    )
    .bind(device_id)
    .bind(pagination.page_size)
    .bind(pagination.offset)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        paged_response(data, total, &pagination),
        "server.device.interface.list_retrieved",
    ))
}

/// GET /api/resources/devices/interfaces：分页获取全部设备接口（跨设备视图，
/// 关键字模糊匹配与白名单排序）。
pub async fn get_all_device_interfaces<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let search = query.get("search").cloned().unwrap_or_default();
    let search_pattern = (!search.is_empty()).then(|| foims_common::net::escape_like(&search));

    let mut count_builder = QueryBuilder::<Postgres>::new(
        "SELECT COUNT(*) FROM device_interfaces di JOIN devices d ON di.device_id = d.id",
    );
    let mut data_builder = QueryBuilder::<Postgres>::new(format!(
        "SELECT {INTERFACE_WITH_DEVICE_COLUMNS}
            FROM device_interfaces di
            JOIN devices d ON di.device_id = d.id"
    ));
    if let Some(pattern) = &search_pattern {
        for builder in [&mut count_builder, &mut data_builder] {
            builder
                .push(" WHERE d.name ILIKE ")
                .push_bind(pattern)
                .push(" OR di.name ILIKE ")
                .push_bind(pattern)
                .push(" OR di.mac_address ILIKE ")
                .push_bind(pattern)
                .push(" OR di.description ILIKE ")
                .push_bind(pattern);
        }
    }

    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    data_builder
        .push(" ORDER BY d.name, di.name LIMIT ")
        .push_bind(pagination.page_size)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let data = data_builder
        .build_query_as::<DeviceInterfaceWithDevice>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(data, total, &pagination),
        "server.device.interface.list_all_retrieved",
    ))
}

/// 解析接口的归属网卡：显式指定时校验归属本设备，否则按名称前缀
/// 自动生成/复用板卡网卡。
async fn resolve_nic_id(
    tx: &mut sqlx::PgConnection,
    device_id: Uuid,
    interface_name: &str,
    explicit_nic_id: Option<Uuid>,
) -> Result<Uuid, AppError> {
    if let Some(nic_id) = explicit_nic_id {
        let owned: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM device_nics WHERE id = $1 AND device_id = $2")
                .bind(nic_id)
                .bind(device_id)
                .fetch_optional(&mut *tx)
                .await?;
        return owned.ok_or_else(|| AppError::NotFound(msg("server.device.nic.not_found")));
    }
    let group = port_group_prefix(interface_name);
    get_or_create_auto_nic(tx, device_id, group).await
}

/// POST /api/resources/devices/{id}/interfaces：为设备创建网络接口（同设备内
/// 名称唯一、MAC 全局唯一，存在性检查与写入同事务：角色/物理类型缺失 400、
/// 设备不存在 404、重名或 MAC 已占用 409）。
///
/// 端口模态框/SNMP 同步创建的接口默认 `device_managed = false`
/// （不在设备模态框展示）；设备模态框整体同步走 `nic::apply_network_config`。
pub async fn create_device_interface<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<DeviceInterfaceCreate>,
) -> Result<Response, AppError> {
    req.validate()?;
    let interface_write = super::sync::lock_manual_interface_write(device_id).await?;

    // 显式必填：缺省值会掩盖调用方漏传字段（审计 #12），
    // 前端表单在提交前已回填默认选项
    let Some(physical_type) = req.physical_type.as_deref() else {
        return Err(AppError::Validation(msg(
            "server.device.interface.physical_type_required",
        )));
    };
    validate_physical_type(physical_type)?;
    let Some(interface_role) = req.interface_role.as_deref() else {
        return Err(AppError::Validation(msg(
            "server.device.interface.interface_role_required",
        )));
    };
    validate_interface_role(interface_role)?;
    let port_type = req.port_type.as_deref().unwrap_or("access");
    validate_port_type(port_type)?;
    let status = req.status.as_deref().unwrap_or("up");
    validate_port_status(status)?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    let device_exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
            .bind(device_id)
            .fetch_one(&mut *tx)
            .await?;
    if !device_exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let interface_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM device_interfaces WHERE device_id = $1 AND name = $2)",
    )
    .bind(device_id)
    .bind(&req.name)
    .fetch_one(&mut *tx)
    .await?;
    if interface_exists {
        return Err(AppError::Conflict(msg(
            "server.device.interface.name_exists",
        )));
    }

    let nic_id = resolve_nic_id(&mut tx, device_id, &req.name, req.nic_id).await?;

    // MAC 归一为规范形态并做全局唯一预检：同一物理网卡只允许一个网口
    let mac_address = crate::helpers::normalize_mac_input(req.mac_address.as_deref())?;
    if let Some(mac) = mac_address.as_deref() {
        crate::helpers::ensure_mac_available(&mut *tx, mac, None).await?;
    }

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r"INSERT INTO device_interfaces (
            id, device_id, nic_id, name, physical_type, interface_role, mac_address,
            vlan_id, description, port_type, status, speed, native_vlan_id, device_managed, sort_order,
            created_at, updated_at
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, 0, $15, $16)",
    )
    .bind(id)
    .bind(device_id)
    .bind(nic_id)
    .bind(&req.name)
    .bind(physical_type)
    .bind(interface_role)
    .bind(&mac_address)
    .bind(req.vlan_id)
    .bind(&req.description)
    .bind(port_type)
    .bind(status)
    .bind(&req.speed)
    .bind(req.native_vlan_id)
    .bind(req.device_managed.unwrap_or(false))
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        super::sync::interface_unique_conflict(&e, mac_address.as_deref())
            .unwrap_or_else(|| AppError::from(e))
    })?;

    let data =
        sqlx::query_as::<_, DeviceInterface>("SELECT * FROM device_interfaces WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    tx.commit().await?;
    interface_write.mark_applied();

    let details = serde_json::json!({
        "device_id": device_id,
        "name": data.name,
        "physical_type": data.physical_type,
        "interface_role": data.interface_role,
        "mac_address": data.mac_address,
        "device_managed": data.device_managed
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "device_interface",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        data,
        "server.device.interface.created",
    ))
}

/// GET /api/resources/devices/interfaces/{interface_id}：获取单个接口详情
/// （含所属设备名），接口不存在 404。
pub async fn get_device_interface<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(interface_id): Path<Uuid>,
) -> Result<Response, AppError> {
    // 列清单来自内部常量，id 经 push_bind 传参
    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(format!(
        "SELECT {INTERFACE_WITH_DEVICE_COLUMNS}
            FROM device_interfaces di
            JOIN devices d ON di.device_id = d.id
            WHERE di.id = "
    ));
    qb.push_bind(interface_id);
    let data = qb
        .build_query_as::<DeviceInterfaceWithDevice>()
        .persistent(false)
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.interface.not_found")))?;

    Ok(foims_common::ok_json(
        data,
        "server.device.interface.fetched",
    ))
}

/// PUT /api/resources/devices/interfaces/{interface_id}：更新网络接口
/// （接口不存在 404、重名或 MAC 已占用 409）。
///
/// 普通字段缺失表示不修改（`COALESCE` 保留旧值）；可空字段
/// （MAC/描述/速率）为 `Option<Option<T>>`，
/// `Some(None)` 显式置空、外层 `None` 不修改；`device_managed`
/// 缺失不修改（SNMP 覆盖同步时保留托管状态）。
pub async fn update_device_interface<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(interface_id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<DeviceInterfaceUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    if let Some(physical_type) = req.physical_type.as_deref() {
        validate_physical_type(physical_type)?;
    }
    if let Some(interface_role) = req.interface_role.as_deref() {
        validate_interface_role(interface_role)?;
    }
    if let Some(port_type) = req.port_type.as_deref() {
        validate_port_type(port_type)?;
    }
    if let Some(status) = req.status.as_deref() {
        validate_port_status(status)?;
    }

    let device_id: Uuid =
        sqlx::query_scalar("SELECT device_id FROM device_interfaces WHERE id = $1")
            .bind(interface_id)
            .fetch_optional(&state.pool()?.get_conn())
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.device.interface.not_found")))?;
    let interface_write = super::sync::lock_manual_interface_write(device_id).await?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    // MAC 三态：缺省不修改；Some(None) 显式置空；Some(Some(v)) 归一后落库。
    // 归一与唯一预检放同一事务，避开预检-写入窗口的形态差异误报
    let mac_update: Option<Option<String>> = match &req.mac_address {
        Some(raw) => Some(crate::helpers::normalize_mac_input(raw.as_deref())?),
        None => None,
    };
    if let Some(Some(mac)) = &mac_update {
        crate::helpers::ensure_mac_available(&mut *tx, mac, Some(interface_id)).await?;
    }

    let mut builder = QueryBuilder::<Postgres>::new("UPDATE device_interfaces SET ");
    {
        // separated 会在非首个 push 前自动插入分隔符，因此列名片段用 push、
        // 绑定值紧随其后用 push_bind_unseparated，避免生成 "col = , $1"。
        // 非空列（name/physical_type/interface_role/port_type/status）仅当
        // 请求携带时才进 SET，缺失绑 NULL 会违反 NOT NULL 约束；
        // 可空列同理按需进 SET，bind 对 Option 直接编码（Some→值，None→NULL）
        let mut sep = builder.separated(", ");
        if let Some(name) = &req.name {
            sep.push("name = ").push_bind_unseparated(name);
        }
        if let Some(physical_type) = &req.physical_type {
            sep.push("physical_type = ")
                .push_bind_unseparated(physical_type);
        }
        if let Some(interface_role) = &req.interface_role {
            sep.push("interface_role = ")
                .push_bind_unseparated(interface_role);
        }
        if let Some(mac_address) = &mac_update {
            sep.push("mac_address = ")
                .push_bind_unseparated(mac_address);
        }
        if let Some(vlan_id) = req.vlan_id {
            sep.push("vlan_id = ").push_bind_unseparated(vlan_id);
        }
        if let Some(description) = &req.description {
            sep.push("description = ")
                .push_bind_unseparated(description);
        }
        if let Some(port_type) = &req.port_type {
            sep.push("port_type = ").push_bind_unseparated(port_type);
        }
        if let Some(status) = &req.status {
            sep.push("status = ").push_bind_unseparated(status);
        }
        if let Some(speed) = &req.speed {
            sep.push("speed = ").push_bind_unseparated(speed);
        }
        if let Some(native_vlan_id) = req.native_vlan_id {
            sep.push("native_vlan_id = ")
                .push_bind_unseparated(native_vlan_id);
        }
        if let Some(device_managed) = req.device_managed {
            sep.push("device_managed = ")
                .push_bind_unseparated(device_managed);
        }
        sep.push("updated_at = ").push_bind_unseparated(Utc::now());
    }
    builder.push(" WHERE id = ").push_bind(interface_id);

    let result = builder
        .build()
        .persistent(false)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            super::sync::interface_unique_conflict(
                &e,
                mac_update.as_ref().and_then(|mac| mac.as_deref()),
            )
            .unwrap_or_else(|| AppError::from(e))
        })?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(msg("server.device.interface.not_found")));
    }

    let data =
        sqlx::query_as::<_, DeviceInterface>("SELECT * FROM device_interfaces WHERE id = $1")
            .bind(interface_id)
            .fetch_one(&mut *tx)
            .await?;

    tx.commit().await?;
    interface_write.mark_applied();

    let details = serde_json::json!({
        "device_id": data.device_id,
        "name": data.name,
        "physical_type": data.physical_type,
        "interface_role": data.interface_role,
        "mac_address": data.mac_address,
        "device_managed": data.device_managed
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "device_interface",
        Some(&interface_id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        data,
        "server.device.interface.updated",
    ))
}

/// DELETE /api/resources/devices/interfaces/{interface_id}：删除网络接口
/// （接口不存在 404）。
///
/// 接口可能被 IP 地址与物理链路引用，在同一事务内先清理关联数据
/// 再删除接口，避免外键约束与防删触发器（cable_links 侧）报错；
/// 随后清理不再被引用的空网卡（自动板卡随之消失）。
pub async fn delete_device_interface<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(interface_id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let device_id: Uuid =
        sqlx::query_scalar("SELECT device_id FROM device_interfaces WHERE id = $1")
            .bind(interface_id)
            .fetch_optional(&state.pool()?.get_conn())
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.device.interface.not_found")))?;
    let interface_write = super::sync::lock_manual_interface_write(device_id).await?;
    let mut tx = state.pool()?.get_conn().begin().await?;

    let interface_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM device_interfaces WHERE id = $1)",
    )
    .bind(interface_id)
    .fetch_one(&mut *tx)
    .await?;
    if !interface_exists {
        return Err(AppError::NotFound(msg("server.device.interface.not_found")));
    }

    sqlx::query("DELETE FROM interface_ips WHERE device_interface_id = $1")
        .bind(interface_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r"DELETE FROM cable_links
         WHERE (a_endpoint_type = 'device_interface' AND a_endpoint_id = $1)
            OR (b_endpoint_type = 'device_interface' AND b_endpoint_id = $1)",
    )
    .bind(interface_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM device_interfaces WHERE id = $1")
        .bind(interface_id)
        .execute(&mut *tx)
        .await?;

    // 清理不再被引用的网卡（限定本设备：全局清理会顺带影响其他设备
    // 并发操作留下的待清理网卡，作用域应收敛到本次删除的设备）
    super::sync::delete_orphan_nics(&mut tx, device_id, None).await?;

    // 被删网口上的地址可能正是设备的管理地址：同事务刷新主机监控
    // （SNMP 来源）行的 ip
    super::host_monitor::sync_snmp_host_ip(tx.as_mut(), device_id).await?;

    tx.commit().await?;
    interface_write.mark_applied();

    let details = serde_json::json!({
        "interface_id": interface_id
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "device_interface",
        Some(&interface_id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.device.interface.deleted"))
}

/// device_interfaces.name 列宽（VARCHAR(50)，与建表契约一致）
const INTERFACE_NAME_MAX_CHARS: usize = 50;

/// 构造 SNMP 新端口批量 INSERT；空有效行返回 None，绝不调用 push_values。
fn build_ports_insert(
    device_id: Uuid,
    port_rows: &[(DeviceInterfaceCreate, Uuid)],
    now: DateTime<Utc>,
) -> Option<QueryBuilder<Postgres>> {
    if port_rows.is_empty() {
        return None;
    }
    let mut builder = QueryBuilder::<Postgres>::new(
        r"INSERT INTO device_interfaces (
            id, device_id, nic_id, name, physical_type, interface_role,
            mac_address, vlan_id, description, port_type, status, speed,
            device_managed, sort_order, created_at, updated_at
        )",
    );
    builder.push_values(port_rows.iter(), |mut row, (req, nic_id)| {
        row.push_bind(Uuid::new_v4())
            .push_bind(device_id)
            .push_bind(*nic_id)
            .push_bind(&req.name)
            .push_bind(req.physical_type.as_deref().unwrap_or("other"))
            .push_bind(req.interface_role.as_deref().unwrap_or("business"))
            .push_bind(&req.mac_address)
            .push_bind(req.vlan_id)
            .push_bind(&req.description)
            .push_bind(req.port_type.as_deref().unwrap_or("access"))
            .push_bind(req.status.as_deref().unwrap_or("up"))
            .push_bind(&req.speed)
            .push_bind(false)
            .push_bind(0)
            .push_bind(now)
            .push_bind(now);
    });
    builder.push(" ON CONFLICT (device_id, name) DO NOTHING");
    Some(builder)
}

/// 将 SNMP 拉取的端口映射为统一接口写入参数（未指定网卡前缀）。
fn snmp_port_to_create(port: &SnmpPort) -> DeviceInterfaceCreate {
    let description = port
        .description
        .as_deref()
        .filter(|d| !d.is_empty())
        .map(str::to_string);
    // name 列宽 VARCHAR(50)：ifName/ifDescr 可能超长（如含描述性文本），
    // 整批 INSERT 会因单行超宽整批失败，入库前按字符截断（与 mac.rs
    // 的 interface 列处理同口径）；网卡前缀分组使用截断后的名称
    let name = truncate_to_column_width(&port.name, INTERFACE_NAME_MAX_CHARS);
    DeviceInterfaceCreate {
        name,
        nic_id: None,
        physical_type: Some("other".to_string()),
        interface_role: Some("business".to_string()),
        mac_address: None,
        vlan_id: port.vlan_id,
        description,
        port_type: port.port_type.clone(),
        status: port.status.clone(),
        speed: port.speed.clone(),
        // SNMP 同步来源不涉及 hybrid 端口的 Native VLAN 配置
        native_vlan_id: None,
        device_managed: Some(false),
    }
}

/// POST /api/resources/devices/{id}/interfaces/sync-snmp：从 SNMP 同步设备端口
/// （批量入库，未指定类型时回退默认值）：设备不存在 404、未配管理地址或采集
/// 失败 400。
///
/// 两语句同事务，先 UPDATE 后 INSERT：
/// 1. UPDATE 以本批 SNMP 采集值刷新已存在端口的二层属性
///    （port_type/status/speed/vlan_id，`COALESCE` 使采集缺失的字段
///    保留原值，避免无 VLAN 表设备上的手动配置被默认值覆盖）；
/// 2. INSERT 对不存在的新端口以 `(device_id, name)` 唯一约束
///    `ON CONFLICT DO NOTHING` 入库（单次往返），网卡按端口名前缀
///    自动生成板卡；同步来源接口一律不托管（`device_managed = false`，
///    不进设备模态框）。
///
/// UPDATE 先行保证 INSERT 的新行不会被同一事务再次更新。
pub async fn sync_ports_from_snmp<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let generation = super::sync::next_generation();
    let switch_data = sqlx::query_as::<_, DeviceForSnmp>(
        r"SELECT
            id, name, snmp_version, snmp_community,
            snmp_username, snmp_auth_protocol,
            snmp_auth_password, snmp_priv_protocol,
            snmp_priv_password, snmp_port
        FROM devices WHERE id = $1",
    )
    .bind(device_id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;

    let ip_address = foims_common::db::device_probe_ip(&state.pool()?.get_conn(), &device_id)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;

    let snmp_params = switch_data.to_snmp_params_async(&ip_address).await?;

    let ports = get_device_ports_via_snmp(&snmp_params).await.map_err(|e| {
        AppError::Snmp(msg("server.device.snmp.ports_fetch_failed").with("error", e))
    })?;

    let now = Utc::now();
    let mut saved_count = 0usize;
    let mut updated_count = 0usize;
    let mut skipped_count = 0usize;
    if !ports.is_empty() {
        let sync_guard =
            super::sync::lock_fresh_sync(device_id, super::sync::INTERFACE_SYNC_KIND, generation)
                .await?;
        let mut tx = state.pool()?.get_conn().begin().await?;

        // 按分组前缀预先创建板卡网卡，避免逐端口重复查询
        let mut nic_cache: HashMap<String, Uuid> = HashMap::new();
        let mut port_rows = Vec::with_capacity(ports.len());
        for port in &ports {
            let req = snmp_port_to_create(port);
            // 设备侧数据不可信：vlan_id 超出 1..=4094 等非法端口跳过，
            // 避免单条异常数据导致整批 INSERT 失败
            if let Err(e) = req.validate() {
                skipped_count += 1;
                foims_common::log_warn!(
                    "log.device.snmp_port_invalid",
                    device_id = device_id,
                    name = req.name,
                    error = e
                );
                continue;
            }
            let group = port_group_prefix(&req.name).to_string();
            let nic_id = if let Some(id) = nic_cache.get(&group) {
                *id
            } else {
                let id = get_or_create_auto_nic(&mut tx, device_id, &group).await?;
                nic_cache.insert(group, id);
                id
            };
            port_rows.push((req, nic_id));
        }

        // 先以 SNMP 采集值刷新已存在端口的二层属性（None 保留原值）；
        // 须在 INSERT 之前执行，使新插入行不会出现在本语句的更新范围
        if !port_rows.is_empty() {
            let mut update_builder = QueryBuilder::<Postgres>::new(
                r"UPDATE device_interfaces di SET
                    port_type = COALESCE(v.port_type, di.port_type),
                    status = COALESCE(v.status, di.status),
                    speed = COALESCE(v.speed, di.speed),
                    vlan_id = COALESCE(v.vlan_id, di.vlan_id),
                    updated_at = ",
            );
            update_builder.push_bind(now).push(" FROM (VALUES ");
            for (idx, (req, _)) in port_rows.iter().enumerate() {
                if idx > 0 {
                    update_builder.push(", ");
                }
                update_builder
                    .push("(")
                    .push_bind(device_id)
                    .push(", ")
                    .push_bind(&req.name)
                    .push(", ")
                    .push_bind(req.port_type.as_deref())
                    .push(", ")
                    .push_bind(req.status.as_deref())
                    .push(", ")
                    .push_bind(&req.speed)
                    .push(", ")
                    .push_bind(req.vlan_id)
                    .push(")");
            }
            update_builder.push(
                ") AS v(device_id, name, port_type, status, speed, vlan_id)
                  WHERE di.device_id = v.device_id AND di.name = v.name",
            );
            updated_count = update_builder
                .build()
                .persistent(false)
                .execute(&mut *tx)
                .await?
                .rows_affected() as usize;
        }

        // 全部采集行校验失败时返回 None，不调用 push_values。
        if let Some(mut builder) = build_ports_insert(device_id, &port_rows, now) {
            saved_count = builder
                .build()
                .persistent(false)
                .execute(&mut *tx)
                .await?
                .rows_affected() as usize;
        }
        tx.commit().await?;
        super::sync::mark_sync_applied(device_id, super::sync::INTERFACE_SYNC_KIND, generation);
        drop(sync_guard);
    }

    let saved_interfaces = sqlx::query_as::<_, DeviceInterface>(
        "SELECT * FROM device_interfaces WHERE device_id = $1 ORDER BY name",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if ports.is_empty() {
        msg("server.device.interface.snmp_no_ports")
    } else if saved_count > 0 || updated_count > 0 {
        if skipped_count > 0 {
            msg("server.device.interface.sync_partial")
                .with("saved", saved_count)
                .with("updated", updated_count)
                .with("skipped", skipped_count)
        } else {
            msg("server.device.interface.sync_saved")
                .with("saved", saved_count)
                .with("updated", updated_count)
        }
    } else {
        msg("server.device.interface.sync_all_skipped").with("skipped", skipped_count)
    };

    Ok(foims_common::ok_json(saved_interfaces, message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_port_rows_do_not_build_values_insert() {
        let rows: Vec<(DeviceInterfaceCreate, Uuid)> = Vec::new();
        assert!(build_ports_insert(Uuid::new_v4(), &rows, Utc::now()).is_none());
    }

    #[test]
    fn nonempty_port_rows_build_values_insert() {
        let request = DeviceInterfaceCreate {
            name: "G1/0/1".to_string(),
            nic_id: None,
            physical_type: Some("other".to_string()),
            interface_role: Some("business".to_string()),
            mac_address: None,
            vlan_id: None,
            description: None,
            port_type: Some("access".to_string()),
            status: Some("up".to_string()),
            speed: None,
            native_vlan_id: None,
            device_managed: Some(false),
        };
        let rows = vec![(request, Uuid::new_v4())];
        let builder = build_ports_insert(Uuid::new_v4(), &rows, Utc::now());
        let Some(builder) = builder else {
            panic!("非空端口行应生成 INSERT");
        };
        let sql = builder.sql().as_str().to_string();
        assert!(sql.contains("VALUES"));
        assert!(sql.contains("ON CONFLICT (device_id, name)"));
    }
}
