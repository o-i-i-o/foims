use super::*;

// LLDP/CDP 链路候选

/// LLDP/CDP 链路候选行（JOIN 设备名，供拓扑页发现候选面板展示）
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct TopologyLinkCandidate {
    pub id: Uuid,
    /// lldp | cdp
    pub discovery_source: String,
    pub device_id: Uuid,
    pub device_name: Option<String>,
    pub local_port: String,
    pub local_interface_id: Option<Uuid>,
    pub peer_device_id: Option<Uuid>,
    pub peer_device_name: Option<String>,
    pub peer_chassis_id: String,
    pub peer_port_id: Option<String>,
    /// high（LLDP 双向命中）| medium（单侧 LLDP/CDP 解析到设备）| low（对端不可解析）
    pub confidence: String,
    /// pending | accepted | rejected
    pub status: String,
    /// 生成证据（chassis/port/双向命中标记等）
    pub evidence: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// 候选生成结果
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct LinkCandidateGenerateResult {
    pub generated: usize,
    /// 本轮未再观测到而清理的 pending 候选数
    pub removed: usize,
}

/// 候选生成器的 LLDP 输入行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct LldpObsRow {
    pub device_id: Uuid,
    pub local_port: String,
    pub chassis_id: Option<String>,
    pub port_id: Option<String>,
}

/// 候选生成器的 CDP 输入行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct CdpObsRow {
    pub device_id: Uuid,
    pub local_port: String,
    pub neighbor_device: Option<String>,
    pub neighbor_port: Option<String>,
}

/// 候选生成器的接口台账行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct IfaceRow {
    pub id: Uuid,
    pub device_id: Uuid,
    pub name: String,
    pub if_name: Option<String>,
    pub mac_address: Option<String>,
}

/// 候选生成器的设备行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct DeviceRow {
    pub id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
}

/// 候选草稿（生成器输出，落库前中间态）
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LinkCandidateDraft {
    pub source: &'static str,
    pub device_id: Uuid,
    pub local_port: String,
    pub local_interface_id: Option<Uuid>,
    pub peer_device_id: Option<Uuid>,
    pub peer_chassis_id: String,
    pub peer_port_id: Option<String>,
    pub confidence: &'static str,
    pub evidence: serde_json::Value,
}

/// 接口台账端口名归一键：name 与 if_name 都参与匹配。
fn iface_port_key(port: &str) -> String {
    port.trim().to_lowercase()
}

/// 从全部接口行构建：MAC → 设备、(设备, 端口名) → 接口 两张索引。
fn build_iface_indexes(
    ifaces: &[IfaceRow],
) -> (HashMap<String, Uuid>, HashMap<(Uuid, String), Uuid>) {
    let mut mac_to_device: HashMap<String, Uuid> = HashMap::new();
    let mut iface_by_port: HashMap<(Uuid, String), Uuid> = HashMap::new();
    for iface in ifaces {
        if let Some(mac) = &iface.mac_address {
            // 空/非法 MAC 不参与设备识别
            if valid_mac(mac) {
                mac_to_device
                    .entry(normalize_mac(mac))
                    .or_insert(iface.device_id);
            }
        }
        iface_by_port
            .entry((iface.device_id, iface_port_key(&iface.name)))
            .or_insert(iface.id);
        if let Some(if_name) = &iface.if_name {
            iface_by_port
                .entry((iface.device_id, iface_port_key(if_name)))
                .or_insert(iface.id);
        }
    }
    (mac_to_device, iface_by_port)
}

/// 设备名/主机名 → 设备索引（文本归一：trim + 小写）。
fn build_device_name_index(devices: &[DeviceRow]) -> HashMap<String, Uuid> {
    let mut index = HashMap::new();
    for device in devices {
        index
            .entry(device.name.trim().to_lowercase())
            .or_insert(device.id);
        if let Some(hostname) = &device.hostname {
            index
                .entry(hostname.trim().to_lowercase())
                .or_insert(device.id);
        }
    }
    index
}

