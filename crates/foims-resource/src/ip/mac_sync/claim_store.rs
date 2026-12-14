use super::*;
use claims::*;

/// MAC 优先认领落库（D3）：对本设备邻居观测逐条决策并 upsert
/// `mac_ip_bindings`（唯一键 device_id + ip_address）。
///
/// - 证据与事件只在绑定「新建或发生变化」时产出，稳态轮次零事件零计数；
/// - [`ObservationScope::AllSubnets`] 时清理本轮未认领的绑定（解绑跟随
///   MAC 注销）；子网拉取为部分快照，跳过清理避免误删范围外绑定；
/// - 绑定为纯派生数据，不写 interface_ips、不改人工 IP 优先级。
pub(super) async fn apply_mac_claims(
    tx: &mut sqlx::PgConnection,
    device_id: Uuid,
    scope: ObservationScope,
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
        if scope.clears_unclaimed_bindings() {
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
    if scope.clears_unclaimed_bindings() {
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
pub(super) async fn record_claim_events(pool: &sqlx::PgPool, device_id: Uuid, events: &[ObsEvent]) {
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
