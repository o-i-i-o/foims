//! 交换机 SNMP 邻居表观测同步：网口 MAC 落库、IP 判活与换机通知。

use chrono::{DateTime, Utc};
use foims_common::{AppError, log_error, log_info, log_warn, msg};
use uuid::Uuid;

use super::ip_change::{detect_ip_changes, dispatch_ip_change_notices};

/// 单次 MAC 拉取同步的聚合结果，供 [`super::pull`] 汇总多设备计数。
pub(super) struct MacSyncResult {
    pub(super) updated_count: usize,
    pub(super) unchanged_count: usize,
    pub(super) skipped_count: usize,
    /// 本次拉取被判失活的 active 地址数（判活范围内未观测到的地址）
    pub(super) deactivated_count: usize,
    /// 本次拉取景出的 IP 变更数（已知 MAC 出现在非登记 IP 上）
    pub(super) ip_change_count: usize,
    pub(super) switch_macs_empty: bool,
    pub(super) total_macs_on_switch: i64,
}

/// 单网口的同步聚合状态：同一网口多 IP 时按网口去重，
/// 仅执行一次 MAC 更新与一次变更通知。
struct InterfaceSyncState {
    workstation_id: Option<Uuid>,
    /// 同步前的网口 MAC 快照（等价旧 ips.mac_address 语义）
    old_mac: Option<String>,
    /// 本次 SNMP 观测到的 MAC
    new_mac: String,
    /// 该网口本次观测到的 IP 行（用于刷新 last_seen 与通知内容）
    observed_ip_ids: Vec<Uuid>,
    observed_ip_addrs: Vec<String>,
}

/// SNMP 观测行：IP 与观测 MAC，连同其所属网口的当前快照。
#[derive(Debug, sqlx::FromRow)]
struct ObservedMacRow {
    ip: String,
    mac: String,
    ip_row_id: Uuid,
    ip_subnet_id: Option<Uuid>,
    iface_id: Uuid,
    iface_mac: Option<String>,
    workstation_id: Option<Uuid>,
}

/// 工位 IP 上设备更换通知上下文（登记 IP 不变、学到新 MAC）。
/// 保留旧“MAC 变更”语义：同一工位网口上的物理设备被替换。
struct DeviceSwapNotice {
    workstation_id: Uuid,
    ips: String,
    old_mac: String,
    new_mac: String,
    source_device: String,
}