/// LLDP/CDP 观测 → 链路候选草稿（纯函数，可单测）。
///
/// 置信度口径：
/// - LLDP 双向命中（A→B 与 B→A 互指且端口对应）= high；
/// - LLDP 单侧 / CDP 解析到设备（chassis MAC 命中接口台账 / 邻居名
///   命中设备名或主机名）= medium；
/// - 对端不可解析（chassis 非 MAC 或邻居名未命中台账）= low。
///
/// 同一连接键（设备、本地接口、来源、对端标识、对端端口）保留置信度
/// 最高的草稿。
pub(crate) fn generate_link_candidates(
    lldp: &[LldpObsRow],
    cdp: &[CdpObsRow],
    ifaces: &[IfaceRow],
    devices: &[DeviceRow],
) -> Vec<LinkCandidateDraft> {
    let (mac_to_device, iface_by_port) = build_iface_indexes(ifaces);
    let name_to_device = build_device_name_index(devices);

    let local_iface_of = |device_id: Uuid, port: &str| -> Option<Uuid> {
        iface_by_port
            .get(&(device_id, iface_port_key(port)))
            .copied()
    };
    // LLDP chassis MAC → 对端设备（非 MAC 形态的 chassis 不做设备识别）
    let peer_device_by_chassis = |chassis: Option<&String>| -> Option<Uuid> {
        chassis
            .filter(|c| valid_mac(c))
            .map(|c| normalize_mac(c))
            .and_then(|mac| mac_to_device.get(&mac).copied())
    };

    let mut drafts: HashMap<(Uuid, Uuid, &'static str, String, String), LinkCandidateDraft> =
        HashMap::new();
    let nil_iface = Uuid::nil();

    let mut push = |draft: LinkCandidateDraft| {
        let key = (
            draft.device_id,
            draft.local_interface_id.unwrap_or(nil_iface),
            draft.source,
            draft.peer_chassis_id.trim().to_lowercase(),
            draft.peer_port_id.clone().unwrap_or_default(),
        );
        // 高置信度优先保留（high > medium > low）；空位直接拥有草稿，
        // 已存在时仅在置信度更高时替换，避免每条观测都先克隆一份。
        let rank = |c: &str| match c {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        };
        match drafts.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(draft);
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if rank(draft.confidence) < rank(entry.get().confidence) {
                    entry.insert(draft);
                }
            }
        }
    };

    // LLDP：chassis MAC 命中接口台账识别对端；port_id 匹配对端接口名
    for row in lldp {
        let peer_device = peer_device_by_chassis(row.chassis_id.as_ref());
        let local_iface = local_iface_of(row.device_id, &row.local_port);
        let peer_iface = peer_device
            .zip(row.port_id.as_ref())
            .and_then(|(peer, port)| local_iface_of(peer, port));
        // 双向命中：对端设备也有一条 LLDP 指回本设备，且其对端本地
        // 接口即本端解析出的 peer 接口
        let bidirectional = match (peer_device, peer_iface) {
            (Some(peer), Some(peer_iface)) => lldp.iter().any(|reverse| {
                reverse.device_id == peer
                    && peer_device_by_chassis(reverse.chassis_id.as_ref()) == Some(row.device_id)
                    && local_iface_of(reverse.device_id, &reverse.local_port) == Some(peer_iface)
            }),
            _ => false,
        };
        let confidence = if bidirectional {
            "high"
        } else if peer_device.is_some() {
            "medium"
        } else {
            "low"
        };
        push(LinkCandidateDraft {
            source: "lldp",
            device_id: row.device_id,
            local_port: row.local_port.clone(),
            local_interface_id: local_iface,
            peer_device_id: peer_device,
            peer_chassis_id: row.chassis_id.clone().unwrap_or_default(),
            peer_port_id: row.port_id.clone(),
            confidence,
            evidence: json!({
                "chassis_id": row.chassis_id,
                "local_port": row.local_port,
                "peer_port": row.port_id,
                "bidirectional": bidirectional,
            }),
        });
    }

    // CDP：邻居设备名/主机名文本匹配识别对端
    for row in cdp {
        let peer_device = row.neighbor_device.as_ref().and_then(|name| {
            name_to_device
                .get(name.trim().to_lowercase().as_str())
                .copied()
        });
        let local_iface = local_iface_of(row.device_id, &row.local_port);
        let confidence = if peer_device.is_some() {
            "medium"
        } else {
            "low"
        };
        push(LinkCandidateDraft {
            source: "cdp",
            device_id: row.device_id,
            local_port: row.local_port.clone(),
            local_interface_id: local_iface,
            peer_device_id: peer_device,
            peer_chassis_id: row.neighbor_device.clone().unwrap_or_default(),
            peer_port_id: row.neighbor_port.clone(),
            confidence,
            evidence: json!({
                "neighbor_device": row.neighbor_device,
                "local_port": row.local_port,
                "peer_port": row.neighbor_port,
            }),
        });
    }

    drafts.into_values().collect()
}

