//! 批量新增 IP 明细。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;

use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::net::detect_ip_version;
use foims_common::{AppError, AppJson, AppMessage, DbProvider, log_warn, msg};
use foims_models::{IpDetail, IpDetailCreate};
use uuid::Uuid;
use validator::Validate;

use crate::helpers::{
    choose_device_interface, insert_active_ip, load_device_interfaces, load_device_rooms,
    load_network_summaries, load_room_subnet_ids, load_subnet_ip_ranges,
};

/// 批量创建单条记录的条数上限，防止一次请求写入过量数据
const BATCH_IP_CREATE_LIMIT: usize = 500;

/// POST /api/resources/ip/batch：批量新增 IP 明细（逐条校验设备/网段归属与网卡
/// 后在同一事务写入；单条失败不中断、错误按条目序号回传；无有效条目或地址
/// 越出设备所在房间 400）。
pub async fn batch_create_ip_details<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<Vec<IpDetailCreate>>,
) -> Result<Response, AppError> {
    // 条数上限：超出直接拒绝整个批次（400），不做部分写入
    if req.len() > BATCH_IP_CREATE_LIMIT {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "items"),
        ));
    }

    let now = Utc::now();
    let mut valid_requests: Vec<(usize, &IpDetailCreate, Uuid, i16)> = Vec::new();
    // 逐条错误以「key + 参数」记录，随响应返回由前端翻译
    let mut errors: Vec<AppMessage> = Vec::new();

    for (index, ip_req) in req.iter().enumerate() {
        if let Err(e) = ip_req.validate() {
            log_warn!("log.ip.batch_record_failed", index = index + 1, error = e);
            errors.push(msg("server.ip.batch_record_validation_failed").with("index", index + 1));
            continue;
        }

        if ip_req.device_id.is_none() {
            errors.push(msg("server.ip.batch_record_device_id_required").with("index", index + 1));
            continue;
        }

        let id = Uuid::new_v4();
        let ip_version_num = match detect_ip_version(&ip_req.ip_address) {
            Ok(v) => v,
            Err(e) => {
                log_warn!("log.ip.batch_record_failed", index = index + 1, error = e);
                errors.push(msg("server.ip.batch_record_invalid_ip").with("index", index + 1));
                continue;
            }
        };
        valid_requests.push((index, ip_req, id, ip_version_num));
    }

    if valid_requests.is_empty() {
        return Err(AppError::Validation(msg(
            "server.ip.batch_no_valid_records",
        )));
    }

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 批量预取设备、房间绑定、网卡与网段：整个批次固定次数的基础查询，
    // 不再为每条记录重复查询设备房间和网段摘要。
    let device_ids: Vec<Uuid> = valid_requests
        .iter()
        .filter_map(|(_, ip_req, _, _)| ip_req.device_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let subnet_ids: Vec<Uuid> = valid_requests
        .iter()
        .filter_map(|(_, ip_req, _, _)| ip_req.subnet_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let requested_interface_ids: Vec<Uuid> = valid_requests
        .iter()
        .filter_map(|(_, ip_req, _, _)| ip_req.device_interface_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();

    let device_rooms = load_device_rooms(&mut tx, &device_ids).await?;
    let expected_rooms: Vec<(Uuid, Uuid)> = device_rooms
        .iter()
        .filter_map(|(device_id, room_id)| room_id.map(|room_id| (*device_id, room_id)))
        .collect();
    crate::helpers::lock_device_rooms_for_ip_write(&mut tx, &expected_rooms).await?;
    let room_ids: Vec<Uuid> = device_rooms
        .values()
        .filter_map(|room_id| *room_id)
        .collect();
    let room_subnets = load_room_subnet_ids(&mut tx, &room_ids).await?;
    let subnet_ranges = load_subnet_ip_ranges(&mut tx, &subnet_ids).await?;
    let network_names = load_network_summaries(&mut tx, &subnet_ids).await?;
    let (requested_interfaces, default_interfaces) =
        load_device_interfaces(&mut tx, &device_ids, &requested_interface_ids).await?;
    let candidate_ips: Vec<String> = valid_requests
        .iter()
        .map(|(_, ip_req, _, _)| ip_req.ip_address.clone())
        .collect();
    let mut existing_ips: std::collections::HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT host(ip_address) FROM interface_ips WHERE ip_address = ANY(CAST($1 AS INET[]))",
    )
    .bind(&candidate_ips)
    .fetch_all(tx.as_mut())
    .await?
    .into_iter()
    .collect();

    let mut created_ips = Vec::new();
    let mut duplicate_errors: Vec<AppMessage> = Vec::new();
    // 写入成功的设备集合：新地址可能成为其管理地址，提交前统一刷新主机监控行
    let mut touched_devices: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    for (index, ip_req, id, ip_version_num) in &valid_requests {
        let ip_key = foims_common::net::parse_inet(&ip_req.ip_address)
            .map(|addr| addr.to_string())
            .unwrap_or_else(|| ip_req.ip_address.clone());
        if existing_ips.contains(&ip_key) {
            duplicate_errors.push(
                msg("server.ip.batch_record_ip_exists")
                    .with("index", index + 1)
                    .with("ip", &ip_req.ip_address),
            );
            continue;
        }

        let Some(device_id) = ip_req.device_id else {
            duplicate_errors
                .push(msg("server.ip.batch_record_device_id_required").with("index", index + 1));
            continue;
        };

        // 设备存在且必须已有房间；显式子网必须属于该房间并包含此 IP。
        let Some(room_id) = device_rooms.get(&device_id).and_then(|room_id| *room_id) else {
            duplicate_errors.push(msg("server.network.not_in_room").with("index", index + 1));
            continue;
        };
        let Some(subnet_id) = ip_req.subnet_id else {
            duplicate_errors.push(
                msg("server.ip.network_required")
                    .with("index", index + 1)
                    .with("ip", &ip_req.ip_address),
            );
            continue;
        };
        if !room_subnets.contains(&(room_id, subnet_id)) {
            duplicate_errors.push(msg("server.network.not_in_room").with("index", index + 1));
            continue;
        }
        let Some(subnet_range) = subnet_ranges.get(&subnet_id) else {
            duplicate_errors.push(msg("server.network.not_in_room").with("index", index + 1));
            continue;
        };
        if !subnet_range.contains(&ip_req.ip_address) {
            duplicate_errors.push(msg("server.ip.not_in_subnet").with("index", index + 1));
            continue;
        }

        let requested = ip_req.device_interface_id;
        let requested_match =
            if requested.is_some_and(|iid| requested_interfaces.get(&iid) == Some(&device_id)) {
                crate::helpers::RequestedInterfaceMatch::Matched
            } else {
                crate::helpers::RequestedInterfaceMatch::MissingOrForeign
            };
        let Some(interface_id) = choose_device_interface(
            requested,
            requested_match,
            default_interfaces.get(&device_id).copied(),
        ) else {
            let error_key = if requested.is_some() {
                "server.ip.batch_record_interface_invalid"
            } else {
                "server.ip.batch_record_no_physical_interface"
            };
            duplicate_errors.push(msg(error_key).with("index", index + 1));
            continue;
        };

        // 每条写入独立 SAVEPOINT：唯一冲突/触发器错误只回滚当前记录，
        // ROLLBACK TO 后外层事务仍可继续，最终统一 commit 成功记录。
        let mut savepoint = sqlx::Acquire::begin(tx.as_mut()).await?;
        let insert_result = insert_active_ip(
            &mut savepoint,
            *id,
            interface_id,
            subnet_id,
            &ip_req.ip_address,
            *ip_version_num,
            now,
        )
        .await;
        if let Err(err) = insert_result {
            savepoint.rollback().await?;
            log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
            duplicate_errors
                .push(msg("server.ip.batch_record_insert_failed").with("index", index + 1));
            continue;
        }
        savepoint.commit().await?;
        existing_ips.insert(ip_key);

        touched_devices.insert(device_id);
        created_ips.push(IpDetail {
            id: *id,
            device_interface_id: interface_id,
            device_id,
            subnet_id,
            network_region_id: ip_req
                .subnet_id
                .and_then(|nid| network_names.get(&nid))
                .and_then(|(_, _, region_id)| *region_id),
            network_name: ip_req
                .subnet_id
                .and_then(|nid| network_names.get(&nid))
                .and_then(|(name, _, _)| name.clone()),
            network_region: ip_req
                .subnet_id
                .and_then(|nid| network_names.get(&nid))
                .and_then(|(_, region, _)| region.clone()),
            ip_address: ip_req.ip_address.clone(),
            ip_version: *ip_version_num,
            mac_address: None,
            status: "active".to_string(),
            last_seen: now,
            created_at: now,
            updated_at: now,
        });
    }

    // 新地址可能是设备的管理地址（此前无 IP 的设备）：逐个刷新主机监控
    // （SNMP 来源）行的 ip
    for device_id in touched_devices {
        crate::device::sync_snmp_host_ip(tx.as_mut(), device_id).await?;
    }

    tx.commit().await?;

    errors.extend(duplicate_errors);

    // 操作日志中的错误明细以 key(k=v) 诊断串形式记录，便于排查
    let details = serde_json::json!({
        "created_count": created_ips.len(),
        "error_count": errors.len(),
        "errors": errors.iter().map(AppMessage::log_string).collect::<Vec<_>>()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "batch_create",
        "ip_detail",
        None,
        &details,
    )
    .await;

    let error_items: Vec<serde_json::Value> = errors
        .iter()
        .map(|e| serde_json::json!({ "key": e.key(), "params": e.params_map() }))
        .collect();

    Ok(foims_common::ok_json(
        serde_json::json!({
            "created": created_ips,
            "created_count": created_ips.len(),
            "errors": error_items,
            "error_count": errors.len()
        }),
        msg("server.ip.batch_created")
            .with("created", created_ips.len())
            .with("failed", errors.len()),
    ))
}
