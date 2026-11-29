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

use crate::helpers::{validate_ip_in_subnet, validate_network_in_room};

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

    // 批量预取网段与区域名称，保证返回的每条 IP 都带所属网段/区域
    /// 网段摘要：(网段名, 区域名, 区域ID)
    type NetworkSummary = (Option<String>, Option<String>, Option<Uuid>);
    let subnet_ids: Vec<Uuid> = valid_requests
        .iter()
        .filter_map(|(_, ip_req, _, _)| ip_req.subnet_id)
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let mut network_names: std::collections::HashMap<Uuid, NetworkSummary> =
        std::collections::HashMap::new();
    for nid in subnet_ids {
        if let Some((name, region, region_id)) =
            crate::helpers::fetch_network_summary(tx.as_mut(), nid).await?
        {
            network_names.insert(nid, (Some(name), Some(region), Some(region_id)));
        }
    }

    let mut created_ips = Vec::new();
    let mut duplicate_errors: Vec<AppMessage> = Vec::new();
    // 写入成功的设备集合：新地址可能成为其管理地址，提交前统一刷新主机监控行
    let mut touched_devices: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    for (index, ip_req, id, ip_version_num) in &valid_requests {
        let existing: Option<Uuid> = match sqlx::query_scalar(
            "SELECT id FROM interface_ips WHERE ip_address = CAST($1 AS INET)",
        )
        .bind(&ip_req.ip_address)
        .fetch_optional(tx.as_mut())
        .await
        {
            Ok(opt) => opt,
            Err(err) => {
                log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                duplicate_errors
                    .push(msg("server.ip.batch_record_query_failed").with("index", index + 1));
                continue;
            }
        };

        if existing.is_some() {
            duplicate_errors.push(
                msg("server.ip.batch_record_ip_exists")
                    .with("index", index + 1)
                    .with("ip", &ip_req.ip_address),
            );
            continue;
        }

        let device_id = match ip_req.device_id {
            Some(d) => d,
            None => {
                duplicate_errors.push(
                    msg("server.ip.batch_record_device_id_required").with("index", index + 1),
                );
                continue;
            }
        };

        // 网段归属校验：IP 必须归属子网（interface_ips.subnet_id NOT NULL），
        // 未显式指定的记录直接报错；显式指定时与单条路径（create_device_ip）
        // 保持一致：校验子网属于设备所在房间，防止跨房间挂载
        let subnet_id = match ip_req.subnet_id {
            Some(nid) => {
                let room_id: Option<Uuid> =
                    match sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
                        .bind(device_id)
                        .fetch_optional(tx.as_mut())
                        .await
                    {
                        Ok(room_id) => room_id,
                        Err(err) => {
                            log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                            duplicate_errors.push(
                                msg("server.ip.batch_record_query_failed").with("index", index + 1),
                            );
                            continue;
                        }
                    };
                let network_check = match room_id {
                    Some(rid) => validate_network_in_room(tx.as_mut(), rid, Some(nid)).await,
                    // 设备不存在时无所属房间，网段归属校验必然不通过
                    None => Err(AppError::Validation(msg("server.network.not_in_room"))),
                };
                if let Err(err) = network_check {
                    log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                    duplicate_errors
                        .push(msg("server.network.not_in_room").with("index", index + 1));
                    continue;
                }
                // 子网在房间内还须包含该 IP（与单条路径 validate_ip_in_subnet 对齐）
                if let Err(err) = validate_ip_in_subnet(tx.as_mut(), nid, &ip_req.ip_address).await
                {
                    log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                    duplicate_errors.push(msg("server.ip.not_in_subnet").with("index", index + 1));
                    continue;
                }
                nid
            }
            None => {
                duplicate_errors.push(
                    msg("server.ip.network_required")
                        .with("index", index + 1)
                        .with("ip", &ip_req.ip_address),
                );
                continue;
            }
        };

        let interface_id = match ip_req.device_interface_id {
            Some(iid) => {
                match sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM device_interfaces WHERE id = $1 AND device_id = $2",
                )
                .bind(iid)
                .bind(device_id)
                .fetch_optional(tx.as_mut())
                .await
                {
                    Ok(Some(found)) => found,
                    Ok(None) => {
                        duplicate_errors.push(
                            msg("server.ip.batch_record_interface_invalid")
                                .with("index", index + 1),
                        );
                        continue;
                    }
                    Err(err) => {
                        log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                        duplicate_errors.push(
                            msg("server.ip.batch_record_query_failed").with("index", index + 1),
                        );
                        continue;
                    }
                }
            }
            None => {
                match sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM device_interfaces WHERE device_id = $1 AND physical_type <> 'virtual' ORDER BY created_at LIMIT 1",
                )
                .bind(device_id)
                .fetch_optional(tx.as_mut())
                .await
                {
                    Ok(Some(iid)) => iid,
                    Ok(None) => {
                        duplicate_errors.push(
                            msg("server.ip.batch_record_no_physical_interface")
                                .with("index", index + 1),
                        );
                        continue;
                    }
                    Err(err) => {
                        log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
                        duplicate_errors.push(
                            msg("server.ip.batch_record_query_failed").with("index", index + 1),
                        );
                        continue;
                    }
                }
            }
        };

        if let Err(err) = sqlx::query(
            "INSERT INTO interface_ips (id, device_interface_id, subnet_id, ip_address, ip_version, status, last_seen, created_at, updated_at)
             VALUES ($1, $2, $3, CAST($4 AS INET), $5, $6, $7, $8, $9)",
        )
        .bind(*id)
        .bind(interface_id)
        .bind(subnet_id)
        .bind(&ip_req.ip_address)
        .bind(*ip_version_num)
        .bind("active")
        .bind(now)
        .bind(now)
        .bind(now)
        .execute(tx.as_mut())
        .await
        {
            log_warn!("log.ip.batch_record_failed", index = index + 1, error = err);
            duplicate_errors.push(
                msg("server.ip.batch_record_insert_failed").with("index", index + 1),
            );
            continue;
        }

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
        crate::device::host_monitor::sync_snmp_host_ip(tx.as_mut(), device_id).await?;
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
