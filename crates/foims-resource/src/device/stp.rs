//! 设备 STP 运行态入库与查询（SNMP 采集在 foims-snmp::collect::topology::stp，
//! 本模块保留校验、handler 与 device_stp_bridge/device_stp_ports 落库 SQL）。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::ConfigProvider;
use foims_common::DbProvider;
use foims_common::log_error;
use foims_common::{AppError, msg};
use foims_models::{DeviceStpBridge, DeviceStpPort, DeviceStpView, StpSnapshot};

use foims_snmp::collect::topology::stp::get_stp_snapshot_via_snmp;
use foims_snmp::core::DeviceForSnmp;

use super::sync::SyncCounts;

/// 采集设备 STP 快照（先校验设备/IP/SNMP 配置，再走 SNMP 采集）。
async fn collect_stp_snapshot(
    pool: &sqlx::PgPool,
    device_id: &Uuid,
) -> Result<StpSnapshot, AppError> {
    let switch = sqlx::query_as::<_, DeviceForSnmp>(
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

    let ip_address = foims_common::db::device_probe_ip(pool, device_id)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;

    if switch.snmp_community.is_none() && switch.snmp_username.is_none() {
        return Err(AppError::Validation(msg(
            "server.device.snmp.not_configured",
        )));
    }

    let params = switch.to_snmp_params_async(&ip_address).await?;
    get_stp_snapshot_via_snmp(&params).await.map_err(|e| {
        AppError::Snmp(
            msg("server.device.snmp.stp_fetch_failed").with("error", e.message().log_string()),
        )
    })
}

/// GET /api/resources/devices/{id}/stp：读库返回已落库的 STP 运行态
/// （桥标量 + 端口表；设备不存在 404）。
pub async fn get_device_stp<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(device_id)
        .fetch_one(&conn)
        .await?;

    if !exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let bridge: Option<DeviceStpBridge> = sqlx::query_as::<_, DeviceStpBridge>(
        "SELECT * FROM device_stp_bridge WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_optional(&conn)
    .await?;
    let ports: Vec<DeviceStpPort> = sqlx::query_as::<_, DeviceStpPort>(
        "SELECT p.*, di.name AS if_name
           FROM device_stp_ports p
           LEFT JOIN device_interfaces di
                  ON di.device_id = p.device_id AND di.if_index = p.if_index
          WHERE p.device_id = $1
          ORDER BY p.if_index",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    Ok(foims_common::ok_json(
        DeviceStpView { bridge, ports },
        "server.device.stp.fetched",
    ))
}

