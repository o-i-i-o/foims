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

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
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
    PortSyncResult, SnmpIpEntry, SnmpPort,
};
use foims_snmp::collect::topology::ips::{DeviceIps, get_device_ips_via_snmp};
use foims_snmp::collect::topology::ports::get_device_ports_via_snmp;
use foims_snmp::core::DeviceForSnmp;
use foims_snmp::core::truncate_to_column_width;

/// 接口联表查询列（含所属设备名），列表与单条查询共用。
const INTERFACE_WITH_DEVICE_COLUMNS: &str = "di.id, di.device_id, d.name as device_name,
                di.nic_id, di.name, di.if_index, di.if_name, di.if_alias, di.if_type,
                di.physical_type, di.interface_role, di.mac_address, di.vlan_id,
                di.description, di.sort_order, di.port_type, di.status, di.speed, di.native_vlan_id,
                di.device_managed, di.last_change_at, di.created_at, di.updated_at";

/// ifType → 物理类型映射（纯函数）：虚拟类 ifType（软件环路/propVirtual/
/// tunnel/L3VLAN）→ virtual，无线（ieee802dot11）→ wifi；以太网类
///（6/62/117）按 ifDescr 关键词区分铜口/光口（SFP/XFP/QSFP/光纤词命中
/// → sfp，否则 rj45），其余 ifType → other。
fn map_physical_type(if_type: Option<i32>, descr: &str) -> &'static str {
    match if_type {
        Some(24 | 53 | 131 | 136) => "virtual",
        Some(71) => "wifi",
        Some(6 | 62 | 117) => {
            let lower = descr.to_lowercase();
            let fiber = [
                "sfp", "xfp", "qsfp", "fiber", "fibre", "光", "basex", "base-x",
            ]
            .iter()
            .any(|kw| lower.contains(kw));
            if fiber { "sfp" } else { "rj45" }
        }
        _ => "other",
    }
}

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
        r"SELECT * FROM device_interfaces WHERE device_id = $1 ORDER BY name ASC, id ASC LIMIT $2 OFFSET $3",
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
        .push(" ORDER BY d.name ASC, di.name ASC, di.id ASC LIMIT ")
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

    // 先锁定端点再清理链路，与链路创建/改挂及设备级联删除互斥。
    let locked = crate::cable_link::lock_device_interface_rows(&mut tx, &[interface_id]).await?;
    if locked == 0 {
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
/// device_interfaces.if_name 列宽
const INTERFACE_IF_NAME_MAX_CHARS: usize = 64;
/// device_interfaces.if_alias 列宽
const INTERFACE_IF_ALIAS_MAX_CHARS: usize = 255;

/// SNMP 端口同步的中间行：已完成列宽截断与 MAC 归一。
struct SyncPortRow {
    name: String,
    if_index: Option<i32>,
    if_name: Option<String>,
    if_alias: Option<String>,
    if_type: Option<i32>,
    mac: Option<String>,
    vlan_id: Option<i32>,
    port_type: Option<String>,
    status: Option<String>,
    speed: Option<String>,
    description: Option<String>,
    /// 最近一次链路状态变化时刻（采集侧已换算，缺测保留原值）
    last_change_at: Option<chrono::DateTime<Utc>>,
}

/// 清洗 SNMP 文本字段：trim、去控制字符、按列宽截断；空串归为 None。
fn clean_snmp_field(value: Option<&str>, max_chars: usize) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_to_column_width(cleaned, max_chars))
    }
}

/// 仅保留数据库 CHECK 白名单内的枚举值，异常值按未采集处理。
fn sanitize_enum(value: Option<&str>, allowed: &[&str]) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| allowed.contains(value))
        .map(str::to_string)
}

fn build_sync_port(port: &SnmpPort) -> SyncPortRow {
    let mac = port
        .if_phys_address
        .as_deref()
        .filter(|m| foims_common::net::valid_mac(m))
        .map(foims_common::net::canonical_mac);
    SyncPortRow {
        name: truncate_to_column_width(&port.name, INTERFACE_NAME_MAX_CHARS),
        if_index: port.if_index,
        if_name: clean_snmp_field(port.if_name.as_deref(), INTERFACE_IF_NAME_MAX_CHARS),
        if_alias: clean_snmp_field(port.if_alias.as_deref(), INTERFACE_IF_ALIAS_MAX_CHARS),
        if_type: port.if_type,
        mac,
        vlan_id: port.vlan_id,
        port_type: sanitize_enum(
            port.port_type.as_deref(),
            &["access", "trunk", "hybrid", "uplink", "stack", "console"],
        ),
        status: sanitize_enum(port.status.as_deref(), &["up", "down", "admin-down"]),
        speed: port.speed.clone(),
        description: clean_snmp_field(port.description.as_deref(), 4096),
        last_change_at: port.last_change_at,
    }
}

