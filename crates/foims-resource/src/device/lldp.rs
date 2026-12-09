//! 设备 LLDP 邻居入库与查询（SNMP 邻居采集在 foims-snmp::collect::lldp，
//! 本模块保留校验、handler 与 device_lldps 落库 SQL）。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::ConfigProvider;
use foims_common::DbProvider;
use foims_common::log_error;
use foims_common::{AppError, msg};
use foims_models::{DeviceLldp, LldpNeighbor};

use foims_snmp::collect::topology::lldp::get_lldp_neighbors_via_snmp;
use foims_snmp::core::DeviceForSnmp;
use foims_snmp::core::truncate_opt_to_column_width;
use foims_snmp::core::truncate_to_column_width;

/// device_lldps.local_port 列宽（VARCHAR(50)，与建表契约一致）
const LOCAL_PORT_MAX_CHARS: usize = 50;
/// device_lldps.neighbor_chassis_id / neighbor_port_id 列宽（VARCHAR(100)）
const NEIGHBOR_ID_MAX_CHARS: usize = 100;
/// device_lldps.neighbor_port_desc / neighbor_sys_name 列宽（VARCHAR(255)）
const NEIGHBOR_TEXT_MAX_CHARS: usize = 255;

/// LLDP 台账同步计数（手动路由消息与系统任务摘要共用）；`removed` 为
/// 本次清理的消失邻居数。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LldpSyncCounts {
    pub synced: usize,
    pub failed: usize,
    pub removed: usize,
}

/// 获取设备的 LLDP 邻居（先校验设备/IP/SNMP 配置，再走 SNMP 采集）。
///
/// `timeout_secs` 取 `[snmp].lldp_timeout_secs`：LLDP 表通常比系统组大，
/// 需要独立的更长超时。
pub async fn get_lldp_neighbors(
    pool: &sqlx::PgPool,
    device_id: &Uuid,
    timeout_secs: u64,
) -> Result<Vec<LldpNeighbor>, AppError> {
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

    let mut params = switch.to_snmp_params_async(&ip_address).await?;
    params.timeout_secs = timeout_secs;
    get_lldp_neighbors_via_snmp(&params).await.map_err(|e| {
        AppError::Snmp(
            msg("server.device.snmp.lldp_fetch_failed").with("error", e.message().log_string()),
        )
    })
}

