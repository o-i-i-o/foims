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

mod convert;
mod sync;

pub use sync::{sync_ports_from_snmp, sync_ports_from_snmp_inner};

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
use foims_snmp::core::{INTERFACE_NAME_MAX_CHARS, truncate_to_column_width};

/// 接口联表查询列（含所属设备名），列表与单条查询共用。
const INTERFACE_WITH_DEVICE_COLUMNS: &str = "di.id, di.device_id, d.name as device_name,
                di.nic_id, di.name, di.if_index, di.if_name, di.if_alias, di.if_type,
                di.physical_type, di.interface_role, di.mac_address, di.vlan_id,
                di.description, di.sort_order, di.port_type, di.status, di.speed, di.native_vlan_id,
                di.device_managed, di.last_change_at, di.created_at, di.updated_at";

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