/// 管理口规范名：优先 ifName，其次 ifDescr（已截断），最后 if{ifIndex}。
fn canonical_management_name(port: &SnmpPort) -> Option<String> {
    if let Some(name) = clean_snmp_field(port.if_name.as_deref(), INTERFACE_NAME_MAX_CHARS) {
        return Some(name);
    }
    if let Some(name) = clean_snmp_field(Some(&port.name), INTERFACE_NAME_MAX_CHARS) {
        return Some(name);
    }
    port.if_index.map(|idx| format!("if{idx}"))
}

/// 选取管理口：IP-MIB 中拥有探测 IP 的端口；多命中时物理口优先、ifIndex 最小。
fn select_management_port(
    ports: &[SnmpPort],
    ips: &[SnmpIpEntry],
    probe_ip: &str,
) -> Option<usize> {
    let probe = probe_ip.parse::<IpAddr>().ok()?;
    let mut best: Option<(u8, i32, usize)> = None;
    for (idx, port) in ports.iter().enumerate() {
        let Some(if_index) = port.if_index else {
            continue;
        };
        let owns_probe = ips.iter().any(|entry| {
            entry.if_index == if_index
                && entry
                    .ip_address
                    .parse::<IpAddr>()
                    .ok()
                    .is_some_and(|ip| ip == probe)
        });
        if !owns_probe {
            continue;
        }
        let priority = if matches!(port.if_type, Some(6 | 62 | 117)) {
            0
        } else {
            1
        };
        if best.is_none_or(|(p, i, _)| (priority, if_index) < (p, i)) {
            best = Some((priority, if_index, idx));
        }
    }
    best.map(|(_, _, idx)| idx)
}

/// 同一批 ifPhysAddress 去重：物理以太网口且 ifIndex 最小者保留 MAC，
/// 其余置空（LAG/子接口/堆叠共享 MAC 时不违反全局唯一索引）。
fn dedupe_batch_macs(rows: &mut [SyncPortRow]) {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&idx| {
        let physical = matches!(rows[idx].if_type, Some(6 | 62 | 117));
        (
            if physical { 0 } else { 1 },
            rows[idx].if_index.unwrap_or(i32::MAX),
            idx,
        )
    });
    let mut seen = HashSet::new();
    for idx in order {
        if let Some(mac) = rows[idx].mac.as_deref()
            && !seen.insert(foims_common::net::normalize_mac(mac))
        {
            rows[idx].mac = None;
        }
    }
}

/// 设备自身地址可用性过滤（与 SNMP 采集侧同口径）。
fn usable_self_ip(raw: &str) -> Option<(String, i16)> {
    let ip = raw.parse::<IpAddr>().ok()?;
    let usable = match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback() && !v4.is_unspecified() && !v4.is_multicast() && !v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
        }
    };
    usable.then(|| (ip.to_string(), if ip.is_ipv4() { 4 } else { 6 }))
}

