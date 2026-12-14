//! 跨表索引创建。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let indexes = [
        "CREATE INDEX IF NOT EXISTS idx_network_cidrs_region ON network_cidrs(network_region_id)",
        "CREATE INDEX IF NOT EXISTS idx_room_networks_room_id ON room_networks(room_id)",
        "CREATE INDEX IF NOT EXISTS idx_room_networks_subnet_id ON room_networks(subnet_id)",
        "CREATE INDEX IF NOT EXISTS idx_cabinet_layouts_cabinet_id ON cabinet_layouts(cabinet_id)",
        "CREATE INDEX IF NOT EXISTS idx_cabinets_room_id ON cabinets(room_id)",
        "CREATE INDEX IF NOT EXISTS idx_positions_cabinet_id ON positions(cabinet_id)",
        "CREATE INDEX IF NOT EXISTS idx_workstations_room_id ON workstations(room_id)",
        "CREATE INDEX IF NOT EXISTS idx_device_interfaces_device_id ON device_interfaces(device_id)",
        // 端口稳定键：SNMP 同步以 (device_id, if_index) 幂等；手工/历史行
        //（if_index 为空）不参与唯一性
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_device_interfaces_if_index ON device_interfaces(device_id, if_index) WHERE if_index IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_device_interfaces_name ON device_interfaces(device_id, name)",
        // MAC 唯一：一物理网卡只允许一个网口。按归一表达式建唯一索引，
        // 消除大小写/分隔符差异（与 foims_common::net::normalize_mac 同口径），
        // 空白 MAC 不参与唯一性（未录入不等于已占用）
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_device_interfaces_mac_key ON device_interfaces(translate(upper(mac_address), ':-. ', '')) WHERE mac_address IS NOT NULL AND translate(upper(mac_address), ':-. ', '') <> ''",
        "CREATE INDEX IF NOT EXISTS idx_device_interfaces_nic_id ON device_interfaces(nic_id) WHERE nic_id IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS idx_device_interfaces_device_managed ON device_interfaces(device_managed) WHERE device_managed",
        // 实时采集端口唯一：同一设备最多一个 monitored 行，避免多端口流量叠加
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_device_interfaces_monitored ON device_interfaces(device_id) WHERE monitored",
        "CREATE INDEX IF NOT EXISTS idx_device_nics_device_id ON device_nics(device_id)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_device_id ON snmp_neighbor_entries(device_id)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_device_time ON snmp_neighbor_entries(device_id, updated_at DESC, id DESC)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_ip_address ON snmp_neighbor_entries(ip_address)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_mac_address ON snmp_neighbor_entries(mac_address)",
        // 邻居本机学习口反查：端口抽屉按接口 ID 查该口学习到的邻居 MAC
        "CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_local_interface ON snmp_neighbor_entries(device_id, local_interface_id)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_if ON snmp_fdb_entries(device_id, if_index)",
        "CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_mac ON snmp_fdb_entries(device_id, mac_address)",
        // MAC 认领绑定按网口反查（唯一键 uq_mac_ip_bindings_device_ip 在表约束内）
        "CREATE INDEX IF NOT EXISTS idx_mac_ip_bindings_interface ON mac_ip_bindings(device_interface_id)",
        "CREATE INDEX IF NOT EXISTS idx_device_lldps_device_id ON device_lldps(device_id)",
        "CREATE INDEX IF NOT EXISTS idx_device_stp_ports_device_id ON device_stp_ports(device_id)",
        "CREATE INDEX IF NOT EXISTS idx_device_interface_quality_device_id ON device_interface_quality(device_id)",
        "CREATE INDEX IF NOT EXISTS idx_device_snmp_poll_daily_day ON device_snmp_poll_daily(day)",
        "CREATE INDEX IF NOT EXISTS idx_interface_ips_device_interface_id ON interface_ips(device_interface_id)",
        "CREATE INDEX IF NOT EXISTS idx_interface_ips_subnet_id ON interface_ips(subnet_id)",
        "CREATE INDEX IF NOT EXISTS idx_interface_ips_interface_source ON interface_ips(device_interface_id, source)",
        "CREATE INDEX IF NOT EXISTS idx_cable_links_a ON cable_links(a_endpoint_type, a_endpoint_id)",
        "CREATE INDEX IF NOT EXISTS idx_cable_links_b ON cable_links(b_endpoint_type, b_endpoint_id)",
        "CREATE INDEX IF NOT EXISTS idx_cable_links_link_type ON cable_links(link_type)",
        "CREATE INDEX IF NOT EXISTS idx_operation_logs_user_id ON operation_logs(user_id)",
        "CREATE INDEX IF NOT EXISTS idx_operation_logs_created_at ON operation_logs(created_at)",
        "CREATE INDEX IF NOT EXISTS idx_task_logs_start_time ON task_logs(start_time DESC)",
        "CREATE INDEX IF NOT EXISTS idx_task_logs_name_start_time ON task_logs(task_name, start_time DESC)",
        "CREATE INDEX IF NOT EXISTS idx_login_logs_username ON login_logs(username)",
        "CREATE INDEX IF NOT EXISTS idx_login_logs_created_at ON login_logs(created_at)",
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_revoked_tokens_token_hash ON revoked_tokens(token_hash)",
        "CREATE INDEX IF NOT EXISTS idx_revoked_tokens_expiry ON revoked_tokens(expiry)",
        "CREATE INDEX IF NOT EXISTS idx_notifications_user_id ON notifications(user_id)",
        "CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due ON scheduled_tasks(next_run_at) WHERE enabled = true",
        "CREATE INDEX IF NOT EXISTS idx_rooms_org_id ON rooms(org_id)",
        "CREATE INDEX IF NOT EXISTS idx_net_outlets_room_id ON net_outlets(room_id)",
        "CREATE INDEX IF NOT EXISTS idx_patch_panels_cabinet_id ON patch_panels(cabinet_id)",
        "CREATE INDEX IF NOT EXISTS idx_devices_workstation_id ON devices(workstation_id)",
        "CREATE INDEX IF NOT EXISTS idx_devices_position_id ON devices(position_id)",
        "CREATE INDEX IF NOT EXISTS idx_devices_device_type ON devices(device_type)",
    ];

    for idx in &indexes {
        if let Err(e) = sqlx::query(*idx).execute(pool).await {
            foims_common::log_warn!("log.init.index_create_failed", error = e);
        }
    }

    Ok(())
}
