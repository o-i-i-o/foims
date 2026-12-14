//! 设备 MAC 地址表入库与查询（邻居表采集在 foims-snmp::collect::neighbor_table，
//! 本模块保留 handler、snmp_fdb_entries 落库与本机学习口归属决策）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use uuid::Uuid;

use foims_common::ConfigProvider;
use foims_common::DbProvider;
use foims_common::log_error;
use foims_common::net::valid_mac;
use foims_common::{AppError, msg};
use foims_models::{FdbObservation, SnmpMac};

use foims_common::net::normalize_mac;
use foims_snmp::collect::topology::neighbor_table::{
    diff_neighbor_entries, get_neighbor_table_via_snmp, is_l3_virtual_interface,
};
use foims_snmp::core::{get_device_snmp_config, truncate_to_column_width};
use foims_snmp::events::record_events;

/// snmp_neighbor_entries.interface 列宽（VARCHAR(50)，与建表契约一致）
const INTERFACE_MAX_CHARS: usize = 50;

/// 无 FDB 学习口证据时的三层邻居发现来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NeighborDiscoverySource {
    Arp,
    Ndp,
}

/// 邻居本机学习口归属决策结果。
pub(crate) struct LocalAttribution {
    /// 主归属接口 ifIndex（None = 未解析出本机接口）
    pub local_if_index: Option<i32>,
    /// 归属来源：lldp（LLDP 证据）/ fdb（FDB 学习口）/ arp、ndp（三层接口降级）
    pub local_source: &'static str,
    /// FDB 学到的端口数（仅 fdb 来源有业务含义，>1 表示多端口学习）
    pub local_port_count: i32,
}

/// 邻居本机学习口归属决策（纯函数）：
///
/// 1. LLDP 证据优先：邻居 chassis MAC 命中本机 LLDP 邻居表 → 该邻居口即
///    学习口（物理口，最可信）；
/// 2. FDB learned 候选次之：主端口取 ifIndex 最小，端口数计入
///    `local_port_count`（完整集合查 snmp_fdb_entries）；
/// 3. 无 FDB 证据时降级 ARP/NDP 观测 ifIndex（通常是 Vlanif 等三层接口）。
pub(crate) fn decide_local_attribution(
    lldp_if_index: Option<i32>,
    fdb_candidates: &[i32],
    arp_if_index: Option<i32>,
    discovery_source: NeighborDiscoverySource,
) -> LocalAttribution {
    if let Some(if_index) = lldp_if_index {
        return LocalAttribution {
            local_if_index: Some(if_index),
            local_source: "lldp",
            local_port_count: 0,
        };
    }
    if let Some(&main) = fdb_candidates.iter().min() {
        return LocalAttribution {
            local_if_index: Some(main),
            local_source: "fdb",
            local_port_count: i32::try_from(fdb_candidates.len()).unwrap_or(i32::MAX),
        };
    }
    LocalAttribution {
        local_if_index: arp_if_index,
        local_source: match discovery_source {
            NeighborDiscoverySource::Arp => "arp",
            NeighborDiscoverySource::Ndp => "ndp",
        },
        local_port_count: 0,
    }
}

/// 从 FDB 观测中提取指定 MAC 的学习口候选 ifIndex：仅 learned 且已映射
/// （if_index > 0），排除三层虚拟接口（桥端口不会落在 Vlanif/SVI 上，
/// 映射到虚拟口说明映射不可信）。去重保序。
fn fdb_candidates_for_mac(
    fdb_entries: &[FdbObservation],
    mac_norm: &str,
    l3_virtual_ifindexes: &HashSet<i32>,
) -> Vec<i32> {
    let mut candidates = Vec::new();
    for obs in fdb_entries {
        if obs.fdb_status != "learned"
            || obs.if_index == 0
            || l3_virtual_ifindexes.contains(&obs.if_index)
            || normalize_mac(&obs.mac_address) != mac_norm
        {
            continue;
        }
        if !candidates.contains(&obs.if_index) {
            candidates.push(obs.if_index);
        }
    }
    candidates
}