/// 解析 SNMP 发现地址所属网段：只接受设备所在房间已绑定的网段。
///
/// 不再使用全局最长前缀兜底，否则会把地址挂到设备房间之外，绕过
/// 人工 IP 的同一业务不变量。房间行锁与房间整体替换绑定互斥；无匹配
/// 网段由调用方计数跳过，不影响本轮端口台账保存。
async fn resolve_interface_subnet(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    device_id: Uuid,
    ip_address: &str,
) -> Result<Option<Uuid>, AppError> {
    let room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
        .bind(device_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;
    crate::helpers::lock_device_room_for_ip_write(tx, device_id, room_id).await?;
    let subnet = sqlx::query_scalar(
        r"SELECT nc.id
            FROM room_networks rn
            JOIN network_cidrs nc ON rn.subnet_id = nc.id
           WHERE rn.room_id = $1
             AND ((nc.ipv4_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv4_cidr::inet)
               OR (nc.ipv6_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv6_cidr::inet))
           ORDER BY CASE WHEN family(CAST($2 AS INET)) = 4
                    THEN COALESCE(masklen(nc.ipv4_cidr), 0)
                    ELSE COALESCE(masklen(nc.ipv6_cidr), 0) END DESC
           LIMIT 1",
    )
    .bind(room_id)
    .bind(ip_address)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(subnet)
}

/// 端口同步计数（手动路由响应组装与系统任务 `snmp_inventory_sync` 摘要共用）。
/// `port_failures` 为逐行隔离后仍失败的行数；`ports_collected` 为本轮
/// SNMP walk 到的端口数（为 0 时路由消息提示设备无端口产出）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PortSyncOutcome {
    pub saved: usize,
    pub updated: usize,
    pub removed: usize,
    pub ips_saved: usize,
    pub ips_conflict: usize,
    pub ips_skipped_no_subnet: usize,
    pub port_failures: usize,
    pub ports_collected: usize,
    pub mgmt_renamed: bool,
    pub mgmt_rename_skipped: bool,
    pub mgmt_ip_not_found: bool,
}

