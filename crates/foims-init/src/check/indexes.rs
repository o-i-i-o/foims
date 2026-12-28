//! 必需索引清单及索引定义关键表达式校验。

use std::collections::HashMap;

pub(super) const TOPOLOGY_PHYSICAL_INDEX: &str = "uq_topology_connections_physical";

/// 这些片段必须同时出现在物理拓扑唯一索引中：两个 CASE 分别固定
/// 小端设备/大端设备对应的端口，谓词则限定 physical 连接。
pub(super) const TOPOLOGY_PHYSICAL_DEFINITION_MARKERS: &[&str] = &[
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
pub(super) fn get_required_index_definition_markers()
-> HashMap<&'static str, &'static [&'static str]> {
    let mut markers = HashMap::new();
    markers.insert(
        TOPOLOGY_PHYSICAL_INDEX,
        TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
    );
    markers.insert(
        "uq_users_oidc_identity",
        &[
            "oidc_issuer",
            "oidc_subject",
            "NULLS NOT DISTINCT",
            "WHERE oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL",
        ],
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
pub(super) fn missing_index_definition_markers<'a>(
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
        ("uq_users_oidc_identity", "users", true),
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
        // pending 趋势补偿按认领时间扫描，部分索引只包含未聚合帧。
        (
            "idx_agent_report_frames_pending",
            "agent_report_frames",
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