/// POST /api/resources/devices/{id}/macs/sync：经 SNMP 采集设备邻居表与
/// FDB 转发表并落库（逐行 SAVEPOINT 容错单行失败，采集成功即整体清理
/// 陈旧行；FDB 为单批原子 upsert，截断/失败时本轮不清理旧快照）；
/// 未配 IP 与采集失败均 400；观测事件落库为尽力而为旁路，不影响台账
/// 写入结果。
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

    let collect = get_neighbor_table_via_snmp(&snmp_params)
        .await
        .map_err(|e| {
            AppError::Snmp(msg("server.device.snmp.neighbor_fetch_failed").with("error", e))
        })?;
    let mut entries = collect.entries;
    let fdb_entries = collect.fdb_entries;

    if collect.fdb_truncated {
        foims_common::log_warn!(
            "log.device.mac.fdb_truncated",
            device_id = device_id,
            collected = fdb_entries.len()
        );
    }
    if collect.fdb_failed {
        foims_common::log_warn!("log.device.mac.fdb_walk_failed", device_id = device_id);
    }

    // 接口台账：self 过滤依据 + 归属解析（ifIndex/接口名 → 接口）
    // 行元组 (id, if_index, name, if_name, mac_address)
    type InterfaceRow = (Uuid, Option<i32>, String, Option<String>, Option<String>);
    let interface_rows: Vec<InterfaceRow> = sqlx::query_as(
        "SELECT id, if_index, name, if_name, mac_address
               FROM device_interfaces WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    let mut self_macs: HashSet<String> = HashSet::new();
    let mut iface_by_ifindex: HashMap<i32, Uuid> = HashMap::new();
    let mut iface_by_name: HashMap<String, i32> = HashMap::new();
    // 三层虚拟接口 ifIndex 集合：FDB 学习口候选排除依据
    let mut l3_virtual_ifindexes: HashSet<i32> = HashSet::new();
    for (id, if_index, name, if_name, mac_address) in interface_rows {
        if let Some(mac) = mac_address {
            self_macs.insert(normalize_mac(&mac));
        }
        if let Some(idx) = if_index {
            iface_by_ifindex.entry(idx).or_insert(id);
            iface_by_name.entry(name.clone()).or_insert(idx);
            if let Some(iname) = &if_name {
                iface_by_name.entry(iname.clone()).or_insert(idx);
            }
            if is_l3_virtual_interface(&name)
                || if_name
                    .as_deref()
                    .map(is_l3_virtual_interface)
                    .unwrap_or(false)
            {
                l3_virtual_ifindexes.insert(idx);
            }
        }
    }

    // 过滤本机自身条目：设备把自己的接口 MAC 学进 ARP/NDP（self entry）时，
    // 它是"设备自身事实"而非邻居观测，不能写入 snmp_neighbor_entries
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

    // LLDP 证据：邻居 chassis MAC 命中本机 LLDP 邻居 → 归属其本地端口
    let lldp_rows: Vec<(Option<String>, String)> = sqlx::query_as(
        "SELECT neighbor_chassis_id, local_port FROM device_lldps WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;
    let mut lldp_if_by_mac: HashMap<String, i32> = HashMap::new();
    for (chassis_id, local_port) in lldp_rows {
        let Some(chassis_id) = chassis_id else {
            continue;
        };
        // chassis id 仅接受 MAC 形态（其余形态如系统名/IP 不做归属证据）
        if !valid_mac(&chassis_id) {
            continue;
        }
        if let Some(&idx) = iface_by_name.get(&local_port) {
            lldp_if_by_mac
                .entry(normalize_mac(&chassis_id))
                .or_insert(idx);
        }
    }

    // 基线读取也在锁内，避免与后完成的批次交叉 diff 出错误事件
    let sync_guard = super::sync::lock_fresh_sync(device_id, "mac", generation).await?;
    let old_rows: Vec<(String, String)> = sqlx::query_as::<_, (String, String)>(
        "SELECT host(ip_address), mac_address FROM snmp_neighbor_entries WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;
    let diff_mode = if old_rows.is_empty() {
        foims_snmp::collect::topology::neighbor_table::NeighborDiffMode::InitialBaseline
    } else {
        foims_snmp::collect::topology::neighbor_table::NeighborDiffMode::Incremental
    };
    let known_macs: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT mac_address FROM device_interfaces WHERE mac_address IS NOT NULL AND mac_address <> ''",
    )
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|mac| normalize_mac(&mac))
    .collect();
    let obs_events = diff_neighbor_entries(&old_rows, &entries, &known_macs, diff_mode);

    let now = Utc::now();
    let mut upserted_count = 0usize;
    let mut failed_count = 0usize;
    // 清理口径按 (IP, MAC) 对：同一 IP 可能同时对应多个 MAC（VIP/IP 复用窗口），
    // 只按 IP 去重会把刚采集到的第二个 MAC 当成陈旧行删掉
    let mut seen_ips: Vec<String> = Vec::new();
    let mut seen_macs: Vec<String> = Vec::new();

    let mut tx = conn.begin().await?;

    // FDB 原始观测单批原子 upsert：失败仅回滚本批（SAVEPOINT），归属随之
    // 降级，不影响邻居写入；截断/失败时本轮不清理旧快照（数据不完整，
    // 以 last_seen 存量观测为准）
    let mut fdb_persisted = false;
    if !collect.fdb_failed && !fdb_entries.is_empty() {
        let macs: Vec<String> = fdb_entries.iter().map(|o| o.mac_address.clone()).collect();
        let vlans: Vec<i32> = fdb_entries.iter().map(|o| o.vlan_id).collect();
        let bridge_ports: Vec<Option<i32>> = fdb_entries.iter().map(|o| o.bridge_port).collect();
        let if_indexes: Vec<i32> = fdb_entries.iter().map(|o| o.if_index).collect();
        let statuses: Vec<String> = fdb_entries.iter().map(|o| o.fdb_status.clone()).collect();
        let query = sqlx::query(
            r"INSERT INTO snmp_fdb_entries (id, device_id, mac_address, vlan_id, bridge_port, if_index, fdb_status, first_seen, last_seen)
               SELECT uuid_generate_v4(), $1, mac, vlan, bridge_port, if_index, status, $2, $2
                 FROM unnest($3::text[], $4::int[], $5::int[], $6::int[], $7::text[])
                 AS t(mac, vlan, bridge_port, if_index, status)
               ON CONFLICT (device_id, mac_address, vlan_id, if_index)
               DO UPDATE SET bridge_port = EXCLUDED.bridge_port,
                             fdb_status = EXCLUDED.fdb_status,
                             last_seen = EXCLUDED.last_seen",
        )
        .bind(device_id)
        .bind(now)
        .bind(&macs)
        .bind(&vlans)
        .bind(&bridge_ports)
        .bind(&if_indexes)
        .bind(&statuses);

        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => fdb_persisted = true,
            Err(error) => {
                log_error!(
                    "log.device.mac.fdb_record_failed",
                    device_id = device_id,
                    error = error
                );
            }
        }
    }

    for entry in &entries {
        let mac_norm = normalize_mac(&entry.mac_address);
        // 归属决策：LLDP 证据 → FDB learned 候选 → ARP/NDP 降级
        let candidates = fdb_candidates_for_mac(&fdb_entries, &mac_norm, &l3_virtual_ifindexes);
        let attribution = decide_local_attribution(
            lldp_if_by_mac.get(&mac_norm).copied(),
            &candidates,
            entry.if_index,
            if entry.ip_address.contains(':') {
                NeighborDiscoverySource::Ndp
            } else {
                NeighborDiscoverySource::Arp
            },
        );
        let local_interface_id = attribution
            .local_if_index
            .and_then(|idx| iface_by_ifindex.get(&idx))
            .copied();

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
            r"INSERT INTO snmp_neighbor_entries (id, device_id, ip_address, mac_address, interface, vlan_id, local_if_index, local_interface_id, local_source, local_port_count, created_at, updated_at)
               VALUES ($1, $2, CAST($3 AS INET), $4, $5, $6, $7, $8, $9, $10, $11, $11)
               ON CONFLICT (device_id, ip_address, mac_address)
               DO UPDATE SET interface = COALESCE(EXCLUDED.interface, snmp_neighbor_entries.interface),
                             vlan_id = COALESCE(EXCLUDED.vlan_id, snmp_neighbor_entries.vlan_id),
                             local_if_index = EXCLUDED.local_if_index,
                             local_interface_id = EXCLUDED.local_interface_id,
                             local_source = EXCLUDED.local_source,
                             local_port_count = EXCLUDED.local_port_count,
                             updated_at = EXCLUDED.updated_at",
        )
        .bind(Uuid::new_v4())
        .bind(device_id)
        .bind(&entry.ip_address)
        .bind(&entry.mac_address)
        .bind(&interface)
        .bind(entry.vlan_id)
        .bind(attribution.local_if_index)
        .bind(local_interface_id)
        .bind(attribution.local_source)
        .bind(attribution.local_port_count)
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

    // FDB 旧快照清理：本轮完整采集且成功写入时，last_seen 未刷新的行
    // 即消失条目；截断/失败轮保留旧快照，待下个完整轮收敛
    if fdb_persisted && !collect.fdb_truncated {
        sqlx::query("DELETE FROM snmp_fdb_entries WHERE device_id = $1 AND last_seen < $2")
            .bind(device_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }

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
        r"SELECT n.id, n.device_id, host(n.ip_address) as ip_address, n.mac_address, n.interface, n.vlan_id,
                  n.local_if_index, n.local_interface_id, di.name AS local_interface_name,
                  n.local_source, n.local_port_count,
                  b.state AS binding_state, b.evidence AS binding_evidence,
                  n.created_at, n.updated_at
             FROM snmp_neighbor_entries n
             LEFT JOIN device_interfaces di ON di.id = n.local_interface_id
             LEFT JOIN mac_ip_bindings b ON b.device_id = n.device_id AND b.ip_address = n.ip_address
            WHERE n.device_id = $1 ORDER BY n.ip_address",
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
        r"SELECT n.id, n.device_id, host(n.ip_address) as ip_address, n.mac_address, n.interface, n.vlan_id,
                  n.local_if_index, n.local_interface_id, di.name AS local_interface_name,
                  n.local_source, n.local_port_count,
                  b.state AS binding_state, b.evidence AS binding_evidence,
                  n.created_at, n.updated_at
             FROM snmp_neighbor_entries n
             LEFT JOIN device_interfaces di ON di.id = n.local_interface_id
             LEFT JOIN mac_ip_bindings b ON b.device_id = n.device_id AND b.ip_address = n.ip_address
            WHERE n.device_id = $1 ORDER BY n.ip_address",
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

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(
        mac: &str,
        vlan: i32,
        bridge_port: Option<i32>,
        if_index: i32,
        status: &str,
    ) -> FdbObservation {
        FdbObservation {
            mac_address: mac.to_string(),
            vlan_id: vlan,
            bridge_port,
            if_index,
            fdb_status: status.to_string(),
        }
    }

    #[test]
    fn 归属_lldp_证据优先于_fdb() {
        let result = decide_local_attribution(
            Some(5),
            &[3, 7],
            Some(100),
            NeighborDiscoverySource::Arp,
        );
        assert_eq!(result.local_if_index, Some(5));
        assert_eq!(result.local_source, "lldp");
        assert_eq!(result.local_port_count, 0);
    }

    #[test]
    fn 归属_fdb_主端口取_ifindex_最小() {
        let result = decide_local_attribution(
            None,
            &[7, 3, 5],
            Some(100),
            NeighborDiscoverySource::Arp,
        );
        assert_eq!(result.local_if_index, Some(3));
        assert_eq!(result.local_source, "fdb");
        assert_eq!(result.local_port_count, 3);
    }

    #[test]
    fn 归属_无证据时降级_arp() {
        let result =
            decide_local_attribution(None, &[], Some(100), NeighborDiscoverySource::Arp);
        assert_eq!(result.local_if_index, Some(100));
        assert_eq!(result.local_source, "arp");

        let ndp = decide_local_attribution(None, &[], Some(101), NeighborDiscoverySource::Ndp);
        assert_eq!(ndp.local_source, "ndp");
    }

    #[test]
    fn fdb_候选_仅保留_learned_已映射_非虚拟口() {
        let virtual_ifindexes: HashSet<i32> = [10].into_iter().collect();
        let entries = vec![
            obs("AA:01", 10, Some(3), 3, "learned"),
            obs("AA:01", 10, Some(5), 5, "self"),
            obs("AA:01", 10, Some(9), 0, "learned"),
            obs("AA:01", 10, Some(11), 10, "learned"),
            obs("AA:01", 20, Some(3), 3, "learned"),
            obs("BB:02", 10, Some(3), 3, "learned"),
        ];
        let candidates =
            fdb_candidates_for_mac(&entries, &normalize_mac("AA:01"), &virtual_ifindexes);
        assert_eq!(
            candidates,
            vec![3],
            "多 VLAN 同端口应去重，self/未映射/虚拟口应排除"
        );
    }
}
