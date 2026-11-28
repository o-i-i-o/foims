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
        "snmp_arp_entries",
        "device_lldps",
        "snmp_events",
        "snmp_unknown_devices",
        "device_entities",
        "device_sensors",
        "device_vlans",
        "device_cdps",
        "device_lags",
        "device_poe_ports",
        "net_outlets",
        "patch_panels",
        // 链路与 IP
        "cable_links",
        "interface_ips",
        // 拓扑
        "topology_nodes",
        "topology_connections",
        "topology_connection_members",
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
            "created_at",
            "updated_at",
        ],
    );
    columns.insert(
        "snmp_arp_entries",
        vec![
            "id",
            "device_id",
            "ip_address",
            "mac_address",
            "interface",
            "vlan_id",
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
            "neighbor_chassis_id",
            "neighbor_port_id",
            "neighbor_port_desc",
            "neighbor_sys_name",
            "neighbor_sys_desc",
            "created_at",
            "updated_at",
        ],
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
            "created_at",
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

    // 必需索引缺失或非唯一（如按旧版 DDL 建的库）时同样视为结构不完整，
    // 触发 init 路径的 create_tables 幂等补建；清单仅收唯一索引，
    // 故连 pg_index.indisunique 一并校验
    for (index, table) in get_required_indexes() {
        // 索引名/表名为服务端常量清单值，经参数绑定传入
        let Ok(exists) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(\
                SELECT 1 FROM pg_indexes i \
                JOIN pg_index x ON x.indexrelid = to_regclass(format('public.%I', i.indexname)) \
                WHERE i.schemaname = 'public' AND i.tablename = $1 \
                  AND i.indexname = $2 AND x.indisunique)",
        )
        .bind(table)
        .bind(index)
        .fetch_one(pool)
        .await
        else {
            return false;
        };

        if !exists {
            return false;
        }
    }

    check_required_views_exist(pool).await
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

/// 检查系统是否已有业务数据（以 users 表是否非空为准）。
///
/// 空库（表尚未创建）是部署脚本建库后的合法初始状态：users 表
/// 不存在时必然无业务数据，直接判定无数据；表存在时按行数判断。
/// 查询错误向上传播（fail-fast）：本函数的结论决定
/// `backup_and_drop_for_rebuild` 是否跳过备份直接删库，
/// 把数据库故障误判为"无数据"会销毁存量业务数据。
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

/// 必需索引清单（与 `schema/tables/` 中创建的约束性索引一致）：
/// `(索引名, 表名)`。仅列承载业务不变式（并发下仍需成立）的唯一索引。
#[must_use]
pub fn get_required_indexes() -> Vec<(&'static str, &'static str)> {
    vec![
        // 同一对设备之间只允许一条逻辑连接（链路聚合）：
        // 表达式部分索引，物理连线同设备对允许多条故不纳入
        ("uq_topology_connections_logical", "topology_connections"),
        // 物理连线同一设备对 + 端口组合（含 NULL 端口）唯一：
        // 兜底手动创建路径的并发判重窗口（topology.rs 建表后补建）
        ("uq_topology_connections_physical", "topology_connections"),
        // 同一对端点之间只允许一条跳接线路（cable_links.rs 建表后补建）
        ("uq_cable_links_endpoint_pair", "cable_links"),
        // 同一网段地址（v4/v6）全域唯一（network.rs 部分唯一索引）
        ("uq_network_cidrs_ipv4", "network_cidrs"),
        ("uq_network_cidrs_ipv6", "network_cidrs"),
        // 逻辑连线成员端口全域唯一：同一端口不得同时参与两条逻辑连线
        //（topology.rs 建表后补建）
        (
            "uq_topology_connection_member_port_global",
            "topology_connection_members",
        ),
        // IP 地址全域唯一（ips.rs 建表约束 UNIQUE(ip_address)）：
        // 单条创建与批量导入的并发去重均依赖该唯一索引兜底
        ("uq_interface_ips_ip_address", "interface_ips"),
        // 网口 MAC 归一后全域唯一（indexes.rs 表达式部分索引）：
        // 设备网卡同步/ARP 拉取/导入的 MAC 判重均依赖该唯一索引兜底
        ("uq_device_interfaces_mac_key", "device_interfaces"),
        // 每设备至多一个实时采集端口（indexes.rs 部分唯一索引）：
        // 并发设置采集端口时回退到唯一索引兜底，避免多端口速率叠加
        ("uq_device_interfaces_monitored", "device_interfaces"),
        // 同房间设备名唯一（devices.rs 建表后补建）：
        // 兜底创建/更新/导入路径的并发判重窗口
        ("uq_devices_room_name", "devices"),
        // 同机重复安装判重：machine_id 仅对已回填行唯一（agents.rs 部分唯一索引）
        ("idx_monitored_hosts_machine_id", "monitored_hosts"),
        // 一台设备每个来源至多一条采集记录（(device_id, source) 部分唯一索引）
        ("idx_monitored_hosts_device_id", "monitored_hosts"),
        // 指标历史 (agent_id, granularity, collected_at) 唯一：配合聚合器/滚降
        // 落库的 ON CONFLICT 幂等去重，防重复聚合写重；5min/1h 降采样桶层
        // 互不冲突（agents.rs 建表时创建）
        (
            "idx_host_metrics_history_agent_time",
            "host_metrics_history",
        ),
        // 指标历史 (granularity, collected_at) 复合：分层清理 DELETE、1h 滚降
        // pending 扫描按「层 + 时间」过滤无 agent_id 前导列
        //（agents.rs 建表时创建）
        (
            "idx_host_metrics_history_granularity_time",
            "host_metrics_history",
        ),
    ]
}