/// 以交换机 SNMP 邻居表观测同步设备网口 MAC 与 IP 判活，单事务落库、通知在事务外下发（空观测时回滚判活翻转）。
pub(super) async fn sync_switch_macs(
    pool: &sqlx::PgPool,
    device_id: Uuid,
    subnet_id: Option<Uuid>,
) -> Result<MacSyncResult, AppError> {
    let mut tx = pool.begin().await?;

    if let Some(subnet_id) = subnet_id {
        let network_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1)")
                .bind(subnet_id)
                .fetch_one(&mut *tx)
                .await?;

        if !network_exists {
            return Err(AppError::Validation(msg("server.network.not_found")));
        }
    }

    // 设备邻居表总量：为 0 说明该设备从未同步过观测数据，无观测即无
    // 判活依据，直接按空态返回（不翻转任何地址，避免误杀）
    let total_macs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM snmp_neighbor_entries WHERE device_id = $1")
            .bind(device_id)
            .fetch_one(&mut *tx)
            .await?;

    let observed = load_neighbor_observations(&mut tx, device_id, subnet_id).await?;

    // IP 判活
    // 判活范围：指定子网取该子网；全部子网模式仅取本次观测触达的子网
    //（设备邻居表未覆盖的网段不参与判活，避免误杀无关网段地址）。
    // 范围内未被本次观测命中的 active 地址判为失活；未命中行不刷新
    // last_seen（保留真实最后在线时间）。
    // 空观测无法区分“邻居表确实清空”和“本轮采集不完整”，保守跳过判活；
    // 仍继续执行变更检测，但不做任何批量 inactive 翻转。
    let deactivated_count = if observed.is_empty() {
        tracing::warn!(
            device_id = %device_id,
            subnet_id = ?subnet_id,
            "邻居表观测为空，视为不可判定并跳过本轮 IP 判活"
        );
        0
    } else {
        deactivate_unobserved(&mut tx, subnet_id, &observed).await?
    };

    // 来源设备名随通知注明；设备已删除时降级为 UUID 字符串
    let device_name: String =
        sqlx::query_scalar::<_, Option<String>>("SELECT name FROM devices WHERE id = $1")
            .bind(device_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten()
            .unwrap_or_else(|| device_id.to_string());

    // IP 移动检测：已知绑定 MAC 在本轮观测中出现于非登记 IP（仅通知、不改登记）。
    // 独立于下方 observed（与 interface_ips 内连）判活：MAC 移到未登记 IP 时
    // 内连观测为空，仍须据此产出变更通知，故在空观测早返回之前先行检测。
    let pending_ip_changes = detect_ip_changes(&mut *tx, device_id, &device_name).await?;

    if observed.is_empty() {
        // 空观测没有 MAC/IP 写入，也未执行判活；显式回滚只读事务以尽快释放连接，
        // 再在事务外下发通知，避免 SMTP 网络 I/O 阻塞池连接。
        tx.rollback().await?;
        let ip_change_count = dispatch_ip_change_notices(pool, pending_ip_changes).await;
        return Ok(MacSyncResult {
            updated_count: 0,
            unchanged_count: 0,
            skipped_count: 0,
            deactivated_count,
            ip_change_count,
            switch_macs_empty: true,
            total_macs_on_switch: total_macs,
        });
    }

    let now = Utc::now();
    let mut updated_count = 0usize;
    let mut unchanged_count = 0usize;
    let mut skipped_count = 0usize;
    let mut interfaces: std::collections::HashMap<Uuid, InterfaceSyncState> =
        std::collections::HashMap::new();
    let mut pending_notifications: Vec<DeviceSwapNotice> = Vec::new();

    for row in observed {
        // ip_subnet_id 仅用于判活范围推导，此处不再使用
        let ObservedMacRow {
            ip,
            mac,
            ip_row_id,
            ip_subnet_id: _,
            iface_id,
            iface_mac,
            workstation_id,
            ..
        } = row;
        let entry = interfaces
            .entry(iface_id)
            .or_insert_with(|| InterfaceSyncState {
                workstation_id,
                old_mac: iface_mac,
                new_mac: mac.clone(),
                observed_ip_ids: Vec::new(),
                observed_ip_addrs: Vec::new(),
            });

        // 同一网口在一次观测中出现不同 MAC 属异常数据，按冲突跳过处理
        if entry.new_mac != mac {
            log_warn!(
                "log.ip.mac_observation_conflict",
                interface = iface_id,
                existing_mac = entry.new_mac,
                new_mac = mac,
                ip = ip
            );
            skipped_count += 1;
            continue;
        }

        entry.observed_ip_ids.push(ip_row_id);
        entry.observed_ip_addrs.push(ip.clone());
    }

    for (iface_id, iface) in &interfaces {
        match apply_interface_mac(&mut tx, *iface_id, iface, now, &device_name).await? {
            MacApplyOutcome::Skipped(count) => skipped_count += count,
            MacApplyOutcome::Unchanged(count) => unchanged_count += count,
            MacApplyOutcome::Updated { count, swap } => {
                updated_count += count;
                if let Some(notice) = swap {
                    pending_notifications.push(notice);
                }
            }
        }
    }

    tx.commit().await?;

    for notice in pending_notifications {
        match crate::workstation_notify::send_device_swap_notification(
            pool,
            &notice.workstation_id,
            &notice.ips,
            &notice.old_mac,
            &notice.new_mac,
            &notice.source_device,
        )
        .await
        {
            Ok(()) => log_info!("log.ip.device_swap_notification_sent", ip = notice.ips),
            Err(e) => {
                log_error!(
                    "log.ip.device_swap_notification_failed",
                    ip = notice.ips,
                    error = e
                )
            }
        }
    }

    let ip_change_count = dispatch_ip_change_notices(pool, pending_ip_changes).await;

    Ok(MacSyncResult {
        updated_count,
        unchanged_count,
        skipped_count,
        deactivated_count,
        ip_change_count,
        switch_macs_empty: false,
        total_macs_on_switch: 0,
    })
}

/// 单网口同步结果：跳过/未变/更新，更新时附带换机通知上下文。
enum MacApplyOutcome {
    Skipped(usize),
    Unchanged(usize),
    Updated {
        count: usize,
        swap: Option<DeviceSwapNotice>,
    },
}

