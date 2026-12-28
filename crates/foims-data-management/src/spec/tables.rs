//! 全部 CSV 表规格及其顺序。
//!
//! 数组顺序即同一模块内的导入顺序（被引用表在前）；列定义、业务键和
//! 引用目标集中在此，避免解析与导出各自维护一份字段清单。每张表 CSV
//! 首列固定为本级 `uuid`；引用列一律使用上级记录 UUID（列名以 `_uuid`
//! 结尾）。

use super::{Col, TableSpec, Target};

const fn ref_col(csv: &'static str, db: &'static str, table: &'static str) -> Col {
    Col::Ref {
        csv,
        db,
        target: Target::Table(table),
    }
}

/// 全部表的规格。顺序即同一模块内的导入顺序（被引用表在前）。
pub const TABLE_SPECS: &[TableSpec] = &[
    // 组织模块
    TableSpec {
        table: "org_templates",
        columns: &[
            Col::Plain("name"),
            Col::Plain("levels"),
            Col::Plain("icons"),
            Col::Plain("description"),
        ],
        key: &["name"],
    },
    TableSpec {
        table: "organizations",
        columns: &[
            Col::Plain("name"),
            ref_col("parent_uuid", "parent_id", "organizations"),
            ref_col("template_uuid", "template_id", "org_templates"),
            Col::Plain("type_path"),
            Col::Plain("description"),
        ],
        key: &["parent_id", "name"],
    },
    // 员工挂在组织节点下（org_id 非空，业务键 = 组织 + 姓名）
    TableSpec {
        table: "employees",
        columns: &[
            ref_col("org_uuid", "org_id", "organizations"),
            Col::Plain("name"),
            Col::Plain("gender"),
            Col::Plain("phone"),
            Col::Plain("email"),
            Col::Plain("hire_date"),
        ],
        key: &["org_id", "name"],
    },
    // 房间模块
    TableSpec {
        table: "rooms",
        columns: &[
            Col::Plain("name"),
            Col::Plain("room_type"),
            ref_col("org_uuid", "org_id", "organizations"),
            Col::Plain("total_power_watts"),
            Col::Plain("description"),
        ],
        key: &["name"],
    },
    TableSpec {
        table: "workstations",
        columns: &[
            ref_col("room_uuid", "room_id", "rooms"),
            Col::Plain("name"),
            // 管理人为可空外键；空单元落 NULL
            ref_col("manager_uuid", "manager_employee_id", "employees"),
            Col::Plain("description"),
        ],
        key: &["room_id", "name"],
    },
    TableSpec {
        table: "net_outlets",
        columns: &[Col::Plain("name"), ref_col("room_uuid", "room_id", "rooms")],
        key: &["name"],
    },
    // 网络区域模块（含房间-网段绑定）
    TableSpec {
        table: "network_regions",
        columns: &[
            Col::Plain("name"),
            Col::Plain("description"),
            Col::Plain("ipv4_cidrs"),
            Col::Plain("ipv6_cidrs"),
        ],
        key: &["name"],
    },
    TableSpec {
        table: "network_cidrs",
        columns: &[
            ref_col(
                "network_region_uuid",
                "network_region_id",
                "network_regions",
            ),
            Col::Plain("name"),
            Col::Plain("ipv4_cidr"),
            Col::Plain("ipv6_cidr"),
            Col::Plain("ipv4_gateway"),
            Col::Plain("ipv6_gateway"),
            Col::Plain("ipv4_dns"),
            Col::Plain("ipv6_dns"),
            Col::Plain("description"),
        ],
        key: &["network_region_id", "name"],
    },
    TableSpec {
        table: "room_networks",
        columns: &[
            ref_col("room_uuid", "room_id", "rooms"),
            ref_col("subnet_uuid", "subnet_id", "network_cidrs"),
        ],
        key: &["room_id", "subnet_id"],
    },
    // 机柜模块
    TableSpec {
        table: "cabinets",
        columns: &[
            ref_col("room_uuid", "room_id", "rooms"),
            Col::Plain("name"),
            Col::Plain("capacity"),
            Col::Plain("total_power_watts"),
            Col::Plain("description"),
        ],
        key: &["room_id", "name"],
    },
    TableSpec {
        table: "positions",
        columns: &[
            ref_col("cabinet_uuid", "cabinet_id", "cabinets"),
            Col::Plain("name"),
            Col::Plain("start_u"),
            Col::Plain("end_u"),
            Col::Plain("description"),
        ],
        key: &["cabinet_id", "name"],
    },
    TableSpec {
        table: "patch_panels",
        columns: &[
            ref_col("cabinet_uuid", "cabinet_id", "cabinets"),
            Col::Plain("name"),
        ],
        key: &["cabinet_id", "name"],
    },
    // 设备模块
    TableSpec {
        table: "device_templates",
        columns: &[
            Col::Plain("name"),
            Col::Plain("device_type"),
            Col::Plain("brand"),
            Col::Plain("model"),
            Col::Plain("description"),
        ],
        key: &["name"],
    },
    TableSpec {
        table: "devices",
        columns: &[
            ref_col("room_uuid", "room_id", "rooms"),
            Col::Plain("name"),
            Col::Plain("hostname"),
            Col::Plain("device_type"),
            Col::Plain("brand"),
            Col::Plain("model"),
            Col::Plain("serial_number"),
            ref_col("workstation_uuid", "workstation_id", "workstations"),
            ref_col("position_uuid", "position_id", "positions"),
            ref_col("template_uuid", "template_id", "device_templates"),
            Col::Plain("seller"),
            Col::Plain("snmp_version"),
            Col::Plain("snmp_community"),
            Col::Plain("snmp_username"),
            Col::Plain("snmp_auth_protocol"),
            Col::Plain("snmp_auth_password"),
            Col::Plain("snmp_priv_protocol"),
            Col::Plain("snmp_priv_password"),
            Col::Plain("snmp_port"),
            Col::Plain("ipmi_username"),
            Col::Plain("ipmi_password"),
            Col::Plain("ipmi_port"),
            Col::Plain("ipmi_auth_algo"),
            Col::Plain("power_watts"),
            Col::Plain("description"),
        ],
        key: &["room_id", "name"],
    },
    TableSpec {
        table: "snmp_neighbor_entries",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("ip_address"),
            Col::Plain("mac_address"),
            Col::Plain("interface"),
            Col::Plain("vlan_id"),
        ],
        key: &["device_id", "ip_address", "mac_address"],
    },
    TableSpec {
        table: "device_lldps",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("local_port"),
            Col::Plain("rem_index"),
            Col::Plain("neighbor_chassis_id"),
            Col::Plain("neighbor_port_id"),
            Col::Plain("neighbor_port_desc"),
            Col::Plain("neighbor_sys_name"),
            Col::Plain("neighbor_sys_desc"),
        ],
        key: &["device_id", "local_port", "rem_index"],
    },
    TableSpec {
        table: "device_nics",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("name"),
            Col::Plain("card_type"),
            Col::Plain("description"),
            Col::Plain("sort_order"),
        ],
        key: &["device_id", "name"],
    },
    TableSpec {
        table: "device_interfaces",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            ref_col("nic_uuid", "nic_id", "device_nics"),
            Col::Plain("name"),
            Col::Plain("physical_type"),
            Col::Plain("interface_role"),
            Col::Plain("mac_address"),
            Col::Plain("vlan_id"),
            Col::Plain("native_vlan_id"),
            Col::Plain("description"),
            Col::Plain("sort_order"),
            Col::Plain("port_type"),
            Col::Plain("status"),
            Col::Plain("speed"),
            Col::Plain("device_managed"),
        ],
        key: &["device_id", "name"],
    },
    TableSpec {
        table: "interface_ips",
        columns: &[
            ref_col("interface_uuid", "device_interface_id", "device_interfaces"),
            ref_col("subnet_uuid", "subnet_id", "network_cidrs"),
            Col::Plain("ip_address"),
            Col::Plain("ip_version"),
            Col::Plain("status"),
            Col::Plain("source"),
        ],
        key: &["ip_address"],
    },
    // SNMP 台账/观测数据（补齐）：仅引用设备；时间戳列不导出，观测值列原样导出导入
    TableSpec {
        table: "device_entities",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("ent_index"),
            Col::Plain("ent_class"),
            Col::Plain("name"),
            Col::Plain("descr"),
            Col::Plain("model_name"),
            Col::Plain("serial_num"),
            Col::Plain("mfg_name"),
            Col::Plain("hw_rev"),
            Col::Plain("fw_rev"),
            Col::Plain("sw_rev"),
            Col::Plain("is_fru"),
            Col::Plain("parent_index"),
            Col::Plain("interface_ifindexes"),
        ],
        key: &["device_id", "ent_index"],
    },
    TableSpec {
        table: "device_sensors",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("ent_index"),
            Col::Plain("sensor_type"),
            Col::Plain("sensor_scale"),
            Col::Plain("sensor_precision"),
            Col::Plain("sensor_value"),
            Col::Plain("sensor_status"),
            Col::Plain("name"),
            Col::Plain("sensor_unit"),
        ],
        key: &["device_id", "ent_index"],
    },
    TableSpec {
        table: "device_vlans",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("vlan_id"),
            Col::Plain("name"),
            Col::Plain("member_ports"),
            Col::Plain("untagged_ports"),
            Col::Plain("member_names"),
            Col::Plain("current_member_ports"),
        ],
        key: &["device_id", "vlan_id"],
    },
    TableSpec {
        table: "device_cdps",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("local_port"),
            ref_col("neighbor_device_uuid", "neighbor_device_id", "devices"),
            Col::Plain("neighbor_port"),
            Col::Plain("neighbor_address"),
            Col::Plain("neighbor_platform"),
        ],
        // 与 UNIQUE(device_id, local_port, neighbor_device_id) 一致；
        // neighbor_device_id 可空，匹配时 IS NOT DISTINCT FROM
        key: &["device_id", "local_port", "neighbor_device_id"],
    },
    TableSpec {
        table: "device_lags",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("agg_ifindex"),
            Col::Plain("agg_name"),
            Col::Plain("member_ifindexes"),
            Col::Plain("member_names"),
            Col::Plain("lacp_state"),
        ],
        key: &["device_id", "agg_ifindex"],
    },
    TableSpec {
        table: "device_poe_ports",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("if_index"),
            Col::Plain("if_name"),
            Col::Plain("admin_status"),
            Col::Plain("detection_status"),
            Col::Plain("power_class"),
            Col::Plain("measured_power_w"),
        ],
        key: &["device_id", "if_index"],
    },
    TableSpec {
        table: "snmp_events",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("event_type"),
            Col::Plain("interface"),
            Col::Plain("severity"),
            Col::Plain("detail"),
            // occurred_at 为事件事实时间（非元数据时间戳），事件数据离开本
            // 实例时必须携带，否则时间线不可用
            Col::Plain("occurred_at"),
        ],
        // snmp_events 为追加式事实表、无唯一约束，业务键取「设备+类型+端口+
        // 发生时刻」近似判重；同刻同型事件导入按已存在行更新，不产生新行
        key: &["device_id", "event_type", "interface", "occurred_at"],
    },
    // 线路模块
    TableSpec {
        table: "cable_links",
        columns: &[
            Col::Plain("a_endpoint_type"),
            Col::Ref {
                csv: "a_endpoint_uuid",
                db: "a_endpoint_id",
                target: Target::Endpoint {
                    type_col: "a_endpoint_type",
                },
            },
            Col::Plain("b_endpoint_type"),
            Col::Ref {
                csv: "b_endpoint_uuid",
                db: "b_endpoint_id",
                target: Target::Endpoint {
                    type_col: "b_endpoint_type",
                },
            },
            Col::Plain("link_type"),
            Col::Plain("cable_label"),
            Col::Plain("length_m"),
            Col::Plain("tested"),
        ],
        // 与 uq_cable_links_endpoint_pair 一致：不同端点类型可能持有相同
        // UUID，必须把类型纳入业务键；link_type/cable_label 不参与唯一性。
        key: &[
            "a_endpoint_type",
            "a_endpoint_id",
            "b_endpoint_type",
            "b_endpoint_id",
        ],
    },
    // 可视化模块
    TableSpec {
        table: "workstation_layouts",
        columns: &[
            ref_col("workstation_uuid", "workstation_id", "workstations"),
            ref_col("room_uuid", "room_id", "rooms"),
            Col::Plain("x"),
            Col::Plain("y"),
            Col::Plain("width"),
            Col::Plain("height"),
            Col::Plain("rotation"),
        ],
        key: &["workstation_id"],
    },
    TableSpec {
        table: "element_layouts",
        columns: &[
            ref_col("room_uuid", "room_id", "rooms"),
            Col::Plain("element_type"),
            Col::Plain("x"),
            Col::Plain("y"),
            Col::Plain("width"),
            Col::Plain("height"),
            Col::Plain("rotation"),
        ],
        key: &["room_id", "element_type"],
    },
    TableSpec {
        table: "cabinet_layouts",
        columns: &[
            ref_col("cabinet_uuid", "cabinet_id", "cabinets"),
            Col::Plain("x"),
            Col::Plain("y"),
            Col::Plain("width"),
            Col::Plain("height"),
            Col::Plain("rotation"),
        ],
        key: &["cabinet_id"],
    },
    TableSpec {
        table: "topology_nodes",
        columns: &[
            ref_col("device_uuid", "device_id", "devices"),
            Col::Plain("x"),
            Col::Plain("y"),
            Col::Plain("width"),
            Col::Plain("height"),
        ],
        key: &["device_id"],
    },
    TableSpec {
        table: "topology_connections",
        columns: &[
            ref_col("source_device_uuid", "source_device_id", "devices"),
            ref_col("target_device_uuid", "target_device_id", "devices"),
            ref_col(
                "source_port_uuid",
                "source_device_port_id",
                "device_interfaces",
            ),
            ref_col(
                "target_port_uuid",
                "target_device_port_id",
                "device_interfaces",
            ),
            Col::Plain("label"),
            Col::Plain("auto_discovered"),
            Col::Plain("connection_type"),
        ],
        // 唯一约束按类型区分：逻辑连接为无序设备对（忽略端口）；物理连接
        // 为无序设备对加有方向的源/目标端口（NULL 端口也参与唯一性）。
        // label 只是展示文本，不能区分端口组合。运行时键匹配见 resolve.rs。
        key: &[
            "source_device_id",
            "target_device_id",
            "source_device_port_id",
            "target_device_port_id",
            "connection_type",
        ],
    },
    TableSpec {
        table: "topology_connection_members",
        columns: &[
            ref_col("connection_uuid", "connection_id", "topology_connections"),
            ref_col("device_uuid", "device_id", "devices"),
            ref_col("port_uuid", "device_port_id", "device_interfaces"),
            Col::Plain("side"),
        ],
        key: &["connection_id", "device_port_id"],
    },
];