/// 从 device_lldps/device_cdps/device_interfaces/devices 生成候选并落库：
/// 已有候选按幂等键更新证据与置信度（status 不回退），消失的 pending
/// 候选清理（快照口径）；accepted/rejected 保留。
///
/// 台账同步（lldp/cdp 段）后调用，也可经 API 手动触发。
pub async fn refresh_link_candidates(
    pool: &PgPool,
) -> Result<LinkCandidateGenerateResult, VisualizationError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7_342_819_506_118_247)")
        .execute(&mut *tx)
        .await?;

    let lldp: Vec<LldpObsRow> = sqlx::query_as(
        "SELECT device_id, local_port, neighbor_chassis_id AS chassis_id, neighbor_port_id AS port_id
           FROM device_lldps",
    )
    .fetch_all(&mut *tx)
    .await?;
    let cdp: Vec<CdpObsRow> = sqlx::query_as(
        "SELECT device_id, local_port, neighbor_device_id AS neighbor_device, neighbor_port
           FROM device_cdps",
    )
    .fetch_all(&mut *tx)
    .await?;
    let ifaces: Vec<IfaceRow> =
        sqlx::query_as("SELECT id, device_id, name, if_name, mac_address FROM device_interfaces")
            .fetch_all(&mut *tx)
            .await?;
    let devices: Vec<DeviceRow> = sqlx::query_as("SELECT id, name, hostname FROM devices")
        .fetch_all(&mut *tx)
        .await?;

    let drafts = generate_link_candidates(&lldp, &cdp, &ifaces, &devices);

    // HTTP 手动生成与定时任务可能同时刷新；事务级咨询锁覆盖读取、
    // 快照清理与幂等键 UPSERT，等待者取得锁后读取最新观测。
    // 调度器的任务 advisory lock 仍保留，用于避免同一任务重复执行。
    let mut generated = 0usize;
    for draft in &drafts {
        // 幂等键与唯一索引 uq_topology_link_candidates_key 表达式一致；
        // 先 UPDATE 后 INSERT 避免 ON CONFLICT 表达式推断的版本差异
        let updated = sqlx::query(
            "UPDATE topology_link_candidates
                SET local_port = $3, peer_device_id = $4, confidence = $5,
                    evidence = $6, updated_at = NOW()
              WHERE device_id = $1
                AND discovery_source = $2
                AND COALESCE(local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid)
                    = COALESCE($7, '00000000-0000-0000-0000-000000000000'::uuid)
                AND peer_chassis_id = $8
                AND COALESCE(peer_port_id, '') = COALESCE($9, '')",
        )
        .bind(draft.device_id)
        .bind(draft.source)
        .bind(&draft.local_port)
        .bind(draft.peer_device_id)
        .bind(draft.confidence)
        .bind(&draft.evidence)
        .bind(draft.local_interface_id)
        .bind(&draft.peer_chassis_id)
        .bind(&draft.peer_port_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if updated == 0 {
            sqlx::query(
                "INSERT INTO topology_link_candidates
                    (device_id, discovery_source, local_port, local_interface_id, peer_device_id, peer_chassis_id, peer_port_id, confidence, evidence)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(draft.device_id)
            .bind(draft.source)
            .bind(&draft.local_port)
            .bind(draft.local_interface_id)
            .bind(draft.peer_device_id)
            .bind(&draft.peer_chassis_id)
            .bind(&draft.peer_port_id)
            .bind(draft.confidence)
            .bind(&draft.evidence)
            .execute(&mut *tx)
            .await?;
            generated += 1;
        }
    }

    // 清理本轮未再观测到的 pending 候选（快照口径）；已决候选保留
    let removed: i64 = sqlx::query_scalar(
        "WITH dead AS (
            DELETE FROM topology_link_candidates
             WHERE status = 'pending'
               AND NOT EXISTS (
                   SELECT 1
                     FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::text[])
                     AS t(device_id, local_interface_id, source, chassis, peer_port)
                    WHERE t.device_id = topology_link_candidates.device_id
                      AND t.source = topology_link_candidates.discovery_source
                      AND COALESCE(t.local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid)
                          = COALESCE(topology_link_candidates.local_interface_id,
                                     '00000000-0000-0000-0000-000000000000'::uuid)
                      AND t.chassis = topology_link_candidates.peer_chassis_id
                      AND COALESCE(t.peer_port, '') = COALESCE(topology_link_candidates.peer_port_id, '')
               )
           RETURNING 1
         ) SELECT COUNT(*) FROM dead",
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.device_id)
            .collect::<Vec<_>>(),
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.local_interface_id)
            .collect::<Vec<_>>(),
    )
    .bind(drafts.iter().map(|d| d.source).collect::<Vec<_>>())
    .bind(
        drafts
            .iter()
            .map(|d| d.peer_chassis_id.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.peer_port_id.as_deref())
            .collect::<Vec<_>>(),
    )
    .fetch_one(&mut *tx)
    .await?;
    let removed = usize::try_from(removed).unwrap_or(0);

    tx.commit().await?;

    Ok(LinkCandidateGenerateResult { generated, removed })
}