/// 读取设备在本轮邻居表观测中命中已登记 IP 的行（可选按子网过滤）。
///
/// subnet_id 为 None（全部子网）时不对 interface_ips.subnet_id 过滤；
/// interface_ips.ip_address 全局唯一，同一观测行至多命中一条 IP 记录。
async fn load_neighbor_observations(
    tx: &mut sqlx::PgConnection,
    device_id: Uuid,
    subnet_id: Option<Uuid>,
) -> Result<Vec<ObservedMacRow>, sqlx::Error> {
    match subnet_id {
        Some(subnet_id) => {
            sqlx::query_as(
                r"SELECT host(sm.ip_address) AS ip, sm.mac_address AS mac,
                      i.id AS ip_row_id, i.subnet_id AS ip_subnet_id,
                      di.id AS iface_id, di.mac_address AS iface_mac,
                      di.device_id AS iface_device_id, dv.workstation_id AS workstation_id
              FROM snmp_neighbor_entries sm
              INNER JOIN interface_ips i ON sm.ip_address = i.ip_address AND i.subnet_id = $2
              INNER JOIN device_interfaces di ON i.device_interface_id = di.id
              INNER JOIN devices dv ON di.device_id = dv.id
              WHERE sm.device_id = $1",
            )
            .bind(device_id)
            .bind(subnet_id)
            .fetch_all(&mut *tx)
            .await
        }
        None => {
            sqlx::query_as(
                r"SELECT host(sm.ip_address) AS ip, sm.mac_address AS mac,
                      i.id AS ip_row_id, i.subnet_id AS ip_subnet_id,
                      di.id AS iface_id, di.mac_address AS iface_mac,
                      di.device_id AS iface_device_id, dv.workstation_id AS workstation_id
              FROM snmp_neighbor_entries sm
              INNER JOIN interface_ips i ON sm.ip_address = i.ip_address
              INNER JOIN device_interfaces di ON i.device_interface_id = di.id
              INNER JOIN devices dv ON di.device_id = dv.id
              WHERE sm.device_id = $1",
            )
            .bind(device_id)
            .fetch_all(&mut *tx)
            .await
        }
    }
}

/// 判活翻转：判活范围内未被本次观测命中的 active 地址置 inactive，返回翻转数。
async fn deactivate_unobserved(
    tx: &mut sqlx::PgConnection,
    subnet_id: Option<Uuid>,
    observed: &[ObservedMacRow],
) -> Result<usize, sqlx::Error> {
    if observed.is_empty() {
        // 保守不变量：空观测视为不可判定，任何调用路径都不得批量置 inactive。
        return Ok(0);
    }
    let observed_ip_ids: Vec<Uuid> = observed.iter().map(|r| r.ip_row_id).collect();
    // 判活范围：指定子网取该子网；全部子网模式仅取本次观测触达的子网
    //（设备邻居表未覆盖的网段不参与判活，避免误杀无关网段地址）。
    let flip_scope: Vec<Uuid> = match subnet_id {
        Some(subnet_id) => vec![subnet_id],
        None => {
            let mut scope: Vec<Uuid> = Vec::new();
            for sid in observed.iter().filter_map(|r| r.ip_subnet_id) {
                if !scope.contains(&sid) {
                    scope.push(sid);
                }
            }
            scope
        }
    };
    if flip_scope.is_empty() {
        return Ok(0);
    }
    // observed_ip_ids 为空时 `id != ALL('{}')` 恒真，全范围判活
    let flipped = sqlx::query(
        "UPDATE interface_ips SET status = 'inactive'
         WHERE status = 'active' AND subnet_id = ANY($1) AND id != ALL($2)",
    )
    .bind(&flip_scope)
    .bind(&observed_ip_ids)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    Ok(usize::try_from(flipped).unwrap_or(usize::MAX))
}

/// 以 NOT EXISTS 守卫写入网口 MAC：预检（SELECT 判冲突）与 UPDATE 之间
/// 存在并发窗口，并发同步观测到同一 MAC 时以原子条件更新兜底。
/// 返回是否写入成功（false 表示条件更新判定为冲突）。
async fn write_interface_mac(
    tx: &mut sqlx::PgConnection,
    iface_id: Uuid,
    mac_store: &str,
    mac_key: &str,
) -> Result<bool, sqlx::Error> {
    let written = sqlx::query(
        r"UPDATE device_interfaces SET mac_address = $1
           WHERE id = $2
             AND NOT EXISTS (
                SELECT 1 FROM device_interfaces di2
                WHERE di2.mac_address IS NOT NULL
                  AND translate(upper(di2.mac_address), ':-. ', '') = $3
                  AND di2.id != $2
             )",
    )
    .bind(mac_store)
    .bind(iface_id)
    .bind(mac_key)
    .execute(&mut *tx)
    .await?;
    Ok(written.rows_affected() > 0)
}

