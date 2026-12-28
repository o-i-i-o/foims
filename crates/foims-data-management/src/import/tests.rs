//! 导入路径收集、组织路径和预锁覆盖的回归测试。

use super::locks::{collect_imported_device_paths, collect_imported_room_names};
use super::organization::{allowed_child_paths, inherit_child_template, validate_root_org};
use super::*;

#[test]
fn 组织根节点必须有模板且路径为零() {
    assert!(validate_root_org(Some("template-a"), "0").is_ok());
    let missing = validate_root_org(None, "0");
    assert_eq!(
        missing.map_err(|e| e.key().to_string()).unwrap_err(),
        "server.organization.root_template_required"
    );
    let bad_path = validate_root_org(Some("template-a"), "0.1");
    assert_eq!(
        bad_path.map_err(|e| e.key().to_string()).unwrap_err(),
        "server.organization.root_type_path_invalid"
    );
}

#[test]
fn 子组织模板继承或必须与父模板一致() {
    assert_eq!(
        inherit_child_template(None, "parent-template").as_deref(),
        Ok("parent-template")
    );
    assert_eq!(
        inherit_child_template(Some("parent-template"), "parent-template").as_deref(),
        Ok("parent-template")
    );
    assert_eq!(
        inherit_child_template(Some("other-template"), "parent-template")
            .map_err(|e| e.key().to_string())
            .unwrap_err(),
        "server.organization.type_path_mismatch"
    );
}

#[test]
fn 子路径按父模板子级顺序计算() {
    let levels = serde_json::json!({
        "公司": ["部门", "科室"],
        "部门": [],
        "科室": []
    });
    assert_eq!(
        allowed_child_paths(&levels, "公司", "0"),
        vec!["0.0", "0.1"]
    );
    assert!(allowed_child_paths(&levels, "部门", "0.0").is_empty());
}

fn csv_bundle(table: &str, cells: &[(&str, &str)]) -> TableBundle {
    let spec = spec::find_spec(table).unwrap_or_else(|| panic!("{table} 规格应存在"));
    TableBundle {
        spec,
        rows: vec![CsvRow {
            row_no: 1,
            cells: cells
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect(),
        }],
    }
}

#[test]
fn 所有房间引用目标都纳入预锁分类() {
    for spec in crate::spec::TABLE_SPECS {
        for column in spec.columns {
            let Col::Ref { db, target, .. } = column else {
                continue;
            };
            if *db != "room_id" {
                continue;
            }
            let covered = match target {
                Target::ByName { table: "rooms", .. }
                | Target::RoomScoped { .. }
                | Target::Device
                | Target::DeviceNic
                | Target::DeviceInterface
                | Target::DevicePort
                | Target::Position
                | Target::Endpoint { .. } => true,
                Target::ByName { .. }
                | Target::Cidr
                | Target::EmployeeInRoomOrg
                | Target::OrgPath
                | Target::TopologyConnection => false,
            };
            assert!(covered, "{} 的 room_id 引用未纳入房间预锁", spec.table);
        }
    }
}

#[test]
fn 房间预锁路径覆盖空间设备线路与布局引用() {
    let bundles = vec![
        csv_bundle("rooms", &[("name", "机房A"), ("room_type", "OFFICE")]),
        csv_bundle("workstations", &[("room_name", "机房A"), ("name", "工位1")]),
        csv_bundle("positions", &[("position", "机房A/机柜1/U1")]),
        csv_bundle("device_interfaces", &[("device", "机房A/交换机1")]),
        csv_bundle(
            "interface_ips",
            &[
                ("device", "机房D/交换机3"),
                ("interface_name", "eth0"),
                ("network_name", "区域/网段"),
                ("ip_address", "192.0.2.10"),
            ],
        ),
        csv_bundle(
            "topology_connections",
            &[
                ("source_device", "机房A/交换机1"),
                ("target_device", "机房B/交换机2"),
                ("source_port", "机房A/交换机1:Gi1/0/1"),
            ],
        ),
        csv_bundle(
            "cable_links",
            &[
                ("a_endpoint", "机房A/交换机1:Gi1/0/1"),
                ("b_endpoint", "机房B/机柜1/配线架/1"),
            ],
        ),
        csv_bundle(
            "workstation_layouts",
            &[("workstation", "机房C/工位1"), ("room_name", "机房C")],
        ),
    ];
    let names = collect_imported_room_names(&bundles);
    assert_eq!(
        names,
        HashSet::from([
            "机房A".to_string(),
            "机房B".to_string(),
            "机房C".to_string(),
            "机房D".to_string(),
        ])
    );
}

#[test]
fn 设备预锁覆盖devices行和所有设备引用列() {
    let bundles = vec![
        csv_bundle("devices", &[("room_name", "机房A"), ("name", "交换机1")]),
        csv_bundle(
            "device_interfaces",
            &[("device", "机房A/交换机1"), ("name", "Gi1/0/1")],
        ),
        csv_bundle(
            "topology_connections",
            &[
                ("source_device", "机房A/交换机1"),
                ("target_device", "机房B/交换机2"),
            ],
        ),
        csv_bundle(
            "topology_connection_members",
            &[
                ("device", "机房B/交换机2"),
                ("source_device", "机房A/交换机1"),
                ("target_device", "机房B/交换机2"),
            ],
        ),
    ];
    let paths = collect_imported_device_paths(&bundles);
    assert_eq!(paths.len(), 2);
    assert!(paths.contains("机房A/交换机1"));
    assert!(paths.contains("机房B/交换机2"));
}
