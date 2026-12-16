use super::*;
use super::nodes::build_tree;

#[test]
fn test_build_tree_empty() {
    let tree = build_tree(&[], &HashMap::new()).expect("空树应构建成功");
    assert!(tree.is_empty());
}

#[test]
fn test_build_tree_single_root() {
    let root = Organization {
        id: Uuid::new_v4(),
        name: "总部".to_string(),
        type_path: "0".to_string(),
        parent_id: None,
        description: None,
        template_id: None,
        level_index: 0,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let levels = serde_json::json!({ "公司": [] });
    let template_id = Uuid::new_v4();
    let mut root = root;
    root.template_id = Some(template_id);
    let template_levels_map = HashMap::from([(template_id, levels)]);
    let tree = build_tree(std::slice::from_ref(&root), &template_levels_map)
        .expect("合法根节点应构建成功");
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].name, "总部");
    assert!(tree[0].children.is_empty());
}

#[test]
fn test_build_tree_with_children() {
    let root_id = Uuid::new_v4();
    let template_id = Uuid::new_v4();
    let root = Organization {
        id: root_id,
        name: "总部".to_string(),
        type_path: "0".to_string(),
        parent_id: None,
        description: None,
        template_id: Some(template_id),
        level_index: 0,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let child1 = Organization {
        id: Uuid::new_v4(),
        name: "一号楼".to_string(),
        type_path: "0.0".to_string(),
        parent_id: Some(root_id),
        description: None,
        template_id: Some(template_id),
        level_index: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let child2 = Organization {
        id: Uuid::new_v4(),
        name: "二号楼".to_string(),
        type_path: "0.1".to_string(),
        parent_id: Some(root_id),
        description: None,
        template_id: Some(template_id),
        level_index: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    let levels = serde_json::json!({ "公司": ["一号楼", "二号楼"], "一号楼": [], "二号楼": [] });
    let template_levels_map = HashMap::from([(template_id, levels)]);
    let tree = build_tree(&[root, child1, child2], &template_levels_map)
        .expect("多兄弟节点应按索引正常解析");
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].children.len(), 2);
    assert!(
        tree[0]
            .children
            .iter()
            .any(|node| node.org_type == "一号楼")
    );
    assert!(
        tree[0]
            .children
            .iter()
            .any(|node| node.org_type == "二号楼")
    );
}

#[test]
fn test_hierarchy_depth_limit() {
    const {
        assert!(MAX_ORG_DEPTH >= 5);
    }
}

#[test]
fn test_child_type_path() {
    assert_eq!(child_type_path("0", 0), "0.0");
    assert_eq!(child_type_path("0", 1), "0.1");
    assert_eq!(child_type_path("0.1", 2), "0.1.2");
}

#[test]
fn 名称与描述归一化() {
    let mut name = "  研发部\t".to_string();
    normalize_name(&mut name);
    assert_eq!(name, "研发部");
    assert_eq!(blank_to_none(Some("  ".to_string())), None);
    assert_eq!(
        blank_to_none(Some(" 描述 ".to_string())),
        Some("描述".to_string())
    );

    // 缺省、null、空串和文本分别保持更新 SQL 所需的三态语义。
    assert_eq!(normalize_description_patch(None), None);
    assert_eq!(normalize_description_patch(Some(None)), Some(None));
    assert_eq!(
        normalize_description_patch(Some(Some("  ".to_string()))),
        Some(None)
    );
    assert_eq!(
        normalize_description_patch(Some(Some(" 说明 ".to_string()))),
        Some(Some("说明".to_string()))
    );
}

#[test]
fn 删除锁与存在性检查使用预期_sql() {
    assert!(LOCK_ORGANIZATION_SQL.contains("SELECT id FROM organizations"));
    assert!(LOCK_ORGANIZATION_SQL.contains("FOR UPDATE"));
    for sql in [CHILDREN_EXIST_SQL, ROOMS_EXIST_SQL, EMPLOYEES_EXIST_SQL] {
        assert!(sql.starts_with("SELECT EXISTS(SELECT 1 FROM"));
        assert!(!sql.contains("COUNT(*)"));
    }
    assert!(is_foreign_key_violation_code(Some("23503")));
    assert!(!is_foreign_key_violation_code(Some("23505")));
    assert!(!is_foreign_key_violation_code(None));
    assert_eq!(
        map_delete_organization_error(sqlx::Error::RowNotFound).status_code(),
        axum::http::StatusCode::NOT_FOUND
    );
}
