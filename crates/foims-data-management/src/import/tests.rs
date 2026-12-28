//! 导入规格引用合法性、UUID 别名解析与组织路径校验的回归测试。

use super::locks::collect_ref_values;
use super::organization::{allowed_child_paths, inherit_child_template, validate_root_org};
use super::resolve::{Resolver, parse_own_uuid};
use super::rows::{detect_by_header, ensure_header_matches};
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
fn 所有引用目标表均存在于规格表() {
    for spec in crate::spec::TABLE_SPECS {
        for column in spec.columns {
            let Col::Ref { csv, target, .. } = column else {
                continue;
            };
            assert!(
                csv.ends_with("_uuid"),
                "表 {} 引用列 {} 应以 _uuid 结尾",
                spec.table,
                csv
            );
            match target {
                Target::Table(table) => {
                    assert!(
                        crate::spec::find_spec(table).is_some(),
                        "表 {} 引用了未知目标表 {table}",
                        spec.table
                    );
                }
                Target::Endpoint { type_col } => {
                    assert!(
                        spec.columns.iter().any(|column| matches!(
                            column,
                            Col::Plain(name) if name == type_col
                        )),
                        "表 {} 端点类型列 {type_col} 不是普通列",
                        spec.table
                    );
                }
            }
        }
    }
}

#[test]
fn 收集指向房间与设备的引用原始值() {
    let room_uuid = "11111111-1111-1111-1111-111111111111";
    let device_uuid = "22222222-2222-2222-2222-222222222222";
    let bundles = vec![
        csv_bundle("workstations", &[("room_uuid", room_uuid)]),
        csv_bundle("cabinets", &[("room_uuid", room_uuid)]),
        csv_bundle("device_interfaces", &[("device_uuid", device_uuid)]),
        csv_bundle(
            "topology_connections",
            &[
                ("source_device_uuid", device_uuid),
                ("target_device_uuid", device_uuid),
            ],
        ),
    ];
    let rooms = collect_ref_values(&bundles, "rooms");
    assert_eq!(rooms.len(), 2);
    assert!(rooms.iter().all(|value| value == room_uuid));
    let devices = collect_ref_values(&bundles, "devices");
    assert_eq!(devices.len(), 3);
    assert!(devices.iter().all(|value| value == device_uuid));
}

#[test]
fn 本级uuid为空或规范化合法值() {
    let row = |value: &str| {
        std::iter::once(("uuid".to_string(), value.to_string())).collect::<HashMap<_, _>>()
    };
    assert_eq!(
        parse_own_uuid(&row(""), "rooms", 1).expect("空值允许"),
        None
    );
    assert_eq!(
        parse_own_uuid(&row("AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA"), "rooms", 1)
            .expect("大写 UUID 规范化"),
        Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_string())
    );
    let invalid = parse_own_uuid(&row("not-a-uuid"), "rooms", 1);
    assert!(invalid.is_err(), "非法 UUID 必须拒绝");
}

#[test]
fn 别名映射到新生成主键() {
    let mut resolver = Resolver::new();
    let old = "11111111-1111-1111-1111-111111111111";
    let new = "22222222-2222-2222-2222-222222222222";
    resolver.register_alias(old, new);
    // 别名在目标存在性查询前短路，纯内存即可验证映射逻辑
    assert_eq!(resolver.registered_alias(old), Some(new.to_string()));
    assert_eq!(resolver.registered_alias(new), None);
}

#[test]
fn 导出表头含uuid且导入兼容省略uuid() {
    for spec in crate::spec::TABLE_SPECS {
        let exported: Vec<String> = crate::spec::headers(spec)
            .into_iter()
            .map(str::to_string)
            .collect();
        ensure_header_matches(&exported, spec).expect("含 uuid 的导出表头必须可导入");
        assert_eq!(
            detect_by_header(&exported).expect("按表头识别").table,
            spec.table
        );
        let without_uuid = exported[1..].to_vec();
        ensure_header_matches(&without_uuid, spec).expect("省略 uuid 的表头必须可导入");
        assert_eq!(
            detect_by_header(&without_uuid).expect("按表头识别").table,
            spec.table
        );
    }
}