/// STP 台账同步服务函数（手动路由与系统任务 `snmp_inventory_sync` 共用）：
/// 经 SNMP 采集 STP 快照并在同一事务内覆盖式落库桥标量与端口表、清理
/// 消失端口行。非网桥设备（空快照）返回零计数且不清理存量、不记失败。
pub async fn sync_stp_from_snmp_inner(
    pool: &sqlx::PgPool,
    device_id: Uuid,
) -> Result<SyncCounts, AppError> {
    // 代次在首个数据库 await 前领取，SNMP await 不持锁；落库时拒绝更早批次
    let generation = super::sync::next_generation();

    let snapshot = collect_stp_snapshot(pool, &device_id).await?;

    // 非网桥设备：空快照 = 正常跳过（本轮不写库、不清理存量）
    if snapshot.bridge.is_none() && snapshot.ports.is_empty() {
        return Ok(SyncCounts::default());
    }

    let sync_guard = super::sync::lock_fresh_sync(device_id, "stp", generation).await?;
    let now = chrono::Utc::now();
    let mut counts = SyncCounts::default();

    let mut tx = pool.begin().await?;

    if let Some(bridge) = &snapshot.bridge {
        let query = sqlx::query(
            r"INSERT INTO device_stp_bridge (device_id, bridge_priority, designated_root,
                                            root_cost, root_port, top_changes,
                                            time_since_top_change_secs, collected_at, updated_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8)
               ON CONFLICT (device_id) DO UPDATE SET
                    bridge_priority = EXCLUDED.bridge_priority,
                    designated_root = EXCLUDED.designated_root,
                    root_cost = EXCLUDED.root_cost,
                    root_port = EXCLUDED.root_port,
                    top_changes = EXCLUDED.top_changes,
                    time_since_top_change_secs = EXCLUDED.time_since_top_change_secs,
                    collected_at = EXCLUDED.collected_at,
                    updated_at = EXCLUDED.updated_at",
        )
        .bind(device_id)
        .bind(i64::from(bridge.priority))
        .bind(&bridge.designated_root)
        .bind(i64::try_from(bridge.root_cost).unwrap_or(i64::MAX))
        .bind(i64::from(bridge.root_port))
        .bind(i64::try_from(bridge.top_changes).unwrap_or(i64::MAX))
        .bind(i64::try_from(bridge.time_since_top_change_secs).unwrap_or(i64::MAX))
        .bind(now);

        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => counts.synced += 1,
            Err(error) => {
                counts.failed += 1;
                log_error!("log.device.stp.bridge_write_failed", error = error);
            }
        }
    }

    // 端口行入库与消失清理共用 (if_index) 集合口径；同轮幂等
    let if_indexes: Vec<i32> = snapshot.ports.iter().map(|p| p.if_index).collect();

    for port in &snapshot.ports {
        let query = sqlx::query(
            r"INSERT INTO device_stp_ports (id, device_id, if_index, bridge_port, state, enable,
                                            path_cost, designated_root, designated_bridge,
                                            designated_port, forward_transitions,
                                            collected_at, updated_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)
               ON CONFLICT (device_id, if_index) DO UPDATE SET
                    bridge_port = EXCLUDED.bridge_port,
                    state = EXCLUDED.state,
                    enable = EXCLUDED.enable,
                    path_cost = EXCLUDED.path_cost,
                    designated_root = EXCLUDED.designated_root,
                    designated_bridge = EXCLUDED.designated_bridge,
                    designated_port = EXCLUDED.designated_port,
                    forward_transitions = EXCLUDED.forward_transitions,
                    collected_at = EXCLUDED.collected_at,
                    updated_at = EXCLUDED.updated_at",
        )
        .bind(Uuid::new_v4())
        .bind(device_id)
        .bind(port.if_index)
        .bind(i32::try_from(port.bridge_port).unwrap_or(i32::MAX))
        .bind(&port.state)
        .bind(&port.enable)
        .bind(i64::try_from(port.path_cost).unwrap_or(i64::MAX))
        .bind(&port.designated_root)
        .bind(&port.designated_bridge)
        .bind(&port.designated_port)
        .bind(i64::try_from(port.forward_transitions).unwrap_or(i64::MAX))
        .bind(now);

        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => counts.synced += 1,
            Err(error) => {
                counts.failed += 1;
                log_error!(
                    "log.device.stp.port_write_failed",
                    if_index = port.if_index,
                    error = error
                );
            }
        }
    }

    // 清理本轮未出现的旧端口行（防漂移）；端口表为空（仅桥标量）时跳过，
    // 避免把采集抖动误判为端口全部消失
    if !if_indexes.is_empty() {
        sqlx::query(
            "DELETE FROM device_stp_ports
              WHERE device_id = $1
                AND NOT EXISTS (
                    SELECT 1 FROM unnest($2::int[]) AS t(idx) WHERE idx = if_index
                )",
        )
        .bind(device_id)
        .bind(&if_indexes)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    super::sync::mark_sync_applied(device_id, "stp", generation);
    drop(sync_guard);

    Ok(counts)
}

/// POST /api/resources/devices/{id}/stp/sync：经 SNMP 采集 STP 快照并覆盖式
/// 落库；非网桥设备返回空快照（不算失败）。
pub async fn sync_device_stp<P: ConfigProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let counts = sync_stp_from_snmp_inner(&state.pool()?.get_conn(), device_id).await?;

    let bridge: Option<DeviceStpBridge> = sqlx::query_as::<_, DeviceStpBridge>(
        "SELECT * FROM device_stp_bridge WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?;
    let ports: Vec<DeviceStpPort> = sqlx::query_as::<_, DeviceStpPort>(
        "SELECT p.*, di.name AS if_name
           FROM device_stp_ports p
           LEFT JOIN device_interfaces di
                  ON di.device_id = p.device_id AND di.if_index = p.if_index
          WHERE p.device_id = $1
          ORDER BY p.if_index",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if counts.failed > 0 {
        msg("server.device.stp.sync_partial")
            .with("synced", counts.synced)
            .with("failed", counts.failed)
    } else if counts.synced > 0 {
        msg("server.device.stp.sync_changed").with("synced", counts.synced)
    } else {
        msg("server.device.stp.sync_empty")
    };

    Ok(foims_common::ok_json(
        DeviceStpView { bridge, ports },
        message,
    ))
}