/// 端口台账同步服务函数（手动路由与系统任务 `snmp_inventory_sync` 共用）：
/// 经 SNMP 采集端口与自身 IP 并落库，返回同步计数；设备不存在 404、
/// 未配管理地址或采集失败均返回错误。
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
pub async fn sync_ports_from_snmp_inner(
    pool: &sqlx::PgPool,
    device_id: Uuid,
) -> Result<PortSyncOutcome, AppError> {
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
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;

    let ip_address = foims_common::db::device_probe_ip(pool, &device_id)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;

    let snmp_params = switch_data.to_snmp_params_async(&ip_address).await?;

    let ports = get_device_ports_via_snmp(&snmp_params).await.map_err(|e| {
        AppError::Snmp(msg("server.device.snmp.ports_fetch_failed").with("error", e))
    })?;
    // 自身地址表失败不阻断端口同步；失败地址族不做 snmp IP 清理，避免用
    // 不完整快照误删存量地址
    let self_ips = match get_device_ips_via_snmp(&snmp_params).await {
        Ok(ips) => ips,
        Err(error) => {
            foims_common::log_warn!(
                "log.device.snmp.ips_fetch_failed",
                device_id = device_id,
                error = error.message().log_string()
            );
            DeviceIps::default()
        }
    };

    let now = Utc::now();
    let mut outcome = PortSyncOutcome {
        ports_collected: ports.len(),
        ..PortSyncOutcome::default()
    };
    let mut mgmt_interface_id: Option<Uuid> = None;

    if !ports.is_empty() {
        let sync_guard =
            super::sync::lock_fresh_sync(device_id, super::sync::INTERFACE_SYNC_KIND, generation)
                .await?;
        let mut tx = pool.begin().await?;
        // 同一事务稍后会写自身 IP；网络锁必须先于端口行锁与房间锁，
        // 与人工 IP/网段变更保持“网络→房间→设备”的统一顺序。
        crate::network::acquire_network_cidr_write_lock(&mut tx).await?;

        // 后续陈旧/重复端口 DELETE 前统一锁住本设备全部网口，与链路
        // 创建/改挂及人工删除共用端点锁，避免 NOT EXISTS 检查后插入链路。
        let interface_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM device_interfaces WHERE device_id = $1 ORDER BY id")
                .bind(device_id)
                .fetch_all(&mut *tx)
                .await?;
        crate::cable_link::lock_device_interface_rows(&mut tx, &interface_ids).await?;

        let mut rows: Vec<SyncPortRow> = ports.iter().map(build_sync_port).collect();
        dedupe_batch_macs(&mut rows);

        // 管理 IP 锚定：用探测 IP 找回真实管理口，纠正人工默认名（如 eth0 → GE0/1）
        match select_management_port(&ports, &self_ips.entries, &ip_address) {
            Some(mgmt_pos) => {
                let port = &ports[mgmt_pos];
                let row = &rows[mgmt_pos];
                if let Some(if_index) = port.if_index {
                    let manual: Option<(Uuid, String)> = sqlx::query_as(
                        r"SELECT di.id, di.name
                            FROM device_interfaces di
                            JOIN interface_ips i ON i.device_interface_id = di.id
                           WHERE di.device_id = $1 AND i.ip_address = CAST($2 AS INET)
                           ORDER BY i.created_at, i.id
                           LIMIT 1",
                    )
                    .bind(device_id)
                    .bind(&ip_address)
                    .fetch_optional(&mut *tx)
                    .await?;
                    match manual {
                        Some((manual_id, old_name)) => {
                            let canonical = canonical_management_name(port);
                            // 历史重复导入：先删除无连线、无 IP、非托管的同
                            // ifIndex/同名行，避免改名/改 if_index 时撞唯一索引；
                            // 有 IP 的重复行不删（interface_ips 外键级联会丢人工地址）
                            if let Some(canonical) = canonical.as_deref() {
                                sqlx::query(
                                    r"DELETE FROM device_interfaces d
                                       WHERE d.device_id = $1
                                         AND d.id <> $2
                                         AND d.device_managed = false
                                         AND (d.if_index = $3 OR d.name = $4)
                                         AND NOT EXISTS (
                                               SELECT 1 FROM cable_links c
                                                WHERE (c.a_endpoint_type = 'device_interface' AND c.a_endpoint_id = d.id)
                                                   OR (c.b_endpoint_type = 'device_interface' AND c.b_endpoint_id = d.id)
                                         )
                                         AND NOT EXISTS (
                                               SELECT 1 FROM interface_ips i
                                                WHERE i.device_interface_id = d.id
                                         )",
                                )
                                .bind(device_id)
                                .bind(manual_id)
                                .bind(if_index)
                                .bind(canonical)
                                .execute(&mut *tx)
                                .await?;
                            }

                            let rename_conflict: bool = sqlx::query_scalar(
                                r"SELECT EXISTS(
                                      SELECT 1 FROM device_interfaces
                                       WHERE device_id = $1 AND name = $2 AND id <> $3
                                  )",
                            )
                            .bind(device_id)
                            .bind(canonical.as_deref())
                            .bind(manual_id)
                            .fetch_one(&mut *tx)
                            .await?;
                            let new_name = if rename_conflict {
                                None
                            } else {
                                canonical.clone()
                            };
                            if rename_conflict && canonical.is_some() {
                                outcome.mgmt_rename_skipped = true;
                            }

                            let virtual_port = matches!(port.if_type, Some(24 | 53 | 131 | 136));
                            // 全局 MAC 唯一：已被其他接口占用则本轮不写 MAC（不抢占）
                            let mac = match row.mac.as_deref() {
                                Some(mac) => {
                                    let owner: Option<Uuid> = sqlx::query_scalar(
                                        r"SELECT id FROM device_interfaces
                                           WHERE translate(upper(mac_address), ':-. ', '') = $1
                                             AND ($2::uuid IS NULL OR id <> $2)
                                           LIMIT 1",
                                    )
                                    .bind(foims_common::net::normalize_mac(mac))
                                    .bind(manual_id)
                                    .fetch_optional(&mut *tx)
                                    .await?;
                                    owner.is_none().then(|| mac.to_string())
                                }
                                None => None,
                            };
                            let query = sqlx::query(
                                r"UPDATE device_interfaces
                                      SET name = COALESCE($2, name),
                                          if_index = $3,
                                          if_name = $4,
                                          if_alias = $5,
                                          if_type = $6,
                                          interface_role = CASE
                                              WHEN interface_role IN ('business', '') THEN 'management'
                                              ELSE interface_role
                                          END,
                                          mac_address = COALESCE(mac_address, $7),
                                          physical_type = CASE WHEN $8 THEN 'virtual' ELSE physical_type END,
                                          updated_at = $9
                                    WHERE id = $1",
                            )
                            .bind(manual_id)
                            .bind(new_name.as_deref())
                            .bind(if_index)
                            .bind(row.if_name.as_deref())
                            .bind(row.if_alias.as_deref())
                            .bind(row.if_type)
                            .bind(mac.as_deref())
                            .bind(virtual_port)
                            .bind(now);
                            // 管理口 if_index/MAC 冲突仅跳过本行，不回滚整次同步
                            match super::sync::execute_row_isolated(&mut tx, query).await? {
                                Ok(_) => {
                                    // 名字实际变化才算纠正改名（重名跳过/原名相同不算）
                                    if new_name.as_deref().is_some_and(|n| n != old_name) {
                                        outcome.mgmt_renamed = true;
                                    }
                                    mgmt_interface_id = Some(manual_id);
                                }
                                Err(error) => {
                                    foims_common::log_warn!(
                                        "log.device.snmp.mgmt_port_save_failed",
                                        device_id = device_id,
                                        name = old_name,
                                        error = error.to_string()
                                    );
                                }
                            }
                        }
                        None => outcome.mgmt_ip_not_found = true,
                    }
                } else {
                    outcome.mgmt_ip_not_found = true;
                }
            }
            None => outcome.mgmt_ip_not_found = true,
        }

        // 逐端口 upsert：优先 if_index，首轮兜底 name；逐行 savepoint 隔离
        for row in &rows {
            let existing_id = if let Some(if_index) = row.if_index {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM device_interfaces WHERE device_id = $1 AND if_index = $2",
                )
                .bind(device_id)
                .bind(if_index)
                .fetch_optional(&mut *tx)
                .await?
            } else {
                None
            };
            let existing_id = match existing_id {
                Some(id) => Some(id),
                None => {
                    sqlx::query_scalar::<_, Uuid>(
                        "SELECT id FROM device_interfaces WHERE device_id = $1 AND name = $2",
                    )
                    .bind(device_id)
                    .bind(&row.name)
                    .fetch_optional(&mut *tx)
                    .await?
                }
            };

            // 全局 MAC 唯一：已被其他接口占用则本轮不写 MAC（不抢占）
            let mac = match row.mac.as_deref() {
                Some(mac) => {
                    let owner: Option<Uuid> = sqlx::query_scalar(
                        r"SELECT id FROM device_interfaces
                           WHERE translate(upper(mac_address), ':-. ', '') = $1
                             AND ($2::uuid IS NULL OR id <> $2)
                           LIMIT 1",
                    )
                    .bind(foims_common::net::normalize_mac(mac))
                    .bind(existing_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    owner.is_none().then(|| mac.to_string())
                }
                None => None,
            };
            let vlan_id = row.vlan_id.filter(|v| (1..=4094).contains(v));

            let query = if let Some(id) = existing_id {
                // physical_type 仅在「本轮 ifType 判虚拟」或「历史值为
                // other（未映射过）」时覆盖，人工设置的 rj45/sfp 等不被抢占；
                // last_change_at 缺测保留原值
                sqlx::query(
                    r"UPDATE device_interfaces
                          SET if_index = COALESCE($2, if_index),
                              if_name = COALESCE($3, if_name),
                              if_alias = COALESCE($4, if_alias),
                              if_type = COALESCE($5, if_type),
                              port_type = COALESCE($6, port_type),
                              status = COALESCE($7, status),
                              speed = COALESCE($8, speed),
                              vlan_id = COALESCE($9, vlan_id),
                              mac_address = COALESCE(mac_address, $10),
                              last_change_at = COALESCE($11, last_change_at),
                              physical_type = CASE WHEN $13 THEN 'virtual'
                                                   WHEN physical_type = 'other' THEN $12
                                                   ELSE physical_type END,
                              updated_at = $14
                        WHERE id = $1",
                )
                .bind(id)
                .bind(row.if_index)
                .bind(row.if_name.as_deref())
                .bind(row.if_alias.as_deref())
                .bind(row.if_type)
                .bind(row.port_type.as_deref())
                .bind(row.status.as_deref())
                .bind(row.speed.as_deref())
                .bind(vlan_id)
                .bind(mac.as_deref())
                .bind(row.last_change_at)
                .bind(map_physical_type(row.if_type, &row.name))
                .bind(matches!(row.if_type, Some(24 | 53 | 131 | 136)))
                .bind(now)
            } else {
                let nic_id =
                    get_or_create_auto_nic(&mut tx, device_id, port_group_prefix(&row.name))
                        .await?;
                let physical_type = map_physical_type(row.if_type, &row.name);
                sqlx::query(
                    r"INSERT INTO device_interfaces
                          (id, device_id, nic_id, name, if_index, if_name, if_alias, if_type,
                           physical_type, interface_role, mac_address, vlan_id, description,
                           port_type, status, speed, last_change_at, device_managed, sort_order,
                           created_at, updated_at)
                       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'business', $10, $11, $12,
                               $13, $14, $15, $16, false, 0, $17, $17)",
                )
                .bind(Uuid::new_v4())
                .bind(device_id)
                .bind(nic_id)
                .bind(&row.name)
                .bind(row.if_index)
                .bind(row.if_name.as_deref())
                .bind(row.if_alias.as_deref())
                .bind(row.if_type)
                .bind(physical_type)
                .bind(mac.as_deref())
                .bind(vlan_id)
                .bind(row.description.as_deref())
                .bind(row.port_type.as_deref().unwrap_or("access"))
                .bind(row.status.as_deref().unwrap_or("up"))
                .bind(row.speed.as_deref())
                .bind(row.last_change_at)
                .bind(now)
            };

            match super::sync::execute_row_isolated(&mut tx, query).await? {
                Ok(affected) if affected > 0 => {
                    if existing_id.is_some() {
                        outcome.updated += 1;
                    } else {
                        outcome.saved += 1;
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    outcome.port_failures += 1;
                    foims_common::log_warn!(
                        "log.device.snmp.port_save_failed",
                        device_id = device_id,
                        name = row.name,
                        error = error.to_string()
                    );
                }
            }
        }

        // 自身接口 IP：按 if_index 关联端口，source='snmp' 入库。
        // 观测到的可用地址全部进入保护集合（无论能否落库），只有 walk
        // 成功地址族的完整快照才执行清理
        let if_map: HashMap<i32, Uuid> = sqlx::query_as::<_, (i32, Uuid)>(
            "SELECT if_index, id FROM device_interfaces WHERE device_id = $1 AND if_index IS NOT NULL",
        )
        .bind(device_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let mut observed_v4: Vec<String> = Vec::new();
        let mut observed_v6: Vec<String> = Vec::new();
        for entry in &self_ips.entries {
            let Some((ip, version)) = usable_self_ip(&entry.ip_address) else {
                continue;
            };
            if version == 4 {
                observed_v4.push(ip.clone());
            } else {
                observed_v6.push(ip.clone());
            }
            let Some(interface_id) = if_map.get(&entry.if_index).copied() else {
                continue;
            };
            let Some(subnet_id) = resolve_interface_subnet(&mut tx, device_id, &ip).await? else {
                outcome.ips_skipped_no_subnet += 1;
                continue;
            };
            let query = sqlx::query(
                r"INSERT INTO interface_ips
                      (id, device_interface_id, subnet_id, ip_address, ip_version, status,
                       source, last_seen, created_at, updated_at)
                   VALUES ($1, $2, $3, CAST($4 AS INET), $5, 'active', 'snmp', $6, $6, $6)
                   ON CONFLICT (ip_address) DO UPDATE
                      SET device_interface_id = EXCLUDED.device_interface_id,
                          subnet_id = EXCLUDED.subnet_id,
                          ip_version = EXCLUDED.ip_version,
                          last_seen = EXCLUDED.last_seen,
                          status = 'active',
                          updated_at = EXCLUDED.updated_at
                    WHERE interface_ips.device_interface_id = EXCLUDED.device_interface_id
                       OR (interface_ips.source = 'snmp'
                           AND EXISTS (
                                 SELECT 1
                                   FROM device_interfaces old_di
                                   JOIN device_interfaces new_di
                                     ON new_di.id = EXCLUDED.device_interface_id
                                  WHERE old_di.id = interface_ips.device_interface_id
                                    AND old_di.device_id = new_di.device_id
                           ))",
            )
            .bind(Uuid::new_v4())
            .bind(interface_id)
            .bind(subnet_id)
            .bind(&ip)
            .bind(version)
            .bind(now);
            match super::sync::execute_row_isolated(&mut tx, query).await? {
                Ok(affected) if affected > 0 => {
                    outcome.ips_saved += 1;
                }
                Ok(_) => outcome.ips_conflict += 1,
                Err(error) => {
                    foims_common::log_warn!(
                        "log.device.snmp.ip_save_failed",
                        device_id = device_id,
                        ip = ip,
                        error = error.to_string()
                    );
                }
            }
        }
        // 清理仅对本轮 walk 成功的地址族执行（空快照同样视为可信结果）；
        // 单族失败时保留该族存量地址，避免不完整快照误删
        for (collected, ip_version, observed) in [
            (self_ips.v4_collected, 4i16, &observed_v4),
            (self_ips.v6_collected, 6i16, &observed_v6),
        ] {
            if !collected {
                continue;
            }
            sqlx::query(
                r"DELETE FROM interface_ips i
                   USING device_interfaces di
                   WHERE i.device_interface_id = di.id
                     AND di.device_id = $1
                     AND i.source = 'snmp'
                     AND i.ip_version = $2
                     AND NOT (host(i.ip_address) = ANY($3::text[]))",
            )
            .bind(device_id)
            .bind(ip_version)
            .bind(observed)
            .execute(&mut *tx)
            .await?;
        }

        // 陈旧端口清理：仅删除 SNMP 创建、无连线、无 IP、非实时监控、
        // 本轮未再出现的端口（有 IP 的行由本轮 IP 快照决定去留，
        // 不经端口 DELETE 级联丢失人工地址）
        let observed_if_indexes: Vec<i32> = rows.iter().filter_map(|row| row.if_index).collect();
        if !observed_if_indexes.is_empty() {
            outcome.removed = sqlx::query(
                r"DELETE FROM device_interfaces d
                   WHERE d.device_id = $1
                     AND d.device_managed = false
                     AND d.monitored = false
                     AND d.if_index IS NOT NULL
                     AND NOT (d.if_index = ANY($2))
                     AND ($3::uuid IS NULL OR d.id <> $3)
                     AND NOT EXISTS (
                           SELECT 1 FROM cable_links c
                            WHERE (c.a_endpoint_type = 'device_interface' AND c.a_endpoint_id = d.id)
                               OR (c.b_endpoint_type = 'device_interface' AND c.b_endpoint_id = d.id)
                     )
                     AND NOT EXISTS (
                           SELECT 1 FROM interface_ips i
                            WHERE i.device_interface_id = d.id
                     )",
            )
            .bind(device_id)
            .bind(&observed_if_indexes)
            .bind(mgmt_interface_id)
            .execute(&mut *tx)
            .await?
            .rows_affected() as usize;
        }

        // 管理 IP 可能因本轮锚定而迁移：提交前刷新 SNMP 来源主机行 ip
        super::host_monitor::sync_snmp_host_ip(&mut tx, device_id).await?;

        tx.commit().await?;
        super::sync::mark_sync_applied(device_id, super::sync::INTERFACE_SYNC_KIND, generation);
        drop(sync_guard);
    }

    Ok(outcome)
}

