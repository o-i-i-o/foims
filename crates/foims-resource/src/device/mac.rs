//! 设备 MAC 地址表入库与查询（邻居表采集在 foims-snmp::collect::neighbor_table，
//! 本模块保留 handler 与 snmp_neighbor_entries 落库 SQL）。

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use uuid::Uuid;

use foims_common::ConfigProvider;
use foims_common::DbProvider;
use foims_common::log_error;
use foims_common::{AppError, msg};
use foims_models::SnmpMac;

use foims_common::net::normalize_mac;
use foims_snmp::collect::topology::neighbor_table::{
    diff_neighbor_entries, get_neighbor_table_via_snmp,
};
use foims_snmp::core::{get_device_snmp_config, truncate_to_column_width};
use foims_snmp::events::record_events;

/// snmp_neighbor_entries.interface 列宽（VARCHAR(50)，与建表契约一致）
const INTERFACE_MAX_CHARS: usize = 50;

/// POST /api/resources/devices/{id}/macs/sync：经 SNMP 采集设备邻居表并落库
/// （逐行 SAVEPOINT 容错单行失败，采集成功即整体清理陈旧行）；未配 IP 与采集
/// 失败均 400；观测事件落库为尽力而为旁路，不影响台账写入结果。
pub async fn get_device_mac_table<P: ConfigProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let generation = super::sync::next_generation();
    let conn = state.pool()?.get_conn();
    let mac_scan_timeout_secs = state.config().snmp.mac_scan_timeout_secs;

    let (switch, ip_address) = get_device_snmp_config(&conn, &device_id).await?;

    let ip_address =
        ip_address.ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;

    let mut snmp_params = switch.to_snmp_params_async(&ip_address).await?;
    // 邻居/MAC 表规模大且设备响应慢，使用独立的扫描超时
    snmp_params.timeout_secs = mac_scan_timeout_secs;

    let mut entries = get_neighbor_table_via_snmp(&snmp_params)
        .await
        .map_err(|e| {
            AppError::Snmp(msg("server.device.snmp.neighbor_fetch_failed").with("error", e))
        })?;

    // 过滤本机自身条目：设备把自己的接口 MAC 学进 ARP/NDP（self entry）时，
    // 它是"设备自身事实"而非邻居观测，不能写入 snmp_neighbor_entries。
    let self_macs: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT mac_address FROM device_interfaces
          WHERE device_id = $1 AND mac_address IS NOT NULL AND mac_address <> ''",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|mac| normalize_mac(&mac))
    .collect();
    let before_filter = entries.len();
    entries.retain(|entry| !self_macs.contains(&normalize_mac(&entry.mac_address)));
    let self_filtered = before_filter.saturating_sub(entries.len());
    if self_filtered > 0 {
        foims_common::log_info!(
            "log.device.mac.self_entries_filtered",
            device_id = device_id,
            count = self_filtered
        );
    }

    // 基线读取也在锁内，避免与后完成的批次交叉 diff 出错误事件
    let sync_guard = super::sync::lock_fresh_sync(device_id, "mac", generation).await?;
    let old_rows: Vec<(String, String)> = sqlx::query_as::<_, (String, String)>(
        "SELECT host(ip_address), mac_address FROM snmp_neighbor_entries WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;
    let baseline = old_rows.is_empty();
    let known_macs: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT mac_address FROM device_interfaces WHERE mac_address IS NOT NULL AND mac_address <> ''",
    )
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|mac| normalize_mac(&mac))
    .collect();
    let obs_events = diff_neighbor_entries(&old_rows, &entries, &known_macs, baseline);

    let now = Utc::now();
    let mut upserted_count = 0usize;
    let mut failed_count = 0usize;
    // 清理口径按 (IP, MAC) 对：同一 IP 可能同时对应多个 MAC（VIP/IP 复用窗口），
    // 只按 IP 去重会把刚采集到的第二个 MAC 当成陈旧行删掉
    let mut seen_ips: Vec<String> = Vec::new();
    let mut seen_macs: Vec<String> = Vec::new();

    let mut tx = conn.begin().await?;

    for entry in &entries {
        let id = Uuid::new_v4();
        seen_ips.push(entry.ip_address.clone());
        seen_macs.push(entry.mac_address.clone());
        // interface 列宽 VARCHAR(50)：入库前按字符截断（超宽截断优于必败写入）
        let interface = entry
            .interface
            .as_deref()
            .map(|iface| truncate_to_column_width(iface, INTERFACE_MAX_CHARS));
        // 逐行 SAVEPOINT：单行 upsert 失败仅回滚该行（ROLLBACK TO + RELEASE），
        // 事务保持可用后继续处理后续行，恢复"sync_partial 部分成功"语义；
        // 此前任一行失败会令 PostgreSQL 事务进入 aborted 状态，后续语句全部失败
        let query = sqlx::query(
            r"INSERT INTO snmp_neighbor_entries (id, device_id, ip_address, mac_address, interface, vlan_id, created_at, updated_at)
               VALUES ($1, $2, CAST($3 AS INET), $4, $5, $6, $7, $7)
               ON CONFLICT (device_id, ip_address, mac_address)
               DO UPDATE SET interface = COALESCE(EXCLUDED.interface, snmp_neighbor_entries.interface),
                             vlan_id = COALESCE(EXCLUDED.vlan_id, snmp_neighbor_entries.vlan_id),
                             updated_at = EXCLUDED.updated_at",
        )
        .bind(id)
        .bind(device_id)
        .bind(&entry.ip_address)
        .bind(&entry.mac_address)
        .bind(&interface)
        .bind(entry.vlan_id)
        .bind(now);

        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(rows) => {
                if rows > 0 {
                    upserted_count += 1;
                }
            }
            Err(error) => {
                failed_count += 1;
                log_error!(
                    "log.device.mac.record_write_failed",
                    ip = entry.ip_address,
                    mac = entry.mac_address,
                    error = error
                );
            }
        }
    }

    // 删除本次同步中未出现的陈旧记录（A2：采集成功即以太表为准，
    // 空表时数组为空，NOT IN 恒真→全部清理；此前 `!seen_ips.is_empty()`
    // 守卫会让设备清空邻居表后旧行永不清理，陈旧行持续触发
    // neighbor_removed 事件不收敛）。按 (IP, MAC) 对保留：同 IP 多 MAC
    // （VIP/多宿主机/IP 复用）全部保留，只删本轮未观测到的组合。
    sqlx::query(
        r"DELETE FROM snmp_neighbor_entries
           WHERE device_id = $1
             AND (host(ip_address), mac_address) NOT IN (
                 SELECT ip, mac FROM unnest($2::text[], $3::text[]) AS t(ip, mac)
             )",
    )
    .bind(device_id)
    .bind(&seen_ips)
    .bind(&seen_macs)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    super::sync::mark_sync_applied(device_id, "mac", generation);
    drop(sync_guard);

    // 事件落库 + 通知：失败仅记日志，不影响 MAC 同步结果返回（事件表为事实源）
    if let Err(e) = record_events(&conn, device_id, &obs_events).await {
        log_error!(
            "log.snmp.event_record_failed",
            device_id = device_id,
            error = e
        );
    }

    let saved_macs: Vec<SnmpMac> = sqlx::query_as::<_, SnmpMac>(
        r"SELECT id, device_id, host(ip_address) as ip_address, mac_address, interface, vlan_id, created_at, updated_at
           FROM snmp_neighbor_entries WHERE device_id = $1 ORDER BY ip_address",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if failed_count > 0 {
        msg("server.device.mac.sync_partial")
            .with("synced", upserted_count)
            .with("failed", failed_count)
    } else {
        msg("server.device.mac.synced").with("count", upserted_count)
    };

    Ok(foims_common::ok_json(saved_macs, message))
}

/// 读库：返回设备已落库的 MAC 记录（按 IP 排序；设备不存在返回 404）。
pub async fn get_device_macs_from_db<P: DbProvider>(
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

    let macs: Vec<SnmpMac> = sqlx::query_as::<_, SnmpMac>(
        r"SELECT id, device_id, host(ip_address) as ip_address, mac_address, interface, vlan_id, created_at, updated_at
           FROM snmp_neighbor_entries WHERE device_id = $1 ORDER BY ip_address",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await
    .map_err(|e| {
        log_error!("log.device.mac.query_failed", error = e);
        AppError::Database(msg("server.error.database"))
    })?;

    Ok(foims_common::ok_json(macs, "server.device.mac.fetched"))
}
