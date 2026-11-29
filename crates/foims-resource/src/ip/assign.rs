//! IP 单条新增与自动分配。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;

use crate::helpers::{validate_ip_in_subnet, validate_network_in_room};
use chrono::{DateTime, Utc};
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::net::detect_ip_version;
use foims_common::{AppError, AppJson, AppMessage, DbProvider, msg};
use foims_models::{AutoAssignIpRequest, IpDetail, IpDetailCreate};
use uuid::Uuid;
use validator::Validate;

use super::available::find_available_ips_in_cidr;

/// 解析设备网卡：优先使用请求指定的（须属于该设备），否则回落到设备首个物理网卡。
async fn resolve_device_interface(
    conn: &mut sqlx::PgConnection,
    device_id: Uuid,
    requested: Option<Uuid>,
) -> Result<Uuid, AppError> {
    match requested {
        Some(iid) => sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM device_interfaces WHERE id = $1 AND device_id = $2",
        )
        .bind(iid)
        .bind(device_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.ip.interface_invalid"))),
        None => sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM device_interfaces WHERE device_id = $1 AND physical_type <> 'virtual' ORDER BY created_at LIMIT 1",
        )
        .bind(device_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.ip.no_physical_interface"))),
    }
}

/// 写入一条 active IP 明细：唯一索引冲突由调用方按各自文案映射为 409。
async fn insert_active_ip(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    interface_id: Uuid,
    subnet_id: Uuid,
    ip_address: &str,
    ip_version: i16,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO interface_ips (id, device_interface_id, subnet_id, ip_address, ip_version, status, last_seen, created_at, updated_at)
         VALUES ($1, $2, $3, CAST($4 AS INET), $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(interface_id)
    .bind(subnet_id)
    .bind(ip_address)
    .bind(ip_version)
    .bind("active")
    .bind(now)
    .bind(now)
    .bind(now)
    .execute(conn)
    .await
    .map(|_| ())
}

/// 唯一冲突兜底映射为 409：预检与写入间存在并发窗口，
/// 23505（uq_interface_ips_ip_address）统一转冲突，文案由调用方指定。
fn map_ip_insert_error(error: sqlx::Error, conflict: AppMessage) -> AppError {
    if let sqlx::Error::Database(ref db_err) = error
        && db_err.is_unique_violation()
    {
        return AppError::Conflict(conflict);
    }
    AppError::from(error)
}

/// POST /api/resources/devices/{id}/ips：为设备网卡新增 IP 明细（事务内校验地址全局唯一与网段归属：
/// 已存在 409，网段探测不中或引用非法 400）。
pub async fn create_device_ip<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<IpDetailCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    let room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.not_found").with("id", id)))?;

    let existing_ip: Option<Uuid> = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM interface_ips WHERE ip_address = CAST($1 AS INET)",
    )
    .bind(&req.ip_address)
    .fetch_optional(&mut *tx)
    .await?;

    if existing_ip.is_some() {
        return Err(AppError::Conflict(
            msg("server.ip.already_exists").with("ip", &req.ip_address),
        ));
    }

    let subnet_id: Option<Uuid> = sqlx::query_scalar(
        r"SELECT nc.id
            FROM room_networks rn
            JOIN network_cidrs nc ON rn.subnet_id = nc.id
            WHERE rn.room_id = $1
            AND (
                (nc.ipv4_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv4_cidr::inet)
                OR (nc.ipv6_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv6_cidr::inet)
            )
            LIMIT 1",
    )
    .bind(room_id)
    .bind(&req.ip_address)
    .fetch_optional(&mut *tx)
    .await?;

    // 显式指定的 subnet_id 优先（经归属校验），不与自动检测结果
    // 一致时不再被静默覆盖——与批量创建路径的语义对齐
    let subnet_id = match req.subnet_id {
        Some(nid) => {
            validate_network_in_room(&mut *tx, room_id, Some(nid)).await?;
            // 显式指定子网时还须校验 IP 落在该子网 CIDR 内（自动探测
            // 路径按 <<= 匹配天然满足，显式路径可能挂错网段）
            validate_ip_in_subnet(&mut *tx, nid, &req.ip_address).await?;
            nid
        }
        None => match subnet_id {
            Some(nid) => nid,
            // 自动探测不中且请求未显式指定子网：IP 必须归属子网
            //（interface_ips.subnet_id NOT NULL），不再放行 NULL
            None => {
                return Err(AppError::Validation(
                    msg("server.ip.network_required").with("ip", &req.ip_address),
                ));
            }
        },
    };

    let ip_version = detect_ip_version(&req.ip_address)?;
    let now = Utc::now();
    let ip_id = Uuid::new_v4();

    let interface_id = resolve_device_interface(&mut tx, id, req.device_interface_id).await?;

    insert_active_ip(
        &mut tx,
        ip_id,
        interface_id,
        subnet_id,
        &req.ip_address,
        ip_version,
        now,
    )
    .await
    .map_err(|e| {
        map_ip_insert_error(
            e,
            msg("server.ip.already_exists").with("ip", &req.ip_address),
        )
    })?;

    // 新地址可能是设备的管理地址：同事务刷新主机监控（SNMP 来源）行的 ip
    crate::device::host_monitor::sync_snmp_host_ip(tx.as_mut(), id).await?;

    tx.commit().await?;

    let (network_name, network_region, network_region_id) =
        crate::helpers::fetch_network_summary(&state.pool()?.get_conn(), subnet_id)
            .await?
            .map_or((None, None, None), |(name, region, region_id)| {
                (Some(name), Some(region), Some(region_id))
            });

    let mapping = IpDetail {
        id: ip_id,
        device_interface_id: interface_id,
        device_id: id,
        subnet_id,
        network_region_id,
        network_name,
        network_region,
        ip_address: req.ip_address.clone(),
        ip_version,
        mac_address: None,
        status: "active".to_string(),
        last_seen: now,
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "device_id": id.to_string(),
        "ip_address": mapping.ip_address
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create_device_ip",
        "device",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(mapping, "server.ip.created"))
}

