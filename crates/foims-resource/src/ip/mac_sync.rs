//! 交换机 SNMP 邻居表观测同步：网口 MAC 落库、IP 判活、MAC 优先认领与换机通知。

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use foims_common::net::normalize_mac;
use foims_common::{AppError, log_error, log_info, log_warn, msg};
use foims_models::{SNMP_EVENT_MAC_IP_BOUND, SNMP_EVENT_MAC_IP_CONFLICT};
use foims_snmp::events::{ObsEvent, record_events};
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
    /// MAC 优先认领本轮生效的绑定数（新建或网口/状态发生变化）
    pub(super) bound_count: usize,
    /// MAC 优先认领本轮进入冲突态的绑定数（新建或由 bound 翻转）
    pub(super) conflict_count: usize,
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

    // MAC 优先认领（D3）：按 MAC 反查网口先于 IP 锚逻辑，命中网口的观测 IP
    // 记入 mac_ip_bindings（同 MAC 换 IP 自动归位），冲突记冲突态不抢占。
    // 纯派生数据，不写 interface_ips，人工 IP 优先级不变。
    let claim_outcome = apply_mac_claims(&mut tx, device_id, subnet_id.is_none()).await?;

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
        // 空观测没有 MAC/IP 判活写入；但 MAC 优先认领可能已写入绑定，
        // 显式提交释放连接（判定跳过、不做批量 inactive 翻转），再在事务外
        // 下发通知与落库事件，避免 SMTP 网络 I/O 阻塞池连接。
        tx.commit().await?;
        record_claim_events(pool, device_id, &claim_outcome.events).await;
        let ip_change_count = dispatch_ip_change_notices(pool, pending_ip_changes).await;
        return Ok(MacSyncResult {
            updated_count: 0,
            unchanged_count: 0,
            skipped_count: 0,
            deactivated_count,
            ip_change_count,
            bound_count: claim_outcome.bound_count,
            conflict_count: claim_outcome.conflict_count,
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

    record_claim_events(pool, device_id, &claim_outcome.events).await;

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
        bound_count: claim_outcome.bound_count,
        conflict_count: claim_outcome.conflict_count,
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

/// MAC 优先认领单轮结果：绑定/冲突计数 + 待落库事件（事务提交后旁路写入）。
struct MacClaimOutcome {
    bound_count: usize,
    conflict_count: usize,
    events: Vec<ObsEvent>,
}

/// MAC 优先认领决策结果（纯函数产出，落库由调用方完成）。
enum MacClaim {
    /// MAC 唯一命中网口且与 IP 登记不冲突 → 绑定到该网口
    Bind { interface_id: Uuid },
    /// MAC 命中多个网口（重复 MAC），或命中网口与 IP 登记网口不一致 → 冲突态
    Conflict,
}

/// MAC 优先认领决策（纯函数，D3）：
///
/// 1. MAC 反查未命中任何网口 → None（保持现有 IP 锚逻辑，不产绑定行）；
/// 2. MAC 命中多个网口（重复 MAC/网卡克隆）→ Conflict，不猜测归属；
/// 3. MAC 唯一命中网口 X，但该 IP 已登记到其他网口 → Conflict（不抢占人工 IP）；
/// 4. MAC 唯一命中网口 X，IP 未登记或登记在 X 自身 → Bind X（自动归位）。
fn decide_mac_claim(
    mac_interface_ids: &[Uuid],
    registered_interface_id: Option<Uuid>,
) -> Option<MacClaim> {
    match mac_interface_ids {
        [] => None,
        [only] => {
            if registered_interface_id.is_some_and(|id| id != *only) {
                Some(MacClaim::Conflict)
            } else {
                Some(MacClaim::Bind {
                    interface_id: *only,
                })
            }
        }
        _ => Some(MacClaim::Conflict),
    }
}

/// 认领落库行：单个 IP 的最终绑定状态与证据。
struct ClaimRow {
    ip: String,
    mac: String,
    state: &'static str,
    device_interface_id: Option<Uuid>,
    evidence: serde_json::Value,
}

/// 单条观测的认领决策：MAC、结果与证据所需上下文。
struct ClaimDecision {
    claim: MacClaim,
    candidates: Vec<(Uuid, String)>,
    registered: Option<(Uuid, String)>,
}

/// 同一 IP 的多条 MAC 观测按 IP 汇总（mac 去重后传入）：
///
/// `snmp_neighbor_entries` 的唯一键是 `(device, ip, mac)`，合法保留同 IP
/// 多 MAC；而 `mac_ip_bindings` 唯一键是 `(device, ip)`。若逐 MAC 产出
/// 决策，同一 IP 会在 unnest 批量 INSERT 中出现多次，触发
/// `ON CONFLICT DO UPDATE command cannot affect row a second time`。
/// 因此这里每个 IP 只产出一个结论：任一冲突即 conflict（不猜测归属），
/// 全部绑定且指向同一网口才 bound，指向不同网口同样视为冲突。
fn merge_ip_claims(
    ip: &str,
    observed_macs: &[String],
    decisions: Vec<ClaimDecision>,
) -> Option<ClaimRow> {
    if decisions.is_empty() {
        return None;
    }

    let first_mac = observed_macs.first().cloned().unwrap_or_default();
    let macs: Vec<&str> = observed_macs.iter().map(String::as_str).collect();
    let mut all_candidates: Vec<(Uuid, String)> = Vec::new();
    for decision in &decisions {
        for candidate in &decision.candidates {
            if !all_candidates.iter().any(|(id, _)| *id == candidate.0) {
                all_candidates.push(candidate.clone());
            }
        }
    }

    let candidate_names: Vec<&str> = all_candidates
        .iter()
        .map(|(_, name)| name.as_str())
        .collect();

    // 同一 IP 还有未登记到任何网口的 MAC 时，证据不完整：不能因另一个
    // MAC 命中就把 IP 自动归位，记冲突交人工判断。
    if observed_macs.len() > decisions.len() {
        return Some(ClaimRow {
            ip: ip.to_string(),
            mac: first_mac.clone(),
            state: "conflict",
            device_interface_id: None,
            evidence: serde_json::json!({
                "reason": "unregistered_mac",
                "candidates": candidate_names,
                "registered_interface": "",
                "mac": first_mac,
                "macs": macs,
            }),
        });
    }

    // 冲突优先：重复 MAC、IP 已登记在其他网口，或同 IP 多 MAC 指向不同网口。
    if let Some(conflict) = decisions
        .iter()
        .find(|d| matches!(d.claim, MacClaim::Conflict))
    {
        let reason = if conflict.candidates.len() > 1 {
            "duplicate_mac"
        } else {
            "registered_elsewhere"
        };
        let registered = conflict
            .registered
            .as_ref()
            .map(|(_, name)| name.as_str())
            .unwrap_or_default();
        return Some(ClaimRow {
            ip: ip.to_string(),
            mac: first_mac.clone(),
            state: "conflict",
            device_interface_id: None,
            evidence: serde_json::json!({
                "reason": reason,
                "candidates": candidate_names,
                "registered_interface": registered,
                "mac": first_mac.clone(),
                "macs": macs,
            }),
        });
    }

    let mut bound_interface: Option<(Uuid, String)> = None;
    for decision in &decisions {
        let MacClaim::Bind { interface_id } = decision.claim else {
            continue;
        };
        let Some((id, name)) = decision
            .candidates
            .iter()
            .find(|(candidate_id, _)| *candidate_id == interface_id)
        else {
            continue;
        };
        if let Some((existing_id, _)) = &bound_interface
            && existing_id != id
        {
            return Some(ClaimRow {
                ip: ip.to_string(),
                mac: first_mac.clone(),
                state: "conflict",
                device_interface_id: None,
                evidence: serde_json::json!({
                    "reason": "multiple_macs",
                    "candidates": candidate_names,
                    "registered_interface": "",
                    "mac": first_mac.clone(),
                    "macs": macs,
                }),
            });
        }
        bound_interface = Some((*id, name.clone()));
    }

    let (interface_id, interface_name) = bound_interface?;
    let claim_source = if decisions.iter().any(|d| {
        d.registered
            .as_ref()
            .is_some_and(|(id, _)| *id == interface_id)
    }) {
        "ip_registered"
    } else {
        "mac_reverse"
    };
    Some(ClaimRow {
        ip: ip.to_string(),
        mac: first_mac.clone(),
        state: "bound",
        device_interface_id: Some(interface_id),
        evidence: serde_json::json!({
            "claim_source": claim_source,
            "interface": interface_name,
            "mac": first_mac.clone(),
        }),
    })
}

/// 认领事件详情：在绑定/冲突证据上补 IP（事件中心与通知共用）。
fn claim_event_detail(ip: &str, row: &ClaimRow) -> serde_json::Value {
    let mut detail = row.evidence.clone();
    if let Some(object) = detail.as_object_mut() {
        object.insert("ip".to_string(), serde_json::Value::String(ip.to_string()));
    }
    detail
}

/// MAC 优先认领落库（D3）：对本设备邻居观测逐条决策并 upsert
/// `mac_ip_bindings`（唯一键 device_id + ip_address）。
///
/// - 证据与事件只在绑定「新建或发生变化」时产出，稳态轮次零事件零计数；
/// - 全量拉取（`cleanup_stale = true`）时清理本轮未认领的绑定（解绑跟随
///   MAC 注销）；子网拉取为部分快照，跳过清理避免误删范围外绑定；
/// - 绑定为纯派生数据，不写 interface_ips、不改人工 IP 优先级。
async fn apply_mac_claims(
    tx: &mut sqlx::PgConnection,
    device_id: Uuid,
    cleanup_stale: bool,
) -> Result<MacClaimOutcome, sqlx::Error> {
    let observations: Vec<(String, String)> = sqlx::query_as(
        r"SELECT DISTINCT host(ip_address), mac_address
            FROM snmp_neighbor_entries
           WHERE device_id = $1
             AND NOT (ip_address <<= 'fe80::/10')
             AND NOT (ip_address <<= 'ff00::/8')
             AND NOT (ip_address <<= '169.254.0.0/16')
             AND NOT (ip_address <<= '224.0.0.0/4')",
    )
    .bind(device_id)
    .fetch_all(&mut *tx)
    .await?;

    if observations.is_empty() {
        if cleanup_stale {
            sqlx::query("DELETE FROM mac_ip_bindings WHERE device_id = $1")
                .bind(device_id)
                .execute(&mut *tx)
                .await?;
        }
        return Ok(MacClaimOutcome {
            bound_count: 0,
            conflict_count: 0,
            events: Vec::new(),
        });
    }

    // 网口 MAC 注册表（归一比对，剔分隔符/大小写差异）：归一 MAC → 网口列表
    let registry: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
        "SELECT id, mac_address, name FROM device_interfaces
          WHERE mac_address IS NOT NULL AND mac_address <> ''",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut mac_registry: HashMap<String, Vec<(Uuid, String)>> = HashMap::new();
    let mut iface_names: HashMap<Uuid, String> = HashMap::new();
    for (id, mac, name) in registry {
        let Some(mac) = mac else {
            continue;
        };
        iface_names.entry(id).or_insert_with(|| name.clone());
        mac_registry
            .entry(normalize_mac(&mac))
            .or_default()
            .push((id, name));
    }

    // IP 登记表：ip_address 全局唯一 → 登记网口 ID
    let registrations: Vec<(String, Uuid)> =
        sqlx::query_as("SELECT host(ip_address), device_interface_id FROM interface_ips")
            .fetch_all(&mut *tx)
            .await?;
    let registration_map: HashMap<String, Uuid> = registrations.into_iter().collect();

    // 存量绑定：ip → (绑定网口, 状态)，用于变更检测（决定是否产出事件）
    let existing: Vec<(String, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT host(ip_address), device_interface_id, state
           FROM mac_ip_bindings WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_all(&mut *tx)
    .await?;
    let existing_map: HashMap<String, (Option<Uuid>, String)> = existing
        .into_iter()
        .map(|(ip, iface, state)| (ip, (iface, state)))
        .collect();

    // 先按 IP 收集全部命中 MAC 的决策，再合并为每 IP 一行（绑定表唯一键
    // 为 device_id + ip_address），避免同 IP 多 MAC 造成重复 upsert。
    let mut decisions_by_ip: BTreeMap<String, Vec<ClaimDecision>> = BTreeMap::new();
    let mut observed_by_ip: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (ip, mac) in &observations {
        observed_by_ip
            .entry(ip.clone())
            .or_default()
            .push(mac.clone());
        let mac_key = normalize_mac(mac);
        let Some(candidates) = mac_registry.get(&mac_key) else {
            continue;
        };
        let registered = registration_map
            .get(ip)
            .and_then(|id| iface_names.get(id).cloned().map(|name| (*id, name)));
        let candidate_ids: Vec<Uuid> = candidates.iter().map(|(id, _)| *id).collect();
        let Some(claim) = decide_mac_claim(&candidate_ids, registered.as_ref().map(|(id, _)| *id))
        else {
            continue;
        };
        decisions_by_ip
            .entry(ip.clone())
            .or_default()
            .push(ClaimDecision {
                claim,
                candidates: candidates.clone(),
                registered,
            });
    }

    let mut rows: Vec<ClaimRow> = Vec::new();
    let mut events: Vec<ObsEvent> = Vec::new();
    let mut bound_count = 0usize;
    let mut conflict_count = 0usize;
    for (ip, decisions) in decisions_by_ip {
        let observed_macs = observed_by_ip.get(&ip).map(Vec::as_slice).unwrap_or(&[]);
        let Some(row) = merge_ip_claims(&ip, observed_macs, decisions) else {
            continue;
        };
        // 与存量绑定比对：状态/网口未变化时静默刷新，避免稳态轮次事件风暴
        let changed = match existing_map.get(&ip) {
            None => true,
            Some((old_iface, old_state)) => {
                old_state != row.state || *old_iface != row.device_interface_id
            }
        };
        if changed && row.state == "bound" {
            bound_count += 1;
            let interface_name = row
                .device_interface_id
                .and_then(|id| iface_names.get(&id).cloned())
                .unwrap_or_default();
            events.push(ObsEvent::new(
                SNMP_EVENT_MAC_IP_BOUND,
                Some(interface_name),
                foims_models::SNMP_SEVERITY_INFO,
                claim_event_detail(&ip, &row),
            ));
        } else if changed {
            conflict_count += 1;
            let registered_name = row
                .evidence
                .get("registered_interface")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let first_candidate = row
                .evidence
                .get("candidates")
                .and_then(serde_json::Value::as_array)
                .and_then(|names| names.first())
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let conflict_iface = if !registered_name.is_empty() {
                registered_name.to_string()
            } else {
                first_candidate.to_string()
            };
            events.push(ObsEvent::new(
                SNMP_EVENT_MAC_IP_CONFLICT,
                Some(conflict_iface),
                foims_models::SNMP_SEVERITY_WARNING,
                claim_event_detail(&ip, &row),
            ));
        }
        rows.push(row);
    }

    if !rows.is_empty() {
        let iface_ids: Vec<Option<Uuid>> = rows.iter().map(|r| r.device_interface_id).collect();
        let ips: Vec<&str> = rows.iter().map(|r| r.ip.as_str()).collect();
        let macs: Vec<&str> = rows.iter().map(|r| r.mac.as_str()).collect();
        let states: Vec<&str> = rows.iter().map(|r| r.state).collect();
        let evidences: Vec<&serde_json::Value> = rows.iter().map(|r| &r.evidence).collect();
        sqlx::query(
            r"INSERT INTO mac_ip_bindings (device_id, device_interface_id, ip_address, mac_address, state, evidence, updated_at)
               SELECT $1, iface, ip::inet, mac, state, evidence, NOW()
                 FROM unnest($2::uuid[], $3::text[], $4::text[], $5::text[], $6::jsonb[])
                 AS t(iface, ip, mac, state, evidence)
               ON CONFLICT (device_id, ip_address)
               DO UPDATE SET device_interface_id = EXCLUDED.device_interface_id,
                             mac_address = EXCLUDED.mac_address,
                             state = EXCLUDED.state,
                             evidence = EXCLUDED.evidence,
                             updated_at = NOW()",
        )
        .bind(device_id)
        .bind(&iface_ids)
        .bind(&ips)
        .bind(&macs)
        .bind(&states)
        .bind(&evidences)
        .execute(&mut *tx)
        .await?;
    }

    // 解绑清理：全量拉取时本轮未认领的绑定即失效（MAC 注销/IP 消失）；
    // 与邻居表清理同口径——观测为空时数组为空，NOT IN 恒真 → 全量清理
    if cleanup_stale {
        let claimed_ips: Vec<&str> = rows.iter().map(|r| r.ip.as_str()).collect();
        sqlx::query(
            r"DELETE FROM mac_ip_bindings
               WHERE device_id = $1
                 AND host(ip_address) NOT IN (SELECT unnest($2::text[]))",
        )
        .bind(device_id)
        .bind(&claimed_ips)
        .execute(&mut *tx)
        .await?;
    }

    Ok(MacClaimOutcome {
        bound_count,
        conflict_count,
        events,
    })
}

/// 认领事件落库（尽力而为旁路）：失败仅记日志，不影响同步结果返回。
async fn record_claim_events(pool: &sqlx::PgPool, device_id: Uuid, events: &[ObsEvent]) {
    if events.is_empty() {
        return;
    }
    if let Err(e) = record_events(pool, device_id, events).await {
        log_error!(
            "log.snmp.event_record_failed",
            device_id = device_id,
            error = e
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use foims_models::SNMP_SEVERITY_INFO;

    fn uuid(n: u64) -> Uuid {
        Uuid::from_u128(u128::from(n))
    }

    #[test]
    fn 认领_mac_未命中保持_ip_锚逻辑() {
        let decision = decide_mac_claim(&[], None);
        assert!(
            decision.is_none(),
            "MAC 未登记时不产认领，不干预现有 IP 锚逻辑"
        );
        let decision = decide_mac_claim(&[], Some(uuid(1)));
        assert!(decision.is_none());
    }

    #[test]
    fn 认领_唯一命中未登记_ip_绑定() {
        let decision = decide_mac_claim(&[uuid(1)], None);
        assert!(
            matches!(decision, Some(MacClaim::Bind { interface_id }) if interface_id == uuid(1)),
            "IP 未登记时按 MAC 反查自动归位"
        );
    }

    #[test]
    fn 认领_唯一命中且_ip_登记在同网口_绑定() {
        let decision = decide_mac_claim(&[uuid(1)], Some(uuid(1)));
        assert!(matches!(decision, Some(MacClaim::Bind { .. })));
    }

    #[test]
    fn 认领_命中网口与_ip_登记不一致_冲突且不抢占() {
        let decision = decide_mac_claim(&[uuid(1)], Some(uuid(2)));
        assert!(
            matches!(decision, Some(MacClaim::Conflict)),
            "人工 IP 登记优先，MAC 证据不得抢占"
        );
    }

    #[test]
    fn 认领_重复_mac_多网口_冲突() {
        let decision = decide_mac_claim(&[uuid(1), uuid(2)], None);
        assert!(matches!(decision, Some(MacClaim::Conflict)));
        let decision = decide_mac_claim(&[uuid(1), uuid(2)], Some(uuid(1)));
        assert!(matches!(decision, Some(MacClaim::Conflict)));
    }

    #[test]
    fn 认领_同_ip_多_mac_合并为单行且冲突优先() {
        let iface_a = uuid(1);
        let iface_b = uuid(2);
        let decisions = vec![
            ClaimDecision {
                claim: MacClaim::Bind {
                    interface_id: iface_a,
                },
                candidates: vec![(iface_a, "ge1/0/1".to_string())],
                registered: None,
            },
            ClaimDecision {
                claim: MacClaim::Bind {
                    interface_id: iface_b,
                },
                candidates: vec![(iface_b, "ge1/0/2".to_string())],
                registered: None,
            },
        ];
        let row = merge_ip_claims("10.0.0.8", &["AA:01".into(), "BB:02".into()], decisions)
            .expect("应产出单一认领结论");
        assert_eq!(row.ip, "10.0.0.8");
        assert_eq!(row.state, "conflict");
        assert_eq!(row.device_interface_id, None);
        assert_eq!(row.evidence["reason"], "multiple_macs");

        // 同一网口的多条 MAC（VIP/多宿主）可安全绑定为一行
        let decisions = vec![
            ClaimDecision {
                claim: MacClaim::Bind {
                    interface_id: iface_a,
                },
                candidates: vec![(iface_a, "ge1/0/1".to_string())],
                registered: None,
            },
            ClaimDecision {
                claim: MacClaim::Bind {
                    interface_id: iface_a,
                },
                candidates: vec![(iface_a, "ge1/0/1".to_string())],
                registered: None,
            },
        ];
        let row = merge_ip_claims("10.0.0.9", &["AA:01".into(), "AA:02".into()], decisions)
            .expect("应产出单一认领结论");
        assert_eq!(row.state, "bound");
        assert_eq!(row.device_interface_id, Some(iface_a));
    }

    #[test]
    fn 绑定事件_info_级别冲突_warning_级别() {
        let bound = ObsEvent::new(
            SNMP_EVENT_MAC_IP_BOUND,
            Some("ge1/0/1".to_string()),
            SNMP_SEVERITY_INFO,
            serde_json::json!({ "ip": "10.0.0.5", "mac": "AA:01" }),
        );
        assert_eq!(bound.event_type, "mac_ip_bound");
        assert_eq!(bound.severity, "info");
        let conflict = ObsEvent::new(
            SNMP_EVENT_MAC_IP_CONFLICT,
            Some("ge1/0/1".to_string()),
            foims_models::SNMP_SEVERITY_WARNING,
            serde_json::json!({ "ip": "10.0.0.5", "mac": "AA:01", "reason": "duplicate_mac" }),
        );
        assert_eq!(conflict.event_type, "mac_ip_conflict");
        assert_eq!(conflict.severity, "warning");
    }
}