/// GET /api/resources/devices/{id}/lldp-neighbors：读库返回已落库的 LLDP 邻居
/// 台账（按 local_port 排序；设备不存在 404）。
pub async fn get_device_lldp_neighbors<P: DbProvider>(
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

    let lldps: Vec<DeviceLldp> = sqlx::query_as::<_, DeviceLldp>(
        "SELECT * FROM device_lldps WHERE device_id = $1 ORDER BY local_port",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    Ok(foims_common::ok_json(lldps, "server.device.lldp.fetched"))
}

/// LLDP 台账同步服务函数（手动路由与系统任务 `snmp_inventory_sync` 共用）：
/// 经 SNMP 采集邻居并在同一事务内 upsert 全部邻居、清理消失项；
/// 设备/IP/SNMP 配置问题与采集失败均返回错误；空采集视为采集异常，
/// 跳过清理保留存量。
pub async fn sync_lldp_from_snmp_inner(
    pool: &sqlx::PgPool,
    device_id: Uuid,
    lldp_timeout_secs: u64,
) -> Result<LldpSyncCounts, AppError> {
    // 代次在首个数据库 await 前领取，SNMP await 不持锁；落库时拒绝更早批次
    let generation = super::sync::next_generation();
    let conn = pool.clone();

    // 邻居采集失败（含设备/IP/SNMP 配置问题）已带语义化错误，直接透传
    let neighbors = get_lldp_neighbors(&conn, &device_id, lldp_timeout_secs).await?;

    let sync_guard = super::sync::lock_fresh_sync(device_id, "lldp", generation).await?;
    let now = chrono::Utc::now();
    let mut counts = LldpSyncCounts::default();
    // 截断后的本地端口名与 rem_index 对：入库与过期清理必须使用同一口径
    let mut local_ports: Vec<String> = Vec::with_capacity(neighbors.len());
    let mut rem_indexes: Vec<i32> = Vec::with_capacity(neighbors.len());

    // 在同一事务内 upsert 全部邻居并清理已消失的邻居，避免逐条 autocommit 造成部分写入与数据漂移
    let mut tx = conn.begin().await?;

    for neighbor in &neighbors {
        // local_port 列宽 VARCHAR(50)：入库前按字符截断（超宽截断优于必败写入）
        let local_port = truncate_to_column_width(&neighbor.local_port, LOCAL_PORT_MAX_CHARS);
        let rem_index = i32::try_from(neighbor.rem_index).unwrap_or(i32::MAX);
        local_ports.push(local_port.clone());
        rem_indexes.push(rem_index);
        // 逐行 SAVEPOINT：单行 upsert 失败仅回滚该行（ROLLBACK TO + RELEASE），
        // 事务保持可用后继续处理后续行；单行失败不再令 PostgreSQL 事务
        // 进入 aborted 状态导致整单 500
        let query = sqlx::query(
            r"INSERT INTO device_lldps (id, device_id, local_port, rem_index, neighbor_chassis_id, neighbor_port_id, neighbor_port_desc, neighbor_sys_name, neighbor_sys_desc, neighbor_mgmt_address, created_at, updated_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)
               ON CONFLICT (device_id, local_port, rem_index) DO UPDATE SET
                    neighbor_chassis_id = EXCLUDED.neighbor_chassis_id,
                    neighbor_port_id = EXCLUDED.neighbor_port_id,
                    neighbor_port_desc = EXCLUDED.neighbor_port_desc,
                    neighbor_sys_name = EXCLUDED.neighbor_sys_name,
                    neighbor_sys_desc = EXCLUDED.neighbor_sys_desc,
                    neighbor_mgmt_address = EXCLUDED.neighbor_mgmt_address,
                    updated_at = EXCLUDED.updated_at",
        )
        .bind(Uuid::new_v4())
        .bind(device_id)
        .bind(&local_port)
        .bind(rem_index)
        // B7：各变长列入库前按列宽截断（超宽截断优于必败写入）
        .bind(truncate_opt_to_column_width(
            neighbor.neighbor_chassis_id.as_deref(),
            NEIGHBOR_ID_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            neighbor.neighbor_port_id.as_deref(),
            NEIGHBOR_ID_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            neighbor.neighbor_port_desc.as_deref(),
            NEIGHBOR_TEXT_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            neighbor.neighbor_sys_name.as_deref(),
            NEIGHBOR_TEXT_MAX_CHARS,
        ))
        .bind(&neighbor.neighbor_sys_desc)
        .bind(truncate_opt_to_column_width(
            neighbor.neighbor_mgmt_address.as_deref(),
            NEIGHBOR_ID_MAX_CHARS,
        ))
        .bind(now);

        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => counts.synced += 1,
            Err(error) => {
                counts.failed += 1;
                log_error!(
                    "log.device.lldp.record_write_failed",
                    port = neighbor.local_port,
                    error = error
                );
            }
        }
    }

    // 清理本次未发现的旧邻居记录（防止数据漂移）；
    // 空采集结果（seen 集为空）时跳过 DELETE 保留存量记录——空结果
    // 视为采集异常而非"邻居全部消失"，与 mac.rs 的 seen_ips 空分支同口径；
    // 清理失败经 ? 向上传播并回滚事务，避免 removed 计数失真与半提交状态；
    // 清理口径按 (local_port, rem_index) 对：同端口多邻居（E10）逐条保留
    counts.removed = if local_ports.is_empty() {
        0
    } else {
        let removed: i64 = sqlx::query_scalar(
            "WITH deleted AS (
                DELETE FROM device_lldps
                 WHERE device_id = $1
                   AND NOT EXISTS (
                       SELECT 1 FROM unnest($2::text[], $3::int[]) AS t(port, rem)
                        WHERE port = local_port AND rem = rem_index
                   )
                 RETURNING 1
             ) SELECT COUNT(*) FROM deleted",
        )
        .bind(device_id)
        .bind(&local_ports)
        .bind(&rem_indexes)
        .fetch_one(&mut *tx)
        .await?;
        removed as usize
    };

    tx.commit().await?;
    super::sync::mark_sync_applied(device_id, "lldp", generation);
    drop(sync_guard);

    Ok(counts)
}

/// POST /api/resources/devices/{id}/lldp/sync：经 SNMP 采集邻居并在同一事务内
/// upsert 全部邻居、清理消失项；设备/IP/SNMP 配置问题与采集失败均 400；
/// 空采集视为采集异常，跳过清理保留存量。
pub async fn sync_lldp_from_snmp<P: ConfigProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let counts = sync_lldp_from_snmp_inner(
        &state.pool()?.get_conn(),
        device_id,
        state.config().snmp.lldp_timeout_secs,
    )
    .await?;

    let saved_lldps: Vec<DeviceLldp> = sqlx::query_as::<_, DeviceLldp>(
        "SELECT * FROM device_lldps WHERE device_id = $1 ORDER BY local_port",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if counts.failed > 0 {
        msg("server.device.lldp.sync_partial")
            .with("synced", counts.synced)
            .with("failed", counts.failed)
            .with("removed", counts.removed)
    } else if counts.synced > 0 {
        msg("server.device.lldp.sync_changed")
            .with("synced", counts.synced)
            .with("removed", counts.removed)
    } else {
        msg("server.device.lldp.sync_unchanged").with("removed", counts.removed)
    };

    Ok(foims_common::ok_json(saved_lldps, message))
}