/// POST /api/resources/ip/auto-assign：在指定子网内为设备网卡分配一个可用 IP（IPv4 优先；
/// 设备或网段不存在 404，无可用地址 400、唯一冲突 409）。
pub async fn auto_assign_ip<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<AutoAssignIpRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    let req_subnet_id = req.subnet_id;
    let device_id = req.device_id;
    let device_interface_id = req.device_interface_id;

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 同子网自动分配串行化：READ COMMITTED 下两个并发请求会基于各自的
    // 快照计算出同一个「最小可用 IP」，后提交方撞唯一索引被误报为
    // 冲突（明明还有大量空闲地址）。咨询锁使「取占用集→计算→插入」
    // 整体与同子网的其他自动分配互斥
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 5417723))")
        .bind(req_subnet_id.to_string())
        .execute(&mut *tx)
        .await?;

    let room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
        .bind(device_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.not_found").with("id", device_id)))?;

    validate_network_in_room(&mut *tx, room_id, Some(req_subnet_id)).await?;

    let network = sqlx::query(crate::helpers::NETWORK_QUERY)
        .bind(req_subnet_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.network.not_found")))
        .and_then(|row| crate::helpers::parse_network_from_row(&row))?;

    let used_ips: Vec<String> =
        sqlx::query_scalar("SELECT host(ip_address) FROM interface_ips WHERE subnet_id = $1")
            .bind(req_subnet_id)
            .fetch_all(&mut *tx)
            .await?;

    let used_set: std::collections::HashSet<String> = used_ips.into_iter().collect();

    let assigned_ip = network
        .ipv4_cidr
        .as_ref()
        .and_then(|cidr| {
            find_available_ips_in_cidr(cidr, network.ipv4_gateway.as_ref(), &used_set, Some(1))
                .into_iter()
                .next()
        })
        .or_else(|| {
            network.ipv6_cidr.as_ref().and_then(|cidr| {
                find_available_ips_in_cidr(cidr, network.ipv6_gateway.as_ref(), &used_set, Some(1))
                    .into_iter()
                    .next()
            })
        })
        .ok_or_else(|| AppError::Validation(msg("server.ip.no_available_ips")))?;

    let id = Uuid::new_v4();
    let now = Utc::now();
    let ip_version_num = detect_ip_version(&assigned_ip)?;

    let interface_id = resolve_device_interface(&mut tx, device_id, device_interface_id).await?;

    insert_active_ip(
        &mut tx,
        id,
        interface_id,
        req_subnet_id,
        &assigned_ip,
        ip_version_num,
        now,
    )
    .await
    .map_err(|e| map_ip_insert_error(e, msg("server.ip.already_assigned")))?;

    // 新地址可能是设备的管理地址：同事务刷新主机监控（SNMP 来源）行的 ip
    crate::device::host_monitor::sync_snmp_host_ip(tx.as_mut(), device_id).await?;

    tx.commit().await?;

    let mapping = IpDetail {
        id,
        device_interface_id: interface_id,
        device_id,
        subnet_id: req_subnet_id,
        network_region_id: None,
        network_name: Some(network.name.clone()),
        network_region: Some(network.network_region.clone()),
        ip_address: assigned_ip.clone(),
        ip_version: ip_version_num,
        mac_address: None,
        status: "active".to_string(),
        last_seen: now,
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "device_id": device_id.to_string(),
        "ip_address": mapping.ip_address,
        "auto_assigned": true
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "auto_assign_ip",
        "ip_detail",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(mapping, "server.ip.auto_assigned"))
}

/// POST /api/resources/devices/{id}/auto-assign-ip：设备视角的自动分配，以路径
/// id 覆盖请求中的 device_id 后复用 [`auto_assign_ip`]（错误语义同该接口）。
pub async fn auto_assign_device_ip<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<AutoAssignIpRequest>,
) -> Result<Response, AppError> {
    let mut req = req;
    req.device_id = id;
    auto_assign_ip(State(state), meta, AppJson(req)).await
}
