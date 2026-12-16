use super::*;

/// MAC 优先认领单轮结果：绑定/冲突计数 + 待落库事件（事务提交后旁路写入）。
pub(super) struct MacClaimOutcome {
    pub(super) bound_count: usize,
    pub(super) conflict_count: usize,
    pub(super) events: Vec<ObsEvent>,
}

/// MAC 优先认领决策结果（纯函数产出，落库由调用方完成）。
pub(super) enum MacClaim {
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
pub(super) fn decide_mac_claim(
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
pub(super) struct ClaimRow {
    pub(super) ip: String,
    pub(super) mac: String,
    pub(super) state: &'static str,
    pub(super) device_interface_id: Option<Uuid>,
    pub(super) evidence: serde_json::Value,
}

/// 单条观测的认领决策：MAC、结果与证据所需上下文。
pub(super) struct ClaimDecision {
    pub(super) claim: MacClaim,
    pub(super) candidates: Vec<(Uuid, String)>,
    pub(super) registered: Option<(Uuid, String)>,
}

/// 同一 IP 的多条 MAC 观测按 IP 汇总（mac 去重后传入）：
///
/// `snmp_neighbor_entries` 的唯一键是 `(device, ip, mac)`，合法保留同 IP
/// 多 MAC；而 `mac_ip_bindings` 唯一键是 `(device, ip)`。若逐 MAC 产出
/// 决策，同一 IP 会在 unnest 批量 INSERT 中出现多次，触发
/// `ON CONFLICT DO UPDATE command cannot affect row a second time`。
/// 因此这里每个 IP 只产出一个结论：任一冲突即 conflict（不猜测归属），
/// 全部绑定且指向同一网口才 bound，指向不同网口同样视为冲突。
pub(super) fn merge_ip_claims(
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
                "mac": &first_mac,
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
                    "mac": &first_mac,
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
            "mac": &first_mac,
        }),
    })
}

/// 认领事件详情：在绑定/冲突证据上补 IP（事件中心与通知共用）。
pub(super) fn claim_event_detail(ip: &str, row: &ClaimRow) -> serde_json::Value {
    let mut detail = row.evidence.clone();
    if let Some(object) = detail.as_object_mut() {
        object.insert("ip".to_string(), serde_json::Value::String(ip.to_string()));
    }
    detail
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