/// GET /api/resources/topology/link-candidates?status=pending
pub async fn get_link_candidates(
    pool: &PgPool,
    status: Option<String>,
) -> Result<Response, VisualizationError> {
    // status 白名单校验：非法值 400（不静默回退全量）
    if let Some(status) = &status
        && !matches!(status.as_str(), "pending" | "accepted" | "rejected")
    {
        return Err(foims_common::AppError::Validation(msg(
            "server.visualization.candidate_status_invalid",
        )));
    }

    let rows: Vec<TopologyLinkCandidate> = sqlx::query_as::<_, TopologyLinkCandidate>(
        r"SELECT c.id, c.discovery_source, c.device_id, d.name AS device_name,
                  c.local_port, c.local_interface_id, c.peer_device_id,
                  pd.name AS peer_device_name, c.peer_chassis_id, c.peer_port_id,
                  c.confidence, c.status, c.evidence, c.created_at, c.updated_at
             FROM topology_link_candidates c
             JOIN devices d ON d.id = c.device_id
             LEFT JOIN devices pd ON pd.id = c.peer_device_id
            WHERE ($1::text IS NULL OR c.status = $1)
            ORDER BY CASE c.confidence WHEN 'high' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END,
                     c.updated_at DESC",
    )
    .bind(status)
    .fetch_all(pool)
    .await?;

    Ok(ok_json(rows, "server.visualization.candidates_fetched"))
}

/// POST /api/resources/topology/link-candidates/{id}/accept：pending 候选
/// 写入 cable_links（device_interface ↔ device_interface，端点按 UUID
/// 规范化排序满足 chk_cable_links_canonical），连线已存在时直接标记接受；
/// 任一端点接口未解析 400。
pub async fn accept_link_candidate(
    pool: &PgPool,
    id: Uuid,
) -> Result<Response, VisualizationError> {
    let mut tx = pool.begin().await?;

    let candidate: (Option<Uuid>, Option<Uuid>, Option<String>, String) = sqlx::query_as(
        "SELECT local_interface_id, peer_device_id, peer_port_id, status
           FROM topology_link_candidates WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        foims_common::AppError::NotFound(msg("server.visualization.candidate_not_found"))
    })?;

    let (local_interface_id, peer_device_id, peer_port_id, status) = candidate;
    if status != "pending" {
        return Err(foims_common::AppError::Validation(msg(
            "server.visualization.candidate_not_pending",
        )));
    }

    // 建线前置条件：本端接口与对端设备均已在生成阶段解析；
    // 对端接口按 peer_port_id 匹配其 name/if_name（name 精确命中优先）
    let local = local_interface_id.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;
    let peer_device = peer_device_id.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;
    let peer: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM device_interfaces
          WHERE device_id = $1 AND (name = $2 OR if_name = $2)
          ORDER BY CASE WHEN name = $2 THEN 0 ELSE 1 END LIMIT 1",
    )
    .bind(peer_device)
    .bind(&peer_port_id)
    .fetch_optional(&mut *tx)
    .await?;
    let peer = peer.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;

    // chk_no_self_link 与 chk_cable_links_canonical 由端点排序规避：
    // device_interface 同型端点按 UUID 小端为 A
    let (a_endpoint_id, b_endpoint_id) = if local < peer {
        (local, peer)
    } else {
        (peer, local)
    };
    let mut endpoints = [
        ("device_interface", a_endpoint_id),
        ("device_interface", b_endpoint_id),
    ];
    foims_common::db::lock_cable_link_endpoints(&mut tx, &mut endpoints).await?;
    // 已有同端点连线（uq_cable_links_endpoint_pair）时容忍重复接受
    sqlx::query(
        "INSERT INTO cable_links (a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id, link_type)
         VALUES ('device_interface', $1, 'device_interface', $2, 'ethernet')
         ON CONFLICT (a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id) DO NOTHING",
    )
    .bind(a_endpoint_id)
    .bind(b_endpoint_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE topology_link_candidates SET status = 'accepted', updated_at = NOW() WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(ok_json(
        json!({ "id": id, "status": "accepted" }),
        "server.visualization.candidate_accepted",
    ))
}

/// POST /api/resources/topology/link-candidates/{id}/reject：pending 候选
/// 标记拒绝（不再出现在待处理面板；证据保留）。
pub async fn reject_link_candidate(
    pool: &PgPool,
    id: Uuid,
) -> Result<Response, VisualizationError> {
    let updated = sqlx::query(
        "UPDATE topology_link_candidates SET status = 'rejected', updated_at = NOW()
          WHERE id = $1 AND status = 'pending'",
    )
    .bind(id)
    .execute(pool)
    .await?
    .rows_affected();

    if updated == 0 {
        return Err(foims_common::AppError::NotFound(msg(
            "server.visualization.candidate_not_found",
        )));
    }

    Ok(ok_json(
        json!({ "id": id, "status": "rejected" }),
        "server.visualization.candidate_rejected",
    ))
}
