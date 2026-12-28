//! 必需表清单；条目与 `schema/tables/` 的建表范围保持同步。

/// 必需表清单（与 `schema/tables/mod.rs` 的建表范围一致）。
#[must_use]
pub fn get_required_tables() -> Vec<&'static str> {
    vec![
        // 用户与系统
        "users",
        "password_history",
        "system_configs",
        // 子网
        "network_regions",
        "network_cidrs",
        "room_networks",
        // 组织与模板
        "org_templates",
        "organizations",
        "employees",
        "device_templates",
        // 空间
        "rooms",
        "cabinets",
        "positions",
        "workstations",
        "element_layouts",
        // 设备
        "devices",
        "device_nics",
        "device_interfaces",
        "snmp_neighbor_entries",
        "snmp_fdb_entries",
        "mac_ip_bindings",
        "device_lldps",
        "device_stp_bridge",
        "device_stp_ports",
        "device_interface_quality",
        "device_snmp_status",
        "device_snmp_poll_daily",
        "snmp_events",
        "snmp_unknown_devices",
        "device_entities",
        "device_sensors",
        "device_vlans",
        "device_cdps",
        "device_lags",
        "device_poe_ports",
        "device_poe_budget",
        "net_outlets",
        "patch_panels",
        // 链路与 IP
        "cable_links",
        "interface_ips",
        // 拓扑
        "topology_nodes",
        "topology_connections",
        "topology_connection_members",
        "topology_link_candidates",
        // 日志/令牌/通知/任务/布局
        "operation_logs",
        "task_logs",
        "login_logs",
        "revoked_tokens",
        "notifications",
        "scheduled_tasks",
        "workstation_layouts",
        "cabinet_layouts",
        // 主机采集 Agent
        "monitored_hosts",
        "host_metrics_history",
        "host_alert_episodes",
        "agent_report_frames",
    ]
}
