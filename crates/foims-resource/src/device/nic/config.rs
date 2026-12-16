use super::*;

/// 应用网卡配置：差量同步设备模态框托管的网口（device_managed=TRUE），
/// 保留端口模态框/SNMP 生成的端口（device_managed=FALSE）及其网卡；
/// 清理不再被任何网口引用的网卡。cards 为空属于非法请求，直接拒绝，
/// 由调用方提交真实的网卡配置，不提供硬编码默认网卡/网口。
/// 提交的网口名与幸存非托管网口重名
/// （或请求内网卡间重名）时返回冲突错误。
///
/// 差量口径：请求携带 `id` 的网卡/网口原地更新（id、created_at 与
/// 二层运行属性保持不变，IP 的 status/last_seen 也不因保存而重置），
/// 未出现的托管网口删除；被删网口上的物理布线（cable_links）随之清理。
/// MAC 统一归一为 `AA:BB:CC:DD:EE:FF` 后落库，并做全局唯一校验。
pub async fn apply_network_config(
    tx: &mut PgConnection,
    device_id: Uuid,
    room_id: Uuid,
    cards: &[NetworkCardSyncItem],
    now: DateTime<Utc>,
) -> Result<(), AppError> {
    validate_cards_not_empty(cards)?;
    // 设备更新可能已先锁空间父级；网络咨询锁必须在那些父级锁之前获取。
    // 同事务重入安全，此处统一覆盖直接调用网卡保存的创建路径。
    crate::network::acquire_network_cidr_write_lock(tx).await?;
    crate::helpers::lock_device_room_for_ip_write(tx, device_id, room_id).await?;

    // 幸存的非托管网口（SNMP/端口模态框来源）与本次提交的托管网口共用
    // (device_id, name) 唯一约束：预检重名返回精确错误，避免 INSERT 撞
    // 唯一约束后整个设备保存以通用冲突回滚
    let surviving_names: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT name FROM device_interfaces WHERE device_id = $1 AND NOT device_managed",
    )
    .bind(device_id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let mut seen_names: HashSet<&str> = HashSet::new();
    for card in cards {
        for port in &card.ports {
            if !seen_names.insert(port.name.as_str()) || surviving_names.contains(&port.name) {
                return Err(AppError::Conflict(msg(
                    "server.device.interface.name_exists",
                )));
            }
        }
    }

    // 现存托管网口 id 与请求保留的 port.id 求差集，只删除真正被移除的网口：
    // 删除网口会级联清空其 interface_ips，重建时必须把 IP 的 status/
    // last_seen/created_at/id 全部重置（生命周期语义丢失），故保留网口原地
    // 更新，IP 另按地址做差量同步。
    let managed_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM device_interfaces WHERE device_id = $1 AND device_managed",
    )
    .bind(device_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut kept_ids: HashSet<Uuid> = HashSet::new();
    for port in cards.iter().flat_map(|card| card.ports.iter()) {
        // 同一 port.id 重复提交会让后一段的 IP 差量基准为空、重复插入，直接拒绝
        if let Some(id) = port.id
            && !kept_ids.insert(id)
        {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "port_id"),
            ));
        }
    }
    // 保留的 port.id 必须属于本设备的托管网口（防跨设备改挂）
    if let Some(foreign) = kept_ids.iter().find(|id| !managed_ids.contains(id)) {
        return Err(AppError::Validation(
            msg("server.device.nic.port_not_owned").with("port_id", foreign),
        ));
    }
    let removed_ids: Vec<Uuid> = managed_ids
        .iter()
        .filter(|id| !kept_ids.contains(id))
        .copied()
        .collect();
    if !removed_ids.is_empty() {
        // 按 UUID 顺序锁定待删网口后再清链路，关闭清理与链路改挂之间的窗口。
        crate::cable_link::lock_device_interface_rows(&mut *tx, &removed_ids).await?;
        // cable_links 无外键、由防删触发器守护：先清引用再删网口
        sqlx::query(
            r"DELETE FROM cable_links
             WHERE (a_endpoint_type = 'device_interface' AND a_endpoint_id = ANY($1))
                OR (b_endpoint_type = 'device_interface' AND b_endpoint_id = ANY($1))",
        )
        .bind(&removed_ids)
        .execute(&mut *tx)
        .await?;
        // 网口删除后其 IP 由外键级联清理（被移除网口不再有 IP 宿主）
        sqlx::query("DELETE FROM device_interfaces WHERE id = ANY($1)")
            .bind(&removed_ids)
            .execute(&mut *tx)
            .await?;
    }
    // 先清理已无任何网口的网卡；端口迁移到新网卡后还需在末尾再清理一次，
    // 否则旧网卡会在本轮 UPDATE 后变成孤儿。
    crate::device::sync::delete_orphan_nics(&mut *tx, device_id, None).await?;
    // 记录首轮清理后仍存在的旧网卡：末尾只二次清理这些 id，避免误删本轮
    // 用户显式提交但暂无端口的新网卡。
    let existing_nic_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM device_nics WHERE device_id = $1")
            .bind(device_id)
            .fetch_all(&mut *tx)
            .await?;

    // 保留网口的现有 IP 快照（按网口分组）：差量同步以地址为键，命中者
    // 仅更新子网归属，status/last_seen/created_at/id 保持原值。
    let kept_ids_vec: Vec<Uuid> = kept_ids.iter().copied().collect();
    let existing_ip_rows: Vec<(Uuid, Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT id, device_interface_id, host(ip_address), subnet_id FROM interface_ips
         WHERE device_interface_id = ANY($1)",
    )
    .bind(&kept_ids_vec)
    .fetch_all(&mut *tx)
    .await?;
    let mut existing_ips: HashMap<Uuid, Vec<(Uuid, String, Uuid)>> = HashMap::new();
    for (ip_id, port_id, ip_addr, subnet_id) in existing_ip_rows {
        existing_ips
            .entry(port_id)
            .or_default()
            .push((ip_id, ip_addr, subnet_id));
    }

    // 请求内 MAC 去重（归一后比对）：同一物理 MAC 不得在一次提交中占两个网口，
    // 与库内唯一索引同口径前置拦截
    let mut seen_macs: HashSet<String> = HashSet::new();

    for (card_idx, card) in cards.iter().enumerate() {
        card.validate()?;
        let card_id = card.id.unwrap_or_else(Uuid::new_v4);
        let card_type = card.card_type.as_deref().unwrap_or("pcie");
        validate_card_type(card_type)?;

        // 保留的网卡仍被网口引用，不能删后重建，改为原地 upsert；
        // 提交的 card.id 必须属于本设备（防跨设备改挂）
        if card.id.is_some() {
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM device_nics WHERE id = $1 AND device_id = $2)",
            )
            .bind(card_id)
            .bind(device_id)
            .fetch_one(&mut *tx)
            .await?;
            if !owned {
                return Err(AppError::Validation(
                    msg("server.device.nic.card_not_owned").with("card_id", card_id),
                ));
            }
        }

        sqlx::query(
            r"INSERT INTO device_nics (id, device_id, name, card_type, description, sort_order, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (id) DO UPDATE SET
                 name = EXCLUDED.name,
                 card_type = EXCLUDED.card_type,
                 description = EXCLUDED.description,
                 sort_order = EXCLUDED.sort_order,
                 updated_at = EXCLUDED.updated_at",
        )
        .bind(card_id)
        .bind(device_id)
        .bind(&card.name)
        .bind(card_type)
        .bind(&card.description)
        .bind(card_idx as i32)
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            // id/name 冲突（UNIQUE(device_id, name) / 主键）映射为 409，
            // 避免并发同步或重复提交时以 500 暴露内部错误
            if let sqlx::Error::Database(ref db_err) = e
                && db_err.is_unique_violation()
            {
                return AppError::Conflict(msg("server.db.conflict"));
            }
            AppError::from(e)
        })?;

        for (port_idx, port) in card.ports.iter().enumerate() {
            port.validate()?;
            // VLAN id 合法范围 1..=4094（模型未约束数值范围，handler 兜底）
            if let Some(vlan_id) = port.vlan_id
                && !(1..=4094).contains(&vlan_id)
            {
                return Err(AppError::Validation(
                    msg("server.common.invalid_param").with("param", "vlan_id"),
                ));
            }
            let port_id = port.id.unwrap_or_else(Uuid::new_v4);
            let physical_type = port.physical_type.as_deref().unwrap_or("rj45");
            validate_physical_type(physical_type)?;
            let interface_role = port.interface_role.as_deref().unwrap_or("business");
            validate_interface_role(interface_role)?;
            let mac_address = crate::helpers::normalize_mac_input(port.mac_address.as_deref())?;
            if let Some(mac) = mac_address.as_deref() {
                if !seen_macs.insert(foims_common::net::normalize_mac(mac)) {
                    return Err(AppError::Conflict(
                        msg("server.device.interface.mac_exists").with("mac", mac),
                    ));
                }
                crate::helpers::ensure_mac_available(&mut *tx, mac, Some(port_id)).await?;
            }

            if kept_ids.contains(&port_id) {
                // 保留网口原地更新：id/created_at 与二层运行属性（port_type、
                // status、speed、native_vlan_id）由端口模态框与 SNMP 维护，不在此覆盖
                sqlx::query(
                    r"UPDATE device_interfaces SET
                         nic_id = $1, name = $2, physical_type = $3, interface_role = $4,
                         mac_address = $5, vlan_id = $6, description = $7, sort_order = $8,
                         device_managed = TRUE, updated_at = $9
                       WHERE id = $10",
                )
                .bind(card_id)
                .bind(&port.name)
                .bind(physical_type)
                .bind(interface_role)
                .bind(&mac_address)
                .bind(port.vlan_id)
                .bind(&port.description)
                .bind(port_idx as i32)
                .bind(now)
                .bind(port_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    crate::device::sync::interface_unique_conflict(&e, mac_address.as_deref())
                        .unwrap_or_else(|| AppError::from(e))
                })?;
            } else {
                // 新网口：二层属性无存量可继承，用默认值
                sqlx::query(
                    r"INSERT INTO device_interfaces (id, device_id, nic_id, name, physical_type, interface_role, mac_address, vlan_id, description, sort_order, port_type, status, speed, native_vlan_id, device_managed, created_at, updated_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'access', 'up', NULL, NULL, TRUE, $11, $12)",
                )
                .bind(port_id)
                .bind(device_id)
                .bind(card_id)
                .bind(&port.name)
                .bind(physical_type)
                .bind(interface_role)
                .bind(&mac_address)
                .bind(port.vlan_id)
                .bind(&port.description)
                .bind(port_idx as i32)
                .bind(now)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    crate::device::sync::interface_unique_conflict(&e, mac_address.as_deref())
                        .unwrap_or_else(|| AppError::from(e))
                })?;
            }

            // 本网口的存量 IP 基准（按地址差量）：命中者沿用原行（保留
            // status/last_seen/created_at/id），未命中者删除，新地址插入
            let mut port_existing: Vec<(Uuid, String, Uuid)> =
                existing_ips.remove(&port_id).unwrap_or_default();
            let mut seen_ips: HashSet<String> = HashSet::new();

            for ip in &port.ips {
                ip.validate()?;
                let ip_text = ip.ip_address.trim().to_string();
                let ip_key = foims_common::net::parse_inet(&ip_text)
                    .map(|addr| addr.to_string())
                    .unwrap_or_else(|| ip_text.clone());
                if !seen_ips.insert(ip_key) {
                    return Err(AppError::Conflict(
                        msg("server.ip.already_exists").with("ip", &ip_text),
                    ));
                }

                let subnet_id: Uuid = match ip.subnet_id {
                    Some(nid) => {
                        // 显式指定：子网必须绑定在设备所在房间，且地址必须落在
                        // 该子网同族 CIDR 内（否则 IP 与子网自相矛盾）
                        crate::helpers::validate_network_in_room(&mut *tx, room_id, Some(nid))
                            .await?;
                        crate::helpers::validate_ip_in_subnet(&mut *tx, nid, &ip_text).await?;
                        nid
                    }
                    // 未指定时按房间绑定网段探测；IP 必须归属子网
                    //（interface_ips.subnet_id NOT NULL），探测不中直接报错回滚
                    None => crate::helpers::auto_subnet_in_room(&mut *tx, room_id, &ip_text)
                        .await?
                        .ok_or_else(|| {
                            AppError::Validation(
                                msg("server.ip.network_required").with("ip", &ip_text),
                            )
                        })?,
                };

                if let Some(idx) = port_existing
                    .iter()
                    .position(|(_, addr, _)| crate::helpers::same_ip(addr, &ip_text))
                {
                    let (ip_id, _, current_subnet) = port_existing.remove(idx);
                    if current_subnet != subnet_id {
                        sqlx::query(
                            "UPDATE interface_ips SET subnet_id = $1, updated_at = $2 WHERE id = $3",
                        )
                        .bind(subnet_id)
                        .bind(now)
                        .bind(ip_id)
                        .execute(&mut *tx)
                        .await?;
                    }
                    continue;
                }

                // 新地址：全局唯一预检（并发窗口由 ip_address 唯一索引兜底）
                let occupied: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM interface_ips WHERE ip_address = CAST($1 AS INET)",
                )
                .bind(&ip_text)
                .fetch_optional(&mut *tx)
                .await?;
                if occupied.is_some() {
                    return Err(AppError::Conflict(
                        msg("server.ip.already_exists").with("ip", &ip_text),
                    ));
                }

                let ip_version = detect_ip_version(&ip_text)?;
                sqlx::query(
                    "INSERT INTO interface_ips (id, device_interface_id, subnet_id, ip_address, ip_version, status, last_seen, created_at, updated_at)
                     VALUES ($1, $2, $3, CAST($4 AS INET), $5, $6, $7, $8, $9)",
                )
                .bind(Uuid::new_v4())
                .bind(port_id)
                .bind(subnet_id)
                .bind(&ip_text)
                .bind(ip_version)
                .bind("active")
                .bind(now)
                .bind(now)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    // 与其他并发路径（单条创建/自动分配/导入）之间的判重窗口
                    // 由 interface_ips.ip_address 唯一索引兜底，映射为 409
                    if let sqlx::Error::Database(ref db_err) = e
                        && db_err.is_unique_violation()
                    {
                        return AppError::Conflict(
                            msg("server.ip.already_exists").with("ip", &ip_text),
                        );
                    }
                    AppError::from(e)
                })?;
            }

            // 表单中已移除的地址：直接删除（不做跨网口保留）
            for (ip_id, _, _) in port_existing {
                sqlx::query("DELETE FROM interface_ips WHERE id = $1")
                    .bind(ip_id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }

    // 保留网口可能刚从旧网卡迁走，再次清理迁移后失去全部引用的旧网卡
    crate::device::sync::delete_orphan_nics(&mut *tx, device_id, Some(&existing_nic_ids)).await?;

    // 管理地址可能随本次差量同步改变：同事务刷新设备在主机监控（SNMP
    // 来源）中的 ip，轮询侧不再回写该字段
    crate::device::host_monitor::sync_snmp_host_ip(tx, device_id).await?;

    Ok(())
}