/// POST /api/resources/devices/{id}/interfaces/sync-snmp：从 SNMP 同步设备端口。
/// 复用 [`sync_ports_from_snmp_inner`] 完成采集与落库，此处仅组装响应：
/// 回读接口清单并按计数生成结果消息。
pub async fn sync_ports_from_snmp<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let outcome = sync_ports_from_snmp_inner(&state.pool()?.get_conn(), device_id).await?;

    let interfaces = sqlx::query_as::<_, DeviceInterface>(
        "SELECT * FROM device_interfaces WHERE device_id = $1 ORDER BY name",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if outcome.ports_collected == 0 {
        msg("server.device.interface.snmp_no_ports")
    } else if outcome.port_failures > 0 {
        msg("server.device.interface.sync_partial")
            .with("saved", outcome.saved)
            .with("updated", outcome.updated)
            .with("failed", outcome.port_failures)
    } else {
        msg("server.device.interface.sync_saved")
            .with("saved", outcome.saved)
            .with("updated", outcome.updated)
    };

    let result = PortSyncResult {
        interfaces,
        saved: outcome.saved,
        updated: outcome.updated,
        removed: outcome.removed,
        ips_saved: outcome.ips_saved,
        ips_conflict: outcome.ips_conflict,
        ips_skipped_no_subnet: outcome.ips_skipped_no_subnet,
        mgmt_renamed: outcome.mgmt_renamed,
        mgmt_rename_skipped: outcome.mgmt_rename_skipped,
        mgmt_ip_not_found: outcome.mgmt_ip_not_found,
    };
    Ok(foims_common::ok_json(result, message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(
        name: &str,
        if_index: i32,
        if_name: Option<&str>,
        if_type: i32,
        mac: Option<&str>,
    ) -> SnmpPort {
        SnmpPort {
            name: name.to_string(),
            if_index: Some(if_index),
            if_name: if_name.map(str::to_string),
            if_alias: None,
            if_type: Some(if_type),
            if_phys_address: mac.map(str::to_string),
            port_type: None,
            vlan_id: None,
            status: Some("up".to_string()),
            speed: None,
            description: Some(name.to_string()),
            last_change_at: None,
        }
    }

    #[test]
    fn map_physical_type_按iftype与描述词映射() {
        // 以太网类默认铜口 rj45；光口关键词命中 → sfp
        assert_eq!(map_physical_type(Some(6), "GigabitEthernet0/0/1"), "rj45");
        assert_eq!(
            map_physical_type(Some(117), "TenGigabitEthernet1/0/1"),
            "rj45"
        );
        assert_eq!(
            map_physical_type(Some(6), "XGigabitEthernet0/0/1 (SFP+)"),
            "sfp"
        );
        assert_eq!(map_physical_type(Some(62), "GE1/0/2 光口"), "sfp");
        assert_eq!(map_physical_type(Some(6), "Ethernet0 Fiber"), "sfp");
        // 无线与虚拟类 ifType
        assert_eq!(map_physical_type(Some(71), "Dot11Radio0"), "wifi");
        assert_eq!(map_physical_type(Some(24), "lo"), "virtual");
        assert_eq!(map_physical_type(Some(53), "Vlanif10"), "virtual");
        assert_eq!(map_physical_type(Some(136), "Vlan20"), "virtual");
        // 未知 ifType / 缺失 → other
        assert_eq!(map_physical_type(Some(1), "unknown0"), "other");
        assert_eq!(map_physical_type(None, "eth0"), "other");
    }

    #[test]
    fn canonical_name_prefers_if_name_then_descr() {
        let with_if_name = port("eth0", 1, Some("GE0/1"), 6, None);
        assert_eq!(
            canonical_management_name(&with_if_name).as_deref(),
            Some("GE0/1")
        );

        let without_if_name = port("eth0", 1, None, 6, None);
        assert_eq!(
            canonical_management_name(&without_if_name).as_deref(),
            Some("eth0")
        );
    }

    #[test]
    fn management_port_prefers_physical_and_lowest_index() {
        let ports = vec![
            port("Vlanif10", 20, Some("Vlanif10"), 53, None),
            port("GE0/2", 9, Some("GE0/2"), 6, None),
            port("GE0/1", 8, Some("GE0/1"), 6, None),
        ];
        let ips = vec![
            SnmpIpEntry {
                if_index: 20,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
            SnmpIpEntry {
                if_index: 9,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
            SnmpIpEntry {
                if_index: 8,
                ip_address: "10.0.0.1".to_string(),
                ip_version: 4,
            },
        ];
        let selected = select_management_port(&ports, &ips, "10.0.0.1");
        assert_eq!(selected, Some(2));
    }

    #[test]
    fn batch_mac_dedupe_keeps_physical_lowest_port() {
        let mut rows = vec![
            build_sync_port(&port("GE0/2", 9, None, 6, Some("AA:BB:CC:DD:EE:FF"))),
            build_sync_port(&port("Vlanif10", 20, None, 53, Some("AA:BB:CC:DD:EE:FF"))),
            build_sync_port(&port("GE0/1", 8, None, 6, Some("AA:BB:CC:DD:EE:FF"))),
        ];
        dedupe_batch_macs(&mut rows);
        assert_eq!(rows[2].mac.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
        assert!(rows[0].mac.is_none());
        assert!(rows[1].mac.is_none());
    }

    #[test]
    fn self_ip_filter_rejects_special_addresses() {
        assert!(usable_self_ip("127.0.0.1").is_none());
        assert!(usable_self_ip("fe80::1").is_none());
        assert!(usable_self_ip("224.0.0.1").is_none());
        assert_eq!(
            usable_self_ip("10.0.0.1"),
            Some(("10.0.0.1".to_string(), 4))
        );
    }

    #[test]
    fn clean_field_trims_and_rejects_empty() {
        assert_eq!(
            clean_snmp_field(Some("  eth0  "), 50).as_deref(),
            Some("eth0")
        );
        assert!(clean_snmp_field(Some("   "), 50).is_none());
        assert!(clean_snmp_field(None, 50).is_none());
    }
}
