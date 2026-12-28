use super::*;
use convert::*;

/// 端口台账同步服务函数（手动路由与系统任务 `snmp_inventory_sync` 共用）：
/// 经 SNMP 采集端口与自身 IP 并落库，返回同步计数；设备不存在 404、
/// 未配管理地址或采集失败均返回错误。
///
/// 两语句同事务，先 UPDATE 后 INSERT：
/// 1. UPDATE 以本批 SNMP 采集值刷新已存在端口的二层属性
///    （port_type/status/speed/vlan_id，`COALESCE` 使采集缺失的字段
///    保留原值，避免无 VLAN 表设备上的手动配置被默认值覆盖）；
/// 2. INSERT 对不存在的新端口以 `(device_id, name)` 唯一约束
///    `ON CONFLICT DO NOTHING` 入库（单次往返），网卡按端口名前缀
///    自动生成板卡；同步来源接口一律不托管（`device_managed = false`，
///    不进设备模态框）。
///
/// UPDATE 先行保证 INSERT 的新行不会被同一事务再次更新。
pub async fn sync_ports_from_snmp_inner(
    pool: &sqlx::PgPool,
    device_id: Uuid,
) -> Result<PortSyncOutcome, AppError> {
    let generation = crate::device::sync::next_generation();
    let switch_data = sqlx::query_as::<_, DeviceForSnmp>(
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

    let ip_address = foims_common::db::device_probe_ip(pool, &device_id)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;

    let snmp_params = switch_data.to_snmp_params_async(&ip_address).await?;

    let ports = get_device_ports_via_snmp(&snmp_params).await.map_err(|e| {
        AppError::Snmp(msg("server.device.snmp.ports_fetch_failed").with("error", e))
    })?;
    // 自身地址表失败不阻断端口同步；失败地址族不做 snmp IP 清理，避免用
    // 不完整快照误删存量地址
    let self_ips = match get_device_ips_via_snmp(&snmp_params).await {
        Ok(ips) => ips,
        Err(error) => {
            foims_common::log_warn!(
                "log.device.snmp.ips_fetch_failed",
                device_id = device_id,
                error = error.message().log_string()
            );
            DeviceIps::default()
        }
    };

    let now = Utc::now();
    let mut outcome = PortSyncOutcome {
        ports_collected: ports.len(),
        ..PortSyncOutcome::default()
    };
    let mut mgmt_interface_id: Option<Uuid> = None;

    if !ports.is_empty() {
        let sync_guard = crate::device::sync::lock_fresh_sync(
            device_id,
            crate::device::sync::INTERFACE_SYNC_KIND,
            generation,
        )
        .await?;
        let mut tx = pool.begin().await?;
        // 同一事务稍后会写自身 IP；网络锁必须先于端口行锁与房间锁，
        // 与人工 IP/网段变更保持“网络→房间→设备”的统一顺序。
        crate::network::acquire_network_cidr_write_lock(&mut tx).await?;

        // 后续陈旧/重复端口 DELETE 前统一锁住本设备全部网口，与链路
        // 创建/改挂及人工删除共用端点锁，避免 NOT EXISTS 检查后插入链路。
        let interface_ids: Vec<Uuid> =
            sqlx::query_scalar("SELECT id FROM device_interfaces WHERE device_id = $1 ORDER BY id")
                .bind(device_id)
                .fetch_all(&mut *tx)
                .await?;
        crate::cable_link::lock_device_interface_rows(&mut tx, &interface_ids).await?;

        let mut rows: Vec<SyncPortRow> = ports.iter().map(build_sync_port).collect();
        dedupe_batch_macs(&mut rows);

        // 管理 IP 锚定：用探测 IP 找回真实管理口，纠正人工默认名（如 eth0 → GE0/1）
        match select_management_port(&ports, &self_ips.entries, &ip_address) {
            Some(mgmt_pos) => {
                let port = &ports[mgmt_pos];
                let row = &rows[mgmt_pos];
                if let Some(if_index) = port.if_index {
                    let manual: Option<(Uuid, String)> = sqlx::query_as(
                        r"SELECT di.id, di.name
                            FROM device_interfaces di
                            JOIN interface_ips i ON i.device_interface_id = di.id
                           WHERE di.device_id = $1 AND i.ip_address = CAST($2 AS INET)
                           ORDER BY i.created_at, i.id
                           LIMIT 1",
                    )
                    .bind(device_id)
                    .bind(&ip_address)
                    .fetch_optional(&mut *tx)
                    .await?;
                    match manual {
                        Some((manual_id, old_name)) => {
                            let canonical = canonical_management_name(port);
                            // 历史重复导入：先删除无连线、无 IP、非托管的同
                            // ifIndex/同名行，避免改名/改 if_index 时撞唯一索引；
                            // 有 IP 的重复行不删（interface_ips 外键级联会丢人工地址）
                            if let Some(canonical) = canonical.as_deref() {
                                sqlx::query(
                                    r"DELETE FROM device_interfaces d
                                       WHERE d.device_id = $1
                                         AND d.id <> $2
                                         AND d.device_managed = false
                                         AND (d.if_index = $3 OR d.name = $4)
                                         AND NOT EXISTS (
                                               SELECT 1 FROM cable_links c
                                                WHERE (c.a_endpoint_type = 'device_interface' AND c.a_endpoint_id = d.id)
                                                   OR (c.b_endpoint_type = 'device_interface' AND c.b_endpoint_id = d.id)
                                         )
                                         AND NOT EXISTS (
                                               SELECT 1 FROM interface_ips i
                                                WHERE i.device_interface_id = d.id
                                         )",
                                )
                                .bind(device_id)
                                .bind(manual_id)
                                .bind(if_index)
                                .bind(canonical)
                                .execute(&mut *tx)
                                .await?;
                            }

                            let rename_conflict: bool = sqlx::query_scalar(
                                r"SELECT EXISTS(
                                      SELECT 1 FROM device_interfaces
                                       WHERE device_id = $1 AND name = $2 AND id <> $3
                                  )",
                            )
                            .bind(device_id)
                            .bind(canonical.as_deref())
                            .bind(manual_id)
                            .fetch_one(&mut *tx)
                            .await?;
                            let new_name = if rename_conflict {
                                None
                            } else {
                                canonical.clone()
                            };
                            if rename_conflict && canonical.is_some() {
                                outcome.mgmt_rename_skipped = true;
                            }

                            let virtual_port = matches!(port.if_type, Some(24 | 53 | 131 | 136));
                            // 全局 MAC 唯一：已被其他接口占用则本轮不写 MAC（不抢占）
                            let mac = match row.mac.as_deref() {
                                Some(mac) => {
                                    let owner: Option<Uuid> = sqlx::query_scalar(
                                        r"SELECT id FROM device_interfaces
                                           WHERE translate(upper(mac_address), ':-. ', '') = $1
                                             AND ($2::uuid IS NULL OR id <> $2)
                                           LIMIT 1",
                                    )
                                    .bind(foims_common::net::normalize_mac(mac))
                                    .bind(manual_id)
                                    .fetch_optional(&mut *tx)
                                    .await?;
                                    owner.is_none().then(|| mac.to_string())
                                }
                                None => None,
                            };
                            let query = sqlx::query(
                                r"UPDATE device_interfaces
                                      SET name = COALESCE($2, name),
                                          if_index = $3,
                                          if_name = $4,
                                          if_alias = $5,
                                          if_type = $6,
                                          interface_role = CASE
                                              WHEN interface_role IN ('business', '') THEN 'management'
                                              ELSE interface_role
                                          END,
                                          mac_address = COALESCE(mac_address, $7),
                                          physical_type = CASE WHEN $8 THEN 'virtual' ELSE physical_type END,
                                          updated_at = $9
                                    WHERE id = $1",
                            )
                            .bind(manual_id)
                            .bind(new_name.as_deref())
                            .bind(if_index)
                            .bind(row.if_name.as_deref())
                            .bind(row.if_alias.as_deref())
                            .bind(row.if_type)
                            .bind(mac.as_deref())
                            .bind(virtual_port)
                            .bind(now);
                            // 管理口 if_index/MAC 冲突仅跳过本行，不回滚整次同步
                            match crate::device::sync::execute_row_isolated(&mut tx, query).await? {
                                Ok(_) => {
                                    // 名字实际变化才算纠正改名（重名跳过/原名相同不算）
                                    if new_name.as_deref().is_some_and(|n| n != old_name) {
                                        outcome.mgmt_renamed = true;
                                    }
                                    mgmt_interface_id = Some(manual_id);
                                }
                                Err(error) => {
                                    foims_common::log_warn!(
                                        "log.device.snmp.mgmt_port_save_failed",
                                        device_id = device_id,
                                        name = old_name,
                                        error = error.to_string()
                                    );
                                }
                            }
                        }
                        None => outcome.mgmt_ip_not_found = true,
                    }
                } else {
                    outcome.mgmt_ip_not_found = true;
                }
            }
            None => outcome.mgmt_ip_not_found = true,
        }

        // 逐端口 upsert：优先 if_index，首轮兜底 name；逐行 savepoint 隔离
        for row in &rows {
            let existing_id = if let Some(if_index) = row.if_index {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM device_interfaces WHERE device_id = $1 AND if_index = $2",
                )
                .bind(device_id)
                .bind(if_index)
                .fetch_optional(&mut *tx)
                .await?
            } else {
                None
            };
            let existing_id = match existing_id {
                Some(id) => Some(id),
                None => {
                    sqlx::query_scalar::<_, Uuid>(
                        "SELECT id FROM device_interfaces WHERE device_id = $1 AND name = $2",
                    )
                    .bind(device_id)
                    .bind(&row.name)
                    .fetch_optional(&mut *tx)
                    .await?
                }
            };

            // 全局 MAC 唯一：已被其他接口占用则本轮不写 MAC（不抢占）
            let mac = match row.mac.as_deref() {
                Some(mac) => {
                    let owner: Option<Uuid> = sqlx::query_scalar(
                        r"SELECT id FROM device_interfaces
                           WHERE translate(upper(mac_address), ':-. ', '') = $1
                             AND ($2::uuid IS NULL OR id <> $2)
                           LIMIT 1",
                    )
                    .bind(foims_common::net::normalize_mac(mac))
                    .bind(existing_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    owner.is_none().then(|| mac.to_string())
                }
                None => None,
            };
            let vlan_id = row.vlan_id.filter(|v| (1..=4094).contains(v));

            let query = if let Some(id) = existing_id {
                // physical_type 仅在「本轮 ifType 判虚拟」或「历史值为
                // other（未映射过）」时覆盖，人工设置的 rj45/sfp 等不被抢占；
                // last_change_at 缺测保留原值
                sqlx::query(
                    r"UPDATE device_interfaces
                          SET if_index = COALESCE($2, if_index),
                              if_name = COALESCE($3, if_name),
                              if_alias = COALESCE($4, if_alias),
                              if_type = COALESCE($5, if_type),
                              port_type = COALESCE($6, port_type),
                              status = COALESCE($7, status),
                              speed = COALESCE($8, speed),
                              vlan_id = COALESCE($9, vlan_id),
                              mac_address = COALESCE(mac_address, $10),
                              last_change_at = COALESCE($11, last_change_at),
                              physical_type = CASE WHEN $13 THEN 'virtual'
                                                   WHEN physical_type = 'other' THEN $12
                                                   ELSE physical_type END,
                              updated_at = $14
                        WHERE id = $1",
                )
                .bind(id)
                .bind(row.if_index)
                .bind(row.if_name.as_deref())
                .bind(row.if_alias.as_deref())
                .bind(row.if_type)
                .bind(row.port_type.as_deref())
                .bind(row.status.as_deref())
                .bind(row.speed.as_deref())
                .bind(vlan_id)
                .bind(mac.as_deref())
                .bind(row.last_change_at)
                .bind(map_physical_type(row.if_type, &row.name))
                .bind(matches!(row.if_type, Some(24 | 53 | 131 | 136)))
                .bind(now)
            } else {
                let nic_id =
                    get_or_create_auto_nic(&mut tx, device_id, port_group_prefix(&row.name))
                        .await?;
                let physical_type = map_physical_type(row.if_type, &row.name);
                sqlx::query(
                    r"INSERT INTO device_interfaces
                          (id, device_id, nic_id, name, if_index, if_name, if_alias, if_type,
                           physical_type, interface_role, mac_address, vlan_id, description,
                           port_type, status, speed, last_change_at, device_managed, sort_order,
                           created_at, updated_at)
                       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'business', $10, $11, $12,
                               $13, $14, $15, $16, false, 0, $17, $17)",
                )
                .bind(Uuid::new_v4())
                .bind(device_id)
                .bind(nic_id)
                .bind(&row.name)
                .bind(row.if_index)
                .bind(row.if_name.as_deref())
                .bind(row.if_alias.as_deref())
                .bind(row.if_type)
                .bind(physical_type)
                .bind(mac.as_deref())
                .bind(vlan_id)
                .bind(row.description.as_deref())
                .bind(row.port_type.as_deref().unwrap_or("access"))
                .bind(row.status.as_deref().unwrap_or("up"))
                .bind(row.speed.as_deref())
                .bind(row.last_change_at)
                .bind(now)
            };

            match crate::device::sync::execute_row_isolated(&mut tx, query).await? {
                Ok(affected) if affected > 0 => {
                    if existing_id.is_some() {
                        outcome.updated += 1;
                    } else {
                        outcome.saved += 1;
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    outcome.port_failures += 1;
                    foims_common::log_warn!(
                        "log.device.snmp.port_save_failed",
                        device_id = device_id,
                        name = row.name,
                        error = error.to_string()
                    );
                }
            }
        }

        // 自身接口 IP：按 if_index 关联端口，source='snmp' 入库。
        // 观测到的可用地址全部进入保护集合（无论能否落库），只有 walk
        // 成功地址族的完整快照才执行清理
        let if_map: HashMap<i32, Uuid> = sqlx::query_as::<_, (i32, Uuid)>(
            "SELECT if_index, id FROM device_interfaces WHERE device_id = $1 AND if_index IS NOT NULL",
        )
        .bind(device_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
        let mut observed_v4: Vec<String> = Vec::new();
        let mut observed_v6: Vec<String> = Vec::new();
        for entry in &self_ips.entries {
            let Some((ip, version)) = usable_self_ip(&entry.ip_address) else {
                continue;
            };
            if version == 4 {
                observed_v4.push(ip.clone());
            } else {
                observed_v6.push(ip.clone());
            }
            let Some(interface_id) = if_map.get(&entry.if_index).copied() else {
                continue;
            };
            let Some(subnet_id) = resolve_interface_subnet(&mut tx, device_id, &ip).await? else {
                outcome.ips_skipped_no_subnet += 1;
                continue;
            };
            let query = sqlx::query(
                r"INSERT INTO interface_ips
                      (id, device_interface_id, subnet_id, ip_address, ip_version, status,
                       source, last_seen, created_at, updated_at)
                   VALUES ($1, $2, $3, CAST($4 AS INET), $5, 'active', 'snmp', $6, $6, $6)
                   ON CONFLICT (ip_address) DO UPDATE
                      SET device_interface_id = EXCLUDED.device_interface_id,
                          subnet_id = EXCLUDED.subnet_id,
                          ip_version = EXCLUDED.ip_version,
                          last_seen = EXCLUDED.last_seen,
                          status = 'active',
                          updated_at = EXCLUDED.updated_at
                    WHERE interface_ips.device_interface_id = EXCLUDED.device_interface_id
                       OR (interface_ips.source = 'snmp'
                           AND EXISTS (
                                 SELECT 1
                                   FROM device_interfaces old_di
                                   JOIN device_interfaces new_di
                                     ON new_di.id = EXCLUDED.device_interface_id
                                  WHERE old_di.id = interface_ips.device_interface_id
                                    AND old_di.device_id = new_di.device_id
                           ))",
            )
            .bind(Uuid::new_v4())
            .bind(interface_id)
            .bind(subnet_id)
            .bind(&ip)
            .bind(version)
            .bind(now);
            match crate::device::sync::execute_row_isolated(&mut tx, query).await? {
                Ok(affected) if affected > 0 => {
                    outcome.ips_saved += 1;
                }
                Ok(_) => outcome.ips_conflict += 1,
                Err(error) => {
                    foims_common::log_warn!(
                        "log.device.snmp.ip_save_failed",
                        device_id = device_id,
                        ip = ip,
                        error = error.to_string()
                    );
                }
            }
        }
        // 清理仅对本轮 walk 成功的地址族执行（空快照同样视为可信结果）；
        // 单族失败时保留该族存量地址，避免不完整快照误删
        for (collected, ip_version, observed) in [
            (self_ips.v4_collected, 4i16, &observed_v4),
            (self_ips.v6_collected, 6i16, &observed_v6),
        ] {
            if !collected {
                continue;
            }
            sqlx::query(
                r"DELETE FROM interface_ips i
                   USING device_interfaces di
                   WHERE i.device_interface_id = di.id
                     AND di.device_id = $1
                     AND i.source = 'snmp'
                     AND i.ip_version = $2
                     AND NOT (host(i.ip_address) = ANY($3::text[]))",
            )
            .bind(device_id)
            .bind(ip_version)
            .bind(observed)
            .execute(&mut *tx)
            .await?;
        }

        // 陈旧端口清理：仅删除 SNMP 创建、无连线、无 IP、非实时监控、
        // 本轮未再出现的端口（有 IP 的行由本轮 IP 快照决定去留，
        // 不经端口 DELETE 级联丢失人工地址）
        let observed_if_indexes: Vec<i32> = rows.iter().filter_map(|row| row.if_index).collect();
        if !observed_if_indexes.is_empty() {
            outcome.removed = sqlx::query(
                r"DELETE FROM device_interfaces d
                   WHERE d.device_id = $1
                     AND d.device_managed = false
                     AND d.monitored = false
                     AND d.if_index IS NOT NULL
                     AND NOT (d.if_index = ANY($2))
                     AND ($3::uuid IS NULL OR d.id <> $3)
                     AND NOT EXISTS (
                           SELECT 1 FROM cable_links c
                            WHERE (c.a_endpoint_type = 'device_interface' AND c.a_endpoint_id = d.id)
                               OR (c.b_endpoint_type = 'device_interface' AND c.b_endpoint_id = d.id)
                     )
                     AND NOT EXISTS (
                           SELECT 1 FROM interface_ips i
                            WHERE i.device_interface_id = d.id
                     )",
            )
            .bind(device_id)
            .bind(&observed_if_indexes)
            .bind(mgmt_interface_id)
            .execute(&mut *tx)
            .await?
            .rows_affected() as usize;
        }

        // 管理 IP 可能因本轮锚定而迁移：提交前刷新 SNMP 来源主机行 ip
        crate::device::host_monitor::sync_snmp_host_ip(&mut tx, device_id).await?;

        tx.commit().await?;
        crate::device::sync::mark_sync_applied(
            device_id,
            crate::device::sync::INTERFACE_SYNC_KIND,
            generation,
        );
        drop(sync_guard);
    }

    Ok(outcome)
}

/// POST /api/resources/devices/{id}/interfaces/sync-snmp：从 SNMP 同步设备端口。
/// 复用 [`sync_ports_from_snmp_inner`] 完成采集与落库，此处仅组装响应：
/// 回读接口清单并按计数生成结果消息。
pub async fn sync_ports_from_snmp<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let outcome = sync_ports_from_snmp_inner(&state.pool()?.get_conn(), device_id).await?;

    let interfaces = sqlx::query_as::<_, DeviceInterface>(
        "SELECT * FROM device_interfaces WHERE device_id = $1 ORDER BY name",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if outcome.ports_collected == 0 {
        msg("server.device.interface.snmp_no_ports")
    } else if outcome.port_failures > 0 {
        msg("server.device.interface.sync_partial")
            .with("saved", outcome.saved)
            .with("updated", outcome.updated)
            .with("failed", outcome.port_failures)
    } else {
        msg("server.device.interface.sync_saved")
            .with("saved", outcome.saved)
            .with("updated", outcome.updated)
    };

    let result = PortSyncResult {
        interfaces,
        saved: outcome.saved,
        updated: outcome.updated,
        removed: outcome.removed,
        ips_saved: outcome.ips_saved,
        ips_conflict: outcome.ips_conflict,
        ips_skipped_no_subnet: outcome.ips_skipped_no_subnet,
        mgmt_renamed: outcome.mgmt_renamed,
        mgmt_rename_skipped: outcome.mgmt_rename_skipped,
        mgmt_ip_not_found: outcome.mgmt_ip_not_found,
    };
    Ok(foims_common::ok_json(result, message))
}