/// 同步单个网口：MAC 冲突检测 → 刷新观测 IP 判活 → 写入 MAC，
/// 返回计数与换机通知上下文（仅当网口关联工位且 MAC 变化时产出）。
async fn apply_interface_mac(
    tx: &mut sqlx::PgConnection,
    iface_id: Uuid,
    iface: &InterfaceSyncState,
    now: DateTime<Utc>,
    device_name: &str,
) -> Result<MacApplyOutcome, sqlx::Error> {
    // MAC 比对与落库统一归一：观测侧与台账侧书写形态（大小写/分隔符）
    // 不一致时，裸字符串比对会把同一物理 MAC 当成新值写入并误报冲突
    let mac_key = foims_common::net::normalize_mac(&iface.new_mac);
    let mac_store = foims_common::net::canonical_mac(&iface.new_mac);

    // MAC 冲突检测：规范化 MAC 全表唯一，只排除当前 iface 自身；
    // 同设备的其他网口占用同一 MAC 同样属于冲突，不能按 device_id 排除。
    let mac_conflict: Option<String> = sqlx::query_scalar(
        r"SELECT host(i.ip_address) FROM interface_ips i
           JOIN device_interfaces di ON i.device_interface_id = di.id
           WHERE di.mac_address IS NOT NULL
             AND translate(upper(di.mac_address), ':-. ', '') = $1
             AND di.id != $2
           LIMIT 1",
    )
    .bind(&mac_key)
    .bind(iface_id)
    .fetch_optional(&mut *tx)
    .await?
    .flatten();

    if let Some(conflict_ip) = mac_conflict {
        log_warn!("log.ip.mac_conflict", mac = iface.new_mac, ip = conflict_ip);
        return Ok(MacApplyOutcome::Skipped(iface.observed_ip_ids.len()));
    }

    // 观测到的 IP 行刷新 last_seen 并恢复活跃：状态只有 active/inactive 两态，
    // 判活是唯一的「置活跃」入口（updated_at 由触发器维护）
    sqlx::query("UPDATE interface_ips SET last_seen = $1, status = 'active' WHERE id = ANY($2)")
        .bind(now)
        .bind(&iface.observed_ip_ids)
        .execute(&mut *tx)
        .await?;

    let observed_count = iface.observed_ip_ids.len();
    match iface.old_mac.as_deref() {
        None | Some("") => {
            if !write_interface_mac(&mut *tx, iface_id, &mac_store, &mac_key).await? {
                log_warn!("log.ip.mac_conflict", mac = mac_store, ip = "");
                return Ok(MacApplyOutcome::Skipped(observed_count));
            }
            log_info!("log.ip.mac_written", interface = iface_id, mac = mac_store);
            Ok(MacApplyOutcome::Updated {
                count: observed_count,
                swap: None,
            })
        }
        Some(old) if foims_common::net::normalize_mac(old) == mac_key => {
            Ok(MacApplyOutcome::Unchanged(observed_count))
        }
        Some(old) => {
            if !write_interface_mac(&mut *tx, iface_id, &mac_store, &mac_key).await? {
                log_warn!("log.ip.mac_conflict", mac = mac_store, ip = "");
                return Ok(MacApplyOutcome::Skipped(observed_count));
            }

            let mut swap = None;
            if let Some(ws_id) = iface.workstation_id {
                // 多个 IP 以逗号连接作为通知参数值，避免语言相关分隔符
                let ips = iface.observed_ip_addrs.join(", ");
                log_info!(
                    "log.ip.device_swap",
                    interface = iface_id,
                    ip = ips,
                    old_mac = old,
                    new_mac = iface.new_mac
                );
                swap = Some(DeviceSwapNotice {
                    workstation_id: ws_id,
                    ips,
                    old_mac: old.to_string(),
                    new_mac: iface.new_mac.clone(),
                    source_device: device_name.to_string(),
                });
            }
            Ok(MacApplyOutcome::Updated {
                count: observed_count,
                swap,
            })
        }
    }
}

/// 按 last_seen 新鲜度同步 IP 状态（供 ip_status_sync 定时任务调用）：
/// 超过 stale_days 未观测到的 active 地址翻转为 inactive。返回转停用数。
///
/// 不设反向恢复：MAC 拉取判活（sync_switch_macs）已按观测即时恢复活跃
/// 地址，旧的「inactive 且 last_seen 在阈值内则恢复」兜底会把拉取判活的
/// 地址按陈旧 last_seen 复活，与新判活互相打架（每日来回翻转）。
pub async fn sync_ip_status_by_staleness(
    pool: &sqlx::PgPool,
    stale_days: i32,
) -> Result<u64, sqlx::Error> {
    let stale = sqlx::query(
        "UPDATE interface_ips SET status = 'inactive'
         WHERE status = 'active' AND last_seen < NOW() - make_interval(days => $1)",
    )
    .bind(stale_days)
    .execute(pool)
    .await?
    .rows_affected();

    Ok(stale)
}
