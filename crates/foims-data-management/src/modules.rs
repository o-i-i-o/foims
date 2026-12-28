//! 数据模块定义：按业务模块组织导入导出的表集合。
//!
//! 设计取舍（模块化 vs 单表）：表间外键依赖紧密
//! （组织 → 网段 → 网络区域 → 房间 → 机柜 → 设备 → 线路 → 可视化），
//! 且一个业务模块由多张表构成（如设备模块含端口/网卡/接口/IP 表），
//! 按模块导入导出才能保证数据完整性、支撑部分导入时的依赖校验。
//!
//! 链路方向：被引用方（父表）是“top”，引用方（子表）是“root”，例如
//! 网络区域是 top、网段是 root。导入必须按链路 top→root（父表先入库，
//! 供子表 UUID 引用解析）；导出按相反方向 root→top（子表在前）。
//!
//! 房间必须至少绑定一个网段，因此 room_networks 随房间模块导出；
//! 网络区域与网段需先于房间模块导入。

/// 一个业务模块：名称与其包含的数据表（表顺序即模块内导入顺序）。
pub struct ModuleDef {
    pub name: &'static str,
    pub tables: &'static [&'static str],
}

/// 全部模块。模块与表顺序是导入链路 top→root 的拓扑序：
/// 组织 → 网络区域与网段 → 房间及绑定 → 机柜 → 设备 → 线路 → 可视化。
pub const MODULES: &[ModuleDef] = &[
    // 组织管理：组织结构模板 + 组织树（parent_id 自引用，导入时按依赖排序）+ 员工
    ModuleDef {
        name: "organization",
        tables: &["org_templates", "organizations", "employees"],
    },
    // 网络基础数据先于房间绑定导入
    ModuleDef {
        name: "network",
        tables: &["network_regions", "network_cidrs"],
    },
    // 房间模块：房间 + 网段绑定 + 工位 + 信息点
    ModuleDef {
        name: "room",
        tables: &["rooms", "room_networks", "workstations", "net_outlets"],
    },
    // 机柜模块：机柜 + 机位 + 配线架
    ModuleDef {
        name: "cabinet",
        tables: &["cabinets", "positions", "patch_panels"],
    },
    // 设备模块：设备模板 + 设备 + 邻居表/LLDP/网卡/统一端口接口 + IP
    // + SNMP 台账/观测表（实体/传感器/VLAN/CDP/LAG/PoE/事件，仅引用设备）
    ModuleDef {
        name: "device",
        tables: &[
            "device_templates",
            "devices",
            "snmp_neighbor_entries",
            "device_lldps",
            "device_nics",
            "device_interfaces",
            "interface_ips",
            "device_entities",
            "device_sensors",
            "device_vlans",
            "device_cdps",
            "device_lags",
            "device_poe_ports",
            "snmp_events",
        ],
    },
    // 线路模块：跳接线路（端点为多态引用，导入前校验端点存在）
    ModuleDef {
        name: "cable-link",
        tables: &["cable_links"],
    },
    // 可视化模块：工位/元素/机柜布局 + 拓扑节点/连接/成员
    ModuleDef {
        name: "visualization",
        tables: &[
            "workstation_layouts",
            "element_layouts",
            "cabinet_layouts",
            "topology_nodes",
            "topology_connections",
            "topology_connection_members",
        ],
    },
];

/// 按名称查找模块定义。
pub fn find_module(name: &str) -> Option<&'static ModuleDef> {
    MODULES.iter().find(|m| m.name == name)
}

/// 导入链路顺序（top → root，父表在前）。
/// 任意表的非全部数据子集都按此顺序处理，保证引用解析先于依赖方。
pub fn import_order() -> Vec<&'static str> {
    MODULES
        .iter()
        .flat_map(|module| module.tables.iter().copied())
        .collect()
}

/// 导出链路顺序（root → top，子表在前），为导入顺序的严格逆序。
pub fn export_order() -> Vec<&'static str> {
    let mut order = import_order();
    order.reverse();
    order
}

#[cfg(test)]
mod tests {
    use super::MODULES;

    #[test]
    fn 导入顺序覆盖全部表且满足引用依赖() {
        use crate::spec::{TABLE_SPECS, Target};
        let order = super::import_order();
        let mut position = std::collections::HashMap::new();
        for (index, table) in order.iter().enumerate() {
            assert!(
                position.insert(*table, index).is_none(),
                "导入顺序重复出现表 {table}"
            );
        }
        for spec in TABLE_SPECS {
            assert!(
                position.contains_key(spec.table),
                "导入顺序缺少表 {}",
                spec.table
            );
        }
        assert_eq!(order.len(), TABLE_SPECS.len(), "导入顺序包含未知表");
        for spec in TABLE_SPECS {
            let dependent = position[spec.table];
            for column in spec.columns {
                let crate::spec::Col::Ref { csv, target, .. } = column else {
                    continue;
                };
                let targets: Vec<&str> = match target {
                    Target::Table(table) => vec![table],
                    Target::Endpoint { .. } => {
                        vec!["device_interfaces", "net_outlets", "patch_panels"]
                    }
                };
                for target in targets {
                    if target == spec.table {
                        continue;
                    }
                    let parent = position
                        .get(target)
                        .unwrap_or_else(|| panic!("表 {target} 未在导入顺序中"));
                    assert!(
                        *parent < dependent,
                        "表 {} 的引用列 {csv} 目标 {target} 必须在导入顺序中位于其前",
                        spec.table
                    );
                }
            }
        }
    }

    #[test]
    fn 导出顺序为导入顺序逆序() {
        let mut expected = super::import_order();
        expected.reverse();
        assert_eq!(super::export_order(), expected);
    }

    #[test]
    fn 房间模块包含子网绑定且网络基础模块先行() {
        let room = super::find_module("room").unwrap_or_else(|| panic!("缺少房间模块"));
        assert!(room.tables.contains(&"room_networks"));
        let network_order = MODULES
            .iter()
            .position(|module| module.name == "network")
            .unwrap_or_default();
        let room_order = MODULES
            .iter()
            .position(|module| module.name == "room")
            .unwrap_or_default();
        assert!(network_order < room_order);
    }
}
