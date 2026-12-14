//! 数据库结构校验。
//!
//! 提供「必需表存在性」与「必需列完整性」两组校验，用于初始化
//! 向导与启动自检。清单必须与 `schema/tables/` 实际创建的结构保持
//! 同步：新增表/列时需同步补充本模块（本项目无迁移框架，见
//! AGENTS.md）。

use std::collections::HashMap;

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
    ]
}

/// 必需列清单：`表名 → 必需列`。
///
/// 仅列出业务代码强依赖的列；表名/列名拼入 information_schema 查询，
/// 值均来自本内部常量，无注入风险。
#[must_use]
pub fn get_table_columns() -> HashMap<&'static str, Vec<&'static str>> {
    let mut columns: HashMap<&'static str, Vec<&'static str>> = HashMap::new();

    columns.insert(
        "users",
        vec![
            "id",
            "username",
            "password_hash",
            "email",
            "phone",
            "role",
            "enabled",
            "auth_provider",
            "reset_token",
            "reset_token_expiry",
            "two_factor_secret",
            "two_factor_enabled",
            "two_factor_verified",
            "two_factor_email_code",
            "two_factor_email_code_expiry",
            "tokens_invalidated_at",
            "password_changed_at",
            "password_expiry_days",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "password_history",
        vec!["id", "user_id", "password_hash", "created_at"],
    );
    columns.insert(
        "network_regions",
        vec![
            "id",
            "name",
            "description",
            "ipv4_cidrs",
            "ipv6_cidrs",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "network_cidrs",
        vec![
            "id",
            "name",
            "network_region_id",
            "ipv4_cidr",
            "ipv6_cidr",
            "ipv4_gateway",
            "ipv6_gateway",
            "ipv4_dns",
            "ipv6_dns",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "rooms",
        vec![
            "id",
            "name",
            "room_type",
            "org_id",
            "total_power_watts",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "room_networks",
        vec!["id", "room_id", "subnet_id", "created_at", "updated_at"],
    );
    columns.insert(
        "cabinets",
        vec![
            "id",
            "name",
            "room_id",
            "capacity",
            "total_power_watts",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "workstations",
        vec![
            "id",
            "name",
            "room_id",
            "manager_employee_id",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "employees",
        vec![
            "id",
            "org_id",
            "name",
            "gender",
            "phone",
            "email",
            "hire_date",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "positions",
        vec![
            "id",
            "name",
            "cabinet_id",
            "start_u",
            "end_u",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "org_templates",
        vec![
            "id",
            "name",
            "levels",
            "icons",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "organizations",
        vec![
            "id",
            "name",
            "type_path",
            "parent_id",
            "template_id",
            "level_index",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_templates",
        vec![
            "id",
            "name",
            "device_type",
            "brand",
            "model",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "devices",
        vec![
            "id",
            "name",
            "hostname",
            "device_type",
            "brand",
            "model",
            "serial_number",
            "workstation_id",
            "position_id",
            "room_id",
            "template_id",
            "seller",
            "snmp_version",
            "snmp_community",
            "snmp_username",
            "snmp_auth_protocol",
            "snmp_auth_password",
            "snmp_priv_protocol",
            "snmp_priv_password",
            "snmp_port",
            "ipmi_username",
            "ipmi_password",
            "ipmi_port",
            "ipmi_auth_algo",
            "power_watts",
            "description",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_nics",
        vec![
            "id",
            "device_id",
            "name",
            "card_type",
            "description",
            "sort_order",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "net_outlets",
        vec!["id", "name", "room_id", "created_at", "updated_at"],
    );
    columns.insert(
        "patch_panels",
        vec!["id", "name", "cabinet_id", "created_at", "updated_at"],
    );
    columns.insert(
        "device_interfaces",
        vec![
            "id",
            "device_id",
            "nic_id",
            "name",
            "if_index",
            "if_name",
            "if_alias",
            "if_type",
            "physical_type",
            "interface_role",
            "mac_address",
            "vlan_id",
            "description",
            "sort_order",
            "port_type",
            "status",
            "speed",
            "native_vlan_id",
            "device_managed",
            "monitored",
            "last_change_at",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "snmp_neighbor_entries",
        vec![
            "id",
            "device_id",
            "ip_address",
            "mac_address",
            "interface",
            "vlan_id",
            "local_if_index",
            "local_interface_id",
            "local_source",
            "local_port_count",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "snmp_fdb_entries",
        vec![
            "id",
            "device_id",
            "mac_address",
            "vlan_id",
            "bridge_port",
            "if_index",
            "fdb_status",
            "first_seen",
            "last_seen",
        ],
    );
    columns.insert(
        "mac_ip_bindings",
        vec![
            "id",
            "device_id",
            "device_interface_id",
            "ip_address",
            "mac_address",
            "state",
            "evidence",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_lldps",
        vec![
            "id",
            "device_id",
            "local_port",
            "rem_index",
            "neighbor_chassis_id",
            "neighbor_port_id",
            "neighbor_port_desc",
            "neighbor_sys_name",
            "neighbor_sys_desc",
            "neighbor_mgmt_address",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_stp_bridge",
        vec![
            "device_id",
            "bridge_priority",
            "designated_root",
            "root_cost",
            "root_port",
            "top_changes",
            "time_since_top_change_secs",
            "collected_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_stp_ports",
        vec![
            "id",
            "device_id",
            "if_index",
            "bridge_port",
            "state",
            "enable",
            "path_cost",
            "designated_root",
            "designated_bridge",
            "designated_port",
            "forward_transitions",
            "collected_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_interface_quality",
        vec![
            "id",
            "device_id",
            "if_index",
            "duplex_status",
            "alignment_errors",
            "fcs_errors",
            "single_collisions",
            "multiple_collisions",
            "late_collisions",
            "excessive_collisions",
            "carrier_sense_errors",
            "frame_too_longs",
            "internal_mac_rx_errors",
            "symbol_errors",
            "errors_delta",
            "collisions_delta",
            "prev_collected_at",
            "collected_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_snmp_status",
        vec![
            "device_id",
            "last_poll_at",
            "last_success_at",
            "last_error",
            "consecutive_failures",
            "rtt_ms",
            "time_offset_secs",
            "poll_enabled",
            "collect_flags",
            "updated_at",
        ],
    );
    columns.insert(
        "device_snmp_poll_daily",
        vec!["device_id", "day", "planned", "success", "updated_at"],
    );
    // event_type 为 VARCHAR 存值，值域由代码常量约束（与既有枚举列口径一致）；
    // severity 另由建表 SQL 的 CHECK（info|warning|critical）兜底
    columns.insert(
        "snmp_events",
        vec![
            "id",
            "device_id",
            "event_type",
            "interface",
            "severity",
            "detail",
            "occurred_at",
            "created_at",
        ],
    );
    // 未知设备登记表：evidence_key 为稳定聚合键（objectID 优先、否则归一化
    // sysDescr），sys_object_id/sys_descr 默认空串规避 NULL 在 UNIQUE 下语义问题
    columns.insert(
        "snmp_unknown_devices",
        vec![
            "id",
            "evidence_key",
            "sys_object_id",
            "sys_descr",
            "first_seen",
            "last_seen",
            "hit_count",
            "ignored",
            "ignored_at",
            "last_device_id",
        ],
    );
    columns.insert(
        "device_entities",
        vec![
            "id",
            "device_id",
            "ent_index",
            "ent_class",
            "name",
            "descr",
            "model_name",
            "serial_num",
            "mfg_name",
            "hw_rev",
            "fw_rev",
            "sw_rev",
            "is_fru",
            "parent_index",
            "interface_ifindexes",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_sensors",
        vec![
            "id",
            "device_id",
            "ent_index",
            "sensor_type",
            "sensor_scale",
            "sensor_precision",
            "sensor_value",
            "sensor_status",
            "name",
            "sensor_unit",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_vlans",
        vec![
            "id",
            "device_id",
            "vlan_id",
            "name",
            "member_ports",
            "untagged_ports",
            "member_names",
            "current_member_ports",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_cdps",
        vec![
            "id",
            "device_id",
            "local_port",
            "neighbor_device_id",
            "neighbor_port",
            "neighbor_address",
            "neighbor_platform",
            "native_vlan",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_lags",
        vec![
            "id",
            "device_id",
            "agg_ifindex",
            "agg_name",
            "member_ifindexes",
            "member_names",
            "lacp_state",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_poe_ports",
        vec![
            "id",
            "device_id",
            "if_index",
            "if_name",
            "admin_status",
            "detection_status",
            "power_class",
            "measured_power_w",
            "power_priority",
            "power_pairs",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "device_poe_budget",
        vec![
            "device_id",
            "capacity_watts",
            "consumed_watts",
            "updated_at",
        ],
    );
    columns.insert(
        "cable_links",
        vec![
            "id",
            "a_endpoint_type",
            "a_endpoint_id",
            "b_endpoint_type",
            "b_endpoint_id",
            "link_type",
            "cable_label",
            "length_m",
            "tested",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "interface_ips",
        vec![
            "id",
            "device_interface_id",
            "subnet_id",
            "ip_address",
            "ip_version",
            "status",
            "source",
            "last_seen",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "topology_nodes",
        vec![
            "id",
            "device_id",
            "x",
            "y",
            "width",
            "height",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "topology_connections",
        vec![
            "id",
            "source_device_id",
            "target_device_id",
            "source_device_port_id",
            "target_device_port_id",
            "label",
            "auto_discovered",
            "connection_type",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "topology_connection_members",
        vec![
            "id",
            "connection_id",
            "device_id",
            "device_port_id",
            "side",
            "created_at",
        ],
    );
    columns.insert(
        "topology_link_candidates",
        vec![
            "id",
            "discovery_source",
            "device_id",
            "local_port",
            "local_interface_id",
            "peer_device_id",
            "peer_chassis_id",
            "peer_port_id",
            "confidence",
            "status",
            "evidence",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "operation_logs",
        vec![
            "id",
            "user_id",
            "action",
            "resource_type",
            "resource_id",
            "details",
            "success",
            "ip_address",
            "created_at",
        ],
    );
    columns.insert(
        "task_logs",
        vec![
            "id",
            "task_name",
            "status",
            "details",
            "start_time",
            "end_time",
            "duration",
        ],
    );
    columns.insert(
        "login_logs",
        vec![
            "id",
            "username",
            "ip_address",
            "user_agent",
            "success",
            "error_message",
            "created_at",
        ],
    );
    columns.insert(
        "revoked_tokens",
        vec!["id", "token_hash", "user_id", "revoked_at", "expiry"],
    );
    columns.insert(
        "notifications",
        vec![
            "id",
            "user_id",
            "title",
            "content",
            "notification_type",
            "read",
            "created_at",
        ],
    );
    columns.insert(
        "system_configs",
        vec![
            "id",
            "config_type",
            "key",
            "value",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "scheduled_tasks",
        vec![
            "id",
            "name",
            "task_type",
            "cron_expression",
            "enabled",
            "is_system",
            "config",
            "last_run_at",
            "next_run_at",
            "last_result",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "element_layouts",
        vec![
            "id",
            "room_id",
            "element_type",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "workstation_layouts",
        vec![
            "id",
            "workstation_id",
            "room_id",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "cabinet_layouts",
        vec![
            "id",
            "cabinet_id",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "monitored_hosts",
        vec![
            "id",
            "machine_id",
            "source",
            "device_id",
            "label",
            "status",
            "hostname",
            "ip",
            "os",
            "kernel",
            "arch",
            "agent_version",
            "cpu_usage",
            "mem_usage_pct",
            "disk_usage_pct",
            "max_temp",
            "uptime_secs",
            "raw_metrics",
            "first_seen",
            "last_seen",
            "created_at",
        ],
    );
    columns.insert(
        "host_metrics_history",
        vec!["id", "agent_id", "collected_at", "granularity", "metrics"],
    );
    columns.insert(
        "host_alert_episodes",
        vec![
            "host_id",
            "metric",
            "status",
            "started_at",
            "opened_at",
            "resolved_at",
            "last_exceed_at",
            "last_notified_at",
            "last_value",
            "threshold",
            "exceed_count",
            "notify_ids",
            "updated_at",
        ],
    );

    columns
}

/// 检查全部必需表是否已创建（含必需视图与必需约束性索引）。
pub async fn check_required_tables_exist(pool: &sqlx::PgPool) -> bool {
    for table in get_required_tables() {
        // 表名为服务端常量清单值，经参数绑定传入
        let Ok(exists) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        else {
            return false;
        };

        if !exists {
            return false;
        }
    }

    // 必需索引缺失，或唯一索引退化为普通索引（如按旧版 DDL 建的库）时，
    // 同样视为结构不完整并触发 create_tables 幂等补建。普通索引只校验存在。
    let definition_markers = get_required_index_definition_markers();
    for (index, table, expected_unique) in get_required_indexes() {
        // 索引名/表名为服务端常量清单值，经参数绑定传入。同时读取规范化
        // 索引定义，供同名但表达式过期的索引做关键片段校验。
        let actual_index = sqlx::query_as::<_, (bool, String)>(
            "SELECT x.indisunique, pg_get_indexdef(x.indexrelid) FROM pg_indexes i \
             JOIN pg_index x ON x.indexrelid = to_regclass(format('public.%I', i.indexname)) \
             WHERE i.schemaname = 'public' AND i.tablename = $1 AND i.indexname = $2",
        )
        .bind(table)
        .bind(index)
        .fetch_optional(pool)
        .await;

        let (actual_unique, actual_definition) = match actual_index {
            Ok(Some(actual_index)) => actual_index,
            Ok(None) => {
                tracing::warn!(table, index, "必需索引缺失，数据库结构校验未通过");
                return false;
            }
            Err(error) => {
                tracing::warn!(
                    table,
                    index,
                    %error,
                    "必需索引状态查询失败，数据库结构校验未通过"
                );
                return false;
            }
        };

        if expected_unique && !actual_unique {
            tracing::warn!(
                table,
                index,
                expected_unique,
                actual_unique,
                "必需索引唯一性不符，数据库结构校验未通过"
            );
            return false;
        }

        if let Some(markers) = definition_markers.get(index) {
            let missing_markers = missing_index_definition_markers(&actual_definition, markers);
            if !missing_markers.is_empty() {
                tracing::warn!(
                    table,
                    index,
                    ?missing_markers,
                    "必需索引定义缺少关键表达式（可能为同名旧索引），数据库结构校验未通过；请执行 upgrade/1.0/audit-remediation.sql"
                );
                return false;
            }
        }
    }

    check_required_relationship_rules(pool).await && check_required_views_exist(pool).await
}

/// 检查无法由列/唯一索引清单表达的跨表删除与提交约束。
async fn check_required_relationship_rules(pool: &sqlx::PgPool) -> bool {
    let manager_delete_rule: Option<String> = sqlx::query_scalar(
        "SELECT rc.delete_rule FROM information_schema.referential_constraints rc \
         JOIN information_schema.table_constraints tc \
           ON tc.constraint_catalog = rc.constraint_catalog \
          AND tc.constraint_schema = rc.constraint_schema \
          AND tc.constraint_name = rc.constraint_name \
         JOIN information_schema.key_column_usage kcu \
           ON kcu.constraint_catalog = tc.constraint_catalog \
          AND kcu.constraint_schema = tc.constraint_schema \
          AND kcu.constraint_name = tc.constraint_name \
         WHERE tc.table_schema = 'public' AND tc.table_name = 'workstations' \
           AND tc.constraint_type = 'FOREIGN KEY' \
           AND kcu.column_name = 'manager_employee_id'",
    )
    .fetch_optional(pool)
    .await
    .unwrap_or_default();
    if manager_delete_rule.as_deref() != Some("SET NULL") {
        tracing::warn!("工位管理人外键不是 ON DELETE SET NULL，数据库结构校验未通过");
        return false;
    }

    for trigger in [
        "trg_rooms_require_network",
        "trg_room_networks_require_room_network",
        "trg_cabinets_positions_capacity",
        "trg_positions_capacity_final",
    ] {
        let deferrable: Option<bool> = sqlx::query_scalar(
            "SELECT t.tgdeferrable AND t.tginitdeferred FROM pg_trigger t \
             JOIN pg_class c ON c.oid = t.tgrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = 'public' AND t.tgname = $1 AND NOT t.tgisinternal",
        )
        .bind(trigger)
        .fetch_optional(pool)
        .await
        .unwrap_or_default();
        if deferrable != Some(true) {
            tracing::warn!(
                trigger,
                "必需的房间子网初始延迟触发器缺失或定义不符，数据库结构校验未通过"
            );
            return false;
        }
    }

    true
}

/// 必需视图清单（与 `schema/tables/views.rs` 一致）。
/// 视图缺失时列表接口直接 42P01 报错，必须纳入自检（K-5）。
#[must_use]
pub fn get_required_views() -> Vec<&'static str> {
    vec![
        "ip_with_details",
        "devices_with_details",
        "net_outlets_with_details",
        "patch_panels_with_details",
        "cable_links_with_details",
    ]
}

/// 检查全部必需视图是否已创建。
pub async fn check_required_views_exist(pool: &sqlx::PgPool) -> bool {
    for view in get_required_views() {
        // 视图名为服务端常量清单值，经参数绑定传入
        let Ok(exists) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM information_schema.views WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(view)
        .fetch_one(pool)
        .await
        else {
            return false;
        };

        if !exists {
            return false;
        }
    }

    true
}

/// 逐表逐列校验必需列完整性，首个缺失项以错误消息返回。
pub async fn validate_table_columns(pool: &sqlx::PgPool) -> Result<(), foims_common::AppMessage> {
    for (table, columns) in get_table_columns() {
        let table_exists: bool = match sqlx::query_scalar(
            // 表名为服务端常量清单值，经参数绑定传入
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        {
            Ok(exists) => exists,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.table_check_failed")
                    .with("table", table)
                    .with("error", e))
            }
        };

        if !table_exists {
            return Err(foims_common::msg("server.init.db.table_missing").with("table", table));
        }

        for column in columns {
            let column_exists: bool = match sqlx::query_scalar(
                // 表名/列名为服务端常量清单值，经参数绑定传入
                "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
            )
            .bind(table)
            .bind(column)
            .fetch_one(pool)
            .await
            {
                Ok(exists) => exists,
                Err(e) => {
                    return Err(foims_common::msg("server.init.db.column_check_failed")
                        .with("table", table)
                        .with("column", column)
                        .with("error", e))
                }
            };

            if !column_exists {
                return Err(foims_common::msg("server.init.db.column_missing")
                    .with("table", table)
                    .with("column", column));
            }
        }
    }

    // 列宽契约：密文落库的凭据列宽度不符说明库结构落后于当前 DDL
    //（本项目无迁移框架，需按 AGENTS.md 手工执行 ALTER 后重试）。
    // 独立于逐表循环执行一次，避免随表数量重复扫描
    for (width_table, width_column, expected) in get_required_column_widths() {
        let actual: Option<Option<i32>> = match sqlx::query_scalar(
            // 表名/列名为服务端常量清单值，经参数绑定传入
            "SELECT character_maximum_length FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
        )
        .bind(width_table)
        .bind(width_column)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", width_table)
                    .with("column", width_column)
                    .with("error", e))
            }
        };

        match actual {
            // 列不存在交由上方必需列清单报告，此处跳过
            None | Some(None) => {}
            Some(Some(len)) if len == expected => {}
            Some(Some(len)) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", width_table)
                    .with("column", width_column)
                    .with("error", format!("列宽不符：期望 {expected}，实际 {len}")));
            }
        }
    }

    // 非空约束契约：归属关系列漂移为可空说明库结构落后于当前 DDL
    //（本项目无迁移框架，需按 AGENTS.md 手工执行 ALTER 后重试）。
    // 与列宽契约同口径独立执行一次，避免随表数量重复扫描
    for (nn_table, nn_column) in get_required_not_null_columns() {
        let nullable: Option<String> = match sqlx::query_scalar(
            // 表名/列名为服务端常量清单值，经参数绑定传入
            "SELECT is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
        )
        .bind(nn_table)
        .bind(nn_column)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", nn_table)
                    .with("column", nn_column)
                    .with("error", e))
            }
        };

        match nullable.as_deref() {
            // 列不存在交由上方必需列清单报告，此处跳过
            None => {}
            Some("NO") => {}
            Some(actual) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", nn_table)
                    .with("column", nn_column)
                    .with(
                        "error",
                        format!("非空约束不符：期望 NOT NULL，实际 {actual}"),
                    ));
            }
        }
    }

    Ok(())
}

/// 判断目标库是否存在需要备份的应用结构或数据。
///
/// 不能用 `COUNT(users)>0` 代替：users 为空但设备/IP/日志等表仍有数据，
/// 或 users 表缺失而其他业务表存在时，重建/清库同样必须先备份。查询覆盖
/// 所有用户 schema，忽略系统目录与临时 schema，宁可多备份也不漏掉非 public
/// 业务对象。
pub async fn has_application_data(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
              AND n.nspname NOT LIKE 'pg_toast%'
              AND n.nspname NOT LIKE 'pg_temp_%'
              AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
        )
        "#,
    )
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

/// 检查是否已有初始管理员（以 users 表是否非空为准）。
///
/// 该结果只表达初始化状态，不能用于判断删库前是否需要备份；后者使用
/// [`has_application_data`]，避免空 users 掩盖其他业务数据。
pub async fn check_has_data(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    let users_table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'users')",
    )
    .fetch_one(pool)
    .await?;
    if !users_table_exists {
        return Ok(false);
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?;
    Ok(count > 0)
}

/// 必需列宽契约：`(表名, 列名, 期望 character_maximum_length)`。
///
/// 仅约束以密文落库的 SNMP 凭据列：AES-GCM（+12 字节 nonce +16 字节
/// 认证标签）+ base64 后长度膨胀，列宽必须容纳模型允许的最长明文
/// 加密结果，否则写入期 "value too long" 500。清单与
/// `schema/tables/devices.rs` 的 DDL 保持同步。
#[must_use]
pub fn get_required_column_widths() -> Vec<(&'static str, &'static str, i32)> {
    vec![
        ("devices", "snmp_community", 255),
        ("devices", "snmp_username", 128),
        ("devices", "snmp_auth_password", 255),
        ("devices", "snmp_priv_password", 255),
        ("devices", "ipmi_username", 62),
        ("devices", "ipmi_password", 160),
    ]
}

/// 非空约束契约：`(表名, 列名)`，期望 `information_schema.columns.is_nullable`
/// 为 'NO'。仅登记承载强制归属关系的列：此类列漂移为可空后，写入路径
/// 可能产生无法归属的孤儿数据。清单与 `schema/tables/` 的 DDL 保持同步。
#[must_use]
pub fn get_required_not_null_columns() -> Vec<(&'static str, &'static str)> {
    vec![
        // 房间必须归属组织：org_id 为空时房间在按组织筛选/盘点中不可见
        ("rooms", "org_id"),
        // IP 必须挂载在网口下（网口删除级联删除 IP）
        ("interface_ips", "device_interface_id"),
        // IP 必须归属子网（写入路径按房间绑定子网探测/显式指定，不允许 NULL）
        ("interface_ips", "subnet_id"),
        // agent 状态机（active|offline|disabled）必须有值
        ("monitored_hosts", "status"),
        // 数据来源（agent|snmp|ipmi）必须有值：区分 Agent 上报、SNMP 轮询与 IPMI 带外记录
        ("monitored_hosts", "source"),
        // 指标历史必须归属 agent 且带采集时间、降采样粒度与指标载荷
        ("host_metrics_history", "agent_id"),
        ("host_metrics_history", "collected_at"),
        ("host_metrics_history", "granularity"),
        ("host_metrics_history", "metrics"),
        // 告警 episode 必须归属主机并带指标名/生命周期状态/起止计时与阈值，
        // 静默窗口内的累计次数与通知行 ID 是就地刷新文案的依据
        ("host_alert_episodes", "host_id"),
        ("host_alert_episodes", "metric"),
        ("host_alert_episodes", "status"),
        ("host_alert_episodes", "started_at"),
        ("host_alert_episodes", "last_exceed_at"),
        ("host_alert_episodes", "threshold"),
        ("host_alert_episodes", "exceed_count"),
        ("host_alert_episodes", "notify_ids"),
    ]
}

const TOPOLOGY_PHYSICAL_INDEX: &str = "uq_topology_connections_physical";

/// 这些片段必须同时出现在物理拓扑唯一索引中：两个 CASE 分别固定
/// 小端设备/大端设备对应的端口，谓词则限定 physical 连接。
const TOPOLOGY_PHYSICAL_DEFINITION_MARKERS: &[&str] = &[
    "CASE WHEN source_device_id <= target_device_id \
     THEN source_device_port_id ELSE target_device_port_id END",
    "CASE WHEN source_device_id <= target_device_id \
     THEN target_device_port_id ELSE source_device_port_id END",
    "NULLS NOT DISTINCT",
    "WHERE connection_type = 'physical'",
];

/// schema 幂等补建前判断同名物理拓扑索引是否需要替换。
pub(crate) fn topology_physical_index_definition_current(definition: &str) -> bool {
    missing_index_definition_markers(definition, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS).is_empty()
}

/// 同名索引的表达式无法由 `indisunique` 区分时，用关键定义片段补充校验。
/// 值只写表达式片段，不绑定完整索引 SQL 或 PostgreSQL 的输出格式。
#[must_use]
fn get_required_index_definition_markers() -> HashMap<&'static str, &'static [&'static str]> {
    let mut markers = HashMap::new();
    markers.insert(
        TOPOLOGY_PHYSICAL_INDEX,
        TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
    );
    markers
}

/// 归一化 pg_get_indexdef 输出：忽略字符串字面量之外的空白、括号与
/// 大小写，并移除 `::text`、`::character varying(20)` 等显示 cast。
/// 字符串字面量内容保持原样，避免把 'PHYSICAL' 误认成 'physical'。
#[must_use]
fn normalize_index_definition(definition: &str) -> String {
    fn skip_whitespace(chars: &[char], mut position: usize) -> usize {
        while chars.get(position).is_some_and(|ch| ch.is_whitespace()) {
            position += 1;
        }
        position
    }

    fn skip_cast(chars: &[char], mut position: usize) -> usize {
        // 调用时 position 指向第一个 ':'，同时跳过 "::"。
        position += 2;
        position = skip_whitespace(chars, position);
        let type_start = position;
        while chars
            .get(position)
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.'))
        {
            position += 1;
        }
        let type_name: String = chars[type_start..position].iter().collect();

        // character varying 是双词类型名；其余类型如 text/uuid 可直接跳过。
        if type_name.eq_ignore_ascii_case("character") {
            let varying_start = skip_whitespace(chars, position);
            let varying_end = varying_start + "varying".len();
            let varying = chars
                .get(varying_start..varying_end)
                .map(|value| value.iter().collect::<String>());
            if varying.is_some_and(|value| value.eq_ignore_ascii_case("varying"))
                && chars
                    .get(varying_end)
                    .is_none_or(|ch| !ch.is_ascii_alphanumeric() && *ch != '_')
            {
                position = varying_end;
            }
        }

        position = skip_whitespace(chars, position);
        if chars.get(position) == Some(&'(') {
            let mut depth = 0_usize;
            while let Some(ch) = chars.get(position) {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        position += 1;
                        if depth <= 1 {
                            break;
                        }
                        depth -= 1;
                        continue;
                    }
                    _ => {}
                }
                position += 1;
            }
        }
        position
    }

    let chars: Vec<char> = definition.chars().collect();
    let mut normalized = String::with_capacity(definition.len());
    let mut position = 0_usize;
    let mut in_string_literal = false;

    while let Some(ch) = chars.get(position).copied() {
        if in_string_literal {
            normalized.push(ch);
            position += 1;
            if ch == '\'' {
                if chars.get(position) == Some(&'\'') {
                    normalized.push('\'');
                    position += 1;
                } else {
                    in_string_literal = false;
                }
            }
            continue;
        }

        match ch {
            '\'' => {
                normalized.push(ch);
                in_string_literal = true;
                position += 1;
            }
            ':' if chars.get(position + 1) == Some(&':') => {
                position = skip_cast(&chars, position);
            }
            '(' | ')' => position += 1,
            ch if ch.is_whitespace() => position += 1,
            _ => {
                normalized.push(ch.to_ascii_lowercase());
                position += 1;
            }
        }
    }

    normalized
}

/// 返回实际索引定义中缺失的预期片段，供调用方记录具体原因。
fn missing_index_definition_markers<'a>(
    actual_definition: &str,
    expected_markers: &[&'a str],
) -> Vec<&'a str> {
    let normalized_definition = normalize_index_definition(actual_definition);
    expected_markers
        .iter()
        .copied()
        .filter(|marker| !normalized_definition.contains(&normalize_index_definition(marker)))
        .collect()
}

/// 必需索引清单：`(索引名, 表名, 是否要求 pg_index.indisunique)`。
///
/// 仅登记业务不变式依赖的唯一索引，以及滚降/清理依赖的关键普通索引。
/// 唯一性标志必须逐项对应 `schema/tables/` 的真实 DDL；由 UNIQUE 约束
/// 自动创建的同名索引同样为 `true`，普通 CREATE INDEX 必须为 `false`。
#[must_use]
pub fn get_required_indexes() -> Vec<(&'static str, &'static str, bool)> {
    vec![
        // 同一对设备之间只允许一条逻辑连接（链路聚合）：
        // 表达式部分索引，物理连线同设备对允许多条故不纳入
        (
            "uq_topology_connections_logical",
            "topology_connections",
            true,
        ),
        // 物理连线同一设备对 + 端口组合（含 NULL 端口）唯一：
        // 兜底手动创建路径的并发判重窗口（topology.rs 建表后补建）
        (
            "uq_topology_connections_physical",
            "topology_connections",
            true,
        ),
        // 同一对端点之间只允许一条跳接线路（cable_links.rs 建表后补建）
        ("uq_cable_links_endpoint_pair", "cable_links", true),
        // LLDP/CDP 链路候选幂等键：接口未解析/对端端口为空以哨兵值参与
        // 表达式唯一索引（topology.rs 建表）
        (
            "uq_topology_link_candidates_key",
            "topology_link_candidates",
            true,
        ),
        // 同一网段地址（v4/v6）全域唯一（network.rs 部分唯一索引）
        ("uq_network_cidrs_ipv4", "network_cidrs", true),
        ("uq_network_cidrs_ipv6", "network_cidrs", true),
        // 逻辑连线成员端口全域唯一：同一端口不得同时参与两条逻辑连线
        //（topology.rs 建表后补建）
        (
            "uq_topology_connection_member_port_global",
            "topology_connection_members",
            true,
        ),
        // IP 地址全域唯一（interface_ips.rs 建表 CONSTRAINT ... UNIQUE(ip_address)，
        // PostgreSQL 自动创建同名唯一索引）：单条创建与批量导入的并发
        // 去重均依赖该唯一索引兜底
        ("uq_interface_ips_ip_address", "interface_ips", true),
        // SNMP 端口同步以 (device_id, if_index) 幂等（indexes.rs 部分唯一索引）
        ("uq_device_interfaces_if_index", "device_interfaces", true),
        // 自身接口 IP 清理按 (device_interface_id, source) 过滤
        ("idx_interface_ips_interface_source", "interface_ips", false),
        // 网口 MAC 归一后全域唯一（indexes.rs 表达式部分索引）：
        // 设备网卡同步/邻居表拉取/导入的 MAC 判重均依赖该唯一索引兜底
        ("uq_device_interfaces_mac_key", "device_interfaces", true),
        // 每设备至多一个实时采集端口（indexes.rs 部分唯一索引）：
        // 并发设置采集端口时回退到唯一索引兜底，避免多端口速率叠加
        ("uq_device_interfaces_monitored", "device_interfaces", true),
        // 同房间设备名唯一（devices.rs 建表后补建）：
        // 兜底创建/更新/导入路径的并发判重窗口
        ("uq_devices_room_name", "devices", true),
        // 一位一机：非空 position_id 全局唯一
        ("uq_devices_position_id", "devices", true),
        ("uq_users_lower_username", "users", true),
        ("uq_users_lower_email", "users", true),
        ("idx_task_logs_start_time", "task_logs", false),
        ("idx_task_logs_name_start_time", "task_logs", false),
        // 统一到期派发按 enabled + next_run_at 扫描，部分索引只包含启用任务。
        ("idx_scheduled_tasks_due", "scheduled_tasks", false),
        (
            "idx_snmp_neighbor_entries_device_time",
            "snmp_neighbor_entries",
            false,
        ),
        // 邻居本机学习口反查与 FDB 观测查询（indexes.rs 普通复合索引）
        (
            "idx_snmp_neighbor_entries_local_interface",
            "snmp_neighbor_entries",
            false,
        ),
        ("idx_snmp_fdb_entries_device_if", "snmp_fdb_entries", false),
        ("idx_snmp_fdb_entries_device_mac", "snmp_fdb_entries", false),
        // MAC 优先认领绑定幂等键（device_snmp.rs CONSTRAINT ... UNIQUE）
        ("uq_mac_ip_bindings_device_ip", "mac_ip_bindings", true),
        // 绑定按网口反查（接口删除级联清绑定）
        ("idx_mac_ip_bindings_interface", "mac_ip_bindings", false),
        (
            "idx_snmp_unknown_devices_ignored_last_seen",
            "snmp_unknown_devices",
            false,
        ),
        // 同机重复安装判重：machine_id 仅对已回填行唯一（agents.rs 部分唯一索引）
        ("idx_monitored_hosts_machine_id", "monitored_hosts", true),
        // 一台设备每个来源至多一条采集记录（(device_id, source) 部分唯一索引）
        ("idx_monitored_hosts_device_id", "monitored_hosts", true),
        // 指标历史 (agent_id, granularity, collected_at) 唯一：配合聚合器/滚降
        // 落库的 ON CONFLICT 幂等去重，防重复聚合写重；5min/1h 降采样桶层
        // 互不冲突（agents.rs 显式 CREATE UNIQUE INDEX）
        (
            "idx_host_metrics_history_agent_time",
            "host_metrics_history",
            true,
        ),
        // 指标历史 (granularity, collected_at) 是普通复合索引：分层清理
        // DELETE、1h 滚降 pending 扫描按「层 + 时间」过滤而无 agent_id
        // 前导列，不要求唯一性（agents.rs CREATE INDEX）
        (
            "idx_host_metrics_history_granularity_time",
            "host_metrics_history",
            false,
        ),
        ("idx_device_stp_ports_device_id", "device_stp_ports", false),
        (
            "idx_device_interface_quality_device_id",
            "device_interface_quality",
            false,
        ),
        (
            "idx_device_snmp_poll_daily_day",
            "device_snmp_poll_daily",
            false,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::{
        TOPOLOGY_PHYSICAL_DEFINITION_MARKERS, TOPOLOGY_PHYSICAL_INDEX, get_required_indexes,
        missing_index_definition_markers, topology_physical_index_definition_current,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;

    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct DdlIndex {
        table: String,
        unique: bool,
    }

    /// 提取 Rust 源码中的普通/raw 字符串，并跳过源码注释，避免注释里的
    /// 示例 DDL 被误认为真实建表语句。仅供静态一致性测试使用。
    fn push_rust_string_literals(source: &str, output: &mut String) {
        let mut chars = source.chars().peekable();

        while let Some(ch) = chars.next() {
            match ch {
                '/' if chars.peek() == Some(&'/') => {
                    for comment_ch in chars.by_ref() {
                        if comment_ch == '\n' {
                            break;
                        }
                    }
                }
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    let mut depth = 1_usize;
                    while depth > 0 {
                        match chars.next() {
                            Some('/') if chars.peek() == Some(&'*') => {
                                chars.next();
                                depth += 1;
                            }
                            Some('*') if chars.peek() == Some(&'/') => {
                                chars.next();
                                depth -= 1;
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                }
                'r' => {
                    let mut lookahead = chars.clone();
                    let mut hashes = 0_usize;
                    while lookahead.peek() == Some(&'#') {
                        lookahead.next();
                        hashes += 1;
                    }

                    if lookahead.peek() != Some(&'"') {
                        continue;
                    }

                    for _ in 0..hashes {
                        chars.next();
                    }
                    chars.next();
                    loop {
                        match chars.next() {
                            Some('"') => {
                                let mut terminator_matched = true;
                                for _ in 0..hashes {
                                    if chars.next() != Some('#') {
                                        terminator_matched = false;
                                        break;
                                    }
                                }
                                if terminator_matched {
                                    break;
                                }
                            }
                            Some(content_ch) => output.push(content_ch),
                            None => break,
                        }
                    }
                    output.push('\n');
                }
                '"' => loop {
                    match chars.next() {
                        Some('\\') => {
                            if let Some(escaped_ch) = chars.next() {
                                output.push(escaped_ch);
                            }
                        }
                        Some('"') => {
                            output.push('\n');
                            break;
                        }
                        Some(content_ch) => output.push(content_ch),
                        None => break,
                    }
                },
                _ => {}
            }
        }
    }

    fn sql_tokens(sql: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut current = String::new();

        for ch in sql.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
                current.push(ch);
            } else if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }

        tokens
    }

    fn is_keyword(token: Option<&String>, keyword: &str) -> bool {
        token.is_some_and(|value| value.eq_ignore_ascii_case(keyword))
    }

    /// 解析显式 CREATE [UNIQUE] INDEX 与命名 CONSTRAINT ... UNIQUE。
    /// 同名索引在多处重复声明时保留全部定义，由断言核对所需定义存在。
    fn collect_ddl_indexes(source: &str) -> BTreeMap<String, BTreeSet<DdlIndex>> {
        let mut sql = String::new();
        push_rust_string_literals(source, &mut sql);
        let tokens = sql_tokens(&sql);
        let mut indexes: BTreeMap<String, BTreeSet<DdlIndex>> = BTreeMap::new();
        let mut current_table: Option<String> = None;
        let mut position = 0_usize;

        while position < tokens.len() {
            if is_keyword(tokens.get(position), "CREATE") {
                let mut next = position + 1;
                let mut unique = false;
                if is_keyword(tokens.get(next), "UNIQUE") {
                    unique = true;
                    next += 1;
                }

                if is_keyword(tokens.get(next), "TABLE") {
                    next += 1;
                    if is_keyword(tokens.get(next), "IF")
                        && is_keyword(tokens.get(next + 1), "NOT")
                        && is_keyword(tokens.get(next + 2), "EXISTS")
                    {
                        next += 3;
                    }
                    current_table = tokens.get(next).cloned();
                } else if is_keyword(tokens.get(next), "INDEX") {
                    next += 1;
                    if is_keyword(tokens.get(next), "IF")
                        && is_keyword(tokens.get(next + 1), "NOT")
                        && is_keyword(tokens.get(next + 2), "EXISTS")
                    {
                        next += 3;
                    }

                    if let (Some(name), true, Some(table)) = (
                        tokens.get(next),
                        is_keyword(tokens.get(next + 1), "ON"),
                        tokens.get(next + 2),
                    ) {
                        indexes.entry(name.clone()).or_default().insert(DdlIndex {
                            table: table.clone(),
                            unique,
                        });
                    }
                }
            } else if is_keyword(tokens.get(position), "CONSTRAINT")
                && is_keyword(tokens.get(position + 2), "UNIQUE")
                && let (Some(name), Some(table)) =
                    (tokens.get(position + 1), current_table.as_ref())
            {
                indexes.entry(name.clone()).or_default().insert(DdlIndex {
                    table: table.clone(),
                    unique: true,
                });
            }

            position += 1;
        }

        indexes
    }

    fn load_schema_ddl_indexes() -> BTreeMap<String, BTreeSet<DdlIndex>> {
        let tables_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/schema/tables");
        let entries = fs::read_dir(&tables_dir)
            .unwrap_or_else(|error| panic!("读取建表源码目录失败 {tables_dir:?}: {error}"));
        let mut all_indexes = BTreeMap::new();

        for entry in entries {
            let entry = entry.unwrap_or_else(|error| panic!("读取建表源码目录项失败: {error}"));
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }

            let source = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("读取建表源码 {path:?} 失败: {error}"));
            for (name, definitions) in collect_ddl_indexes(&source) {
                all_indexes
                    .entry(name)
                    .or_insert_with(BTreeSet::new)
                    .extend(definitions);
            }
        }

        all_indexes
    }

    #[test]
    fn 必需索引表名与唯一性标志和ddl一致() {
        let ddl_indexes = load_schema_ddl_indexes();
        let mut unique_names = BTreeSet::new();

        for (name, table, expected_unique) in get_required_indexes() {
            assert!(unique_names.insert(name), "必需索引清单重复: {name}");
            let definitions = ddl_indexes
                .get(name)
                .unwrap_or_else(|| panic!("schema/tables 中找不到必需索引定义: {name}"));
            let expected = DdlIndex {
                table: table.to_owned(),
                unique: expected_unique,
            };
            assert!(
                definitions.contains(&expected),
                "索引 {name} 的清单定义 {expected:?} 与 DDL 不一致，实际: {definitions:?}"
            );
        }
    }

    #[test]
    fn 指标历史索引唯一性回归() {
        let indexes = get_required_indexes();
        let agent_time = indexes
            .iter()
            .find(|(name, _, _)| *name == "idx_host_metrics_history_agent_time");
        let granularity_time = indexes
            .iter()
            .find(|(name, _, _)| *name == "idx_host_metrics_history_granularity_time");

        assert_eq!(
            agent_time,
            Some(&(
                "idx_host_metrics_history_agent_time",
                "host_metrics_history",
                true
            ))
        );
        assert_eq!(
            granularity_time,
            Some(&(
                "idx_host_metrics_history_granularity_time",
                "host_metrics_history",
                false
            ))
        );
    }

    const CURRENT_PHYSICAL_INDEX_DEF: &str = "CREATE UNIQUE INDEX uq_topology_connections_physical \
         ON public.topology_connections USING btree (LEAST(source_device_id, target_device_id), \
         GREATEST(source_device_id, target_device_id), \
         (CASE WHEN (source_device_id <= target_device_id) THEN source_device_port_id \
         ELSE target_device_port_id END), \
         (CASE WHEN (source_device_id <= target_device_id) THEN target_device_port_id \
         ELSE source_device_port_id END)) NULLS NOT DISTINCT \
         WHERE ((connection_type)::text = 'physical'::text)";

    #[test]
    fn 物理索引规范化定义接受当前表达式() {
        let missing = missing_index_definition_markers(
            CURRENT_PHYSICAL_INDEX_DEF,
            TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
        );
        assert!(missing.is_empty(), "误报缺失片段: {missing:?}");

        let varchar_definition = CURRENT_PHYSICAL_INDEX_DEF.replace(
            "((connection_type)::text = 'physical'::text)",
            "((connection_type)::character varying(20) = 'physical'::character varying)",
        );
        assert!(
            missing_index_definition_markers(
                &varchar_definition,
                TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
            )
            .is_empty()
        );
    }

    #[test]
    fn 同名唯一旧物理索引缺少两个交换端口表达式() {
        let old_definition = "CREATE UNIQUE INDEX uq_topology_connections_physical \
             ON public.topology_connections USING btree (LEAST(source_device_id, target_device_id), \
             GREATEST(source_device_id, target_device_id), source_device_port_id, target_device_port_id) \
             NULLS NOT DISTINCT WHERE ((connection_type)::text = 'physical'::text)";

        let missing =
            missing_index_definition_markers(old_definition, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS);
        assert_eq!(missing.len(), 2, "应报告两个缺失的 CASE 片段: {missing:?}");
        assert_eq!(missing[0], TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[0]);
        assert_eq!(missing[1], TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[1]);
    }

    #[test]
    fn 同名物理索引缺少nulls_not_distinct不能通过() {
        let old_definition = CURRENT_PHYSICAL_INDEX_DEF.replace(" NULLS NOT DISTINCT", "");
        assert!(!topology_physical_index_definition_current(&old_definition));
        assert!(topology_physical_index_definition_current(
            CURRENT_PHYSICAL_INDEX_DEF
        ));
    }

    #[test]
    fn 物理索引谓词缺失或类型不符均不能通过() {
        let without_predicate = CURRENT_PHYSICAL_INDEX_DEF.split(" WHERE ").next();
        let Some(without_predicate) = without_predicate else {
            panic!("测试索引定义应包含 WHERE");
        };
        let missing = missing_index_definition_markers(
            without_predicate,
            TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
        );
        assert_eq!(missing, vec![TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[3]]);

        let wrong_predicate = CURRENT_PHYSICAL_INDEX_DEF.replace("'physical'", "'logical'");
        let missing = missing_index_definition_markers(
            &wrong_predicate,
            TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
        );
        assert_eq!(missing, vec![TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[3]]);
    }

    #[test]
    fn 物理索引关键片段与当前建表ddl一致() {
        let topology_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/schema/tables/topology.rs");
        let source = fs::read_to_string(&topology_path)
            .unwrap_or_else(|error| panic!("读取 {topology_path:?} 失败: {error}"));
        let mut sql = String::new();
        push_rust_string_literals(&source, &mut sql);
        // topology.rs 在 DDL 前还有同名索引的目录查询，必须定位 CREATE 语句，
        // 不能取第一次出现的索引名。
        let index_start = sql
            .find("CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_connections_physical")
            .unwrap_or_else(|| panic!("topology.rs 缺少 {TOPOLOGY_PHYSICAL_INDEX} 建表 DDL"));
        let index_ddl = &sql[index_start..];
        let index_ddl = index_ddl.split(';').next().unwrap_or(index_ddl);

        assert!(
            missing_index_definition_markers(index_ddl, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS)
                .is_empty(),
            "check.rs 的物理索引关键片段未与 topology.rs DDL 同步"
        );
    }
}
