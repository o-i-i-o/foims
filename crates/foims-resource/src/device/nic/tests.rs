use super::*;

#[test]
fn test_validate_card_type_accepts_all_valid() {
    for card_type in ["pcie", "onboard", "usb", "virtual", "wwan", "wifi", "other"] {
        assert!(
            validate_card_type(card_type).is_ok(),
            "合法网卡类型 {card_type} 应通过校验"
        );
    }
}

#[test]
fn test_validate_card_type_rejects_invalid() {
    // 未收录值、大小写变体、空串均应返回 Validation 错误
    for invalid in ["", "PCIE", "pci-e", "pcie ", "bluetooth", "nvidia"] {
        let result = validate_card_type(invalid);
        let err = result
            .err()
            .unwrap_or_else(|| panic!("非法类型 {invalid:?} 应被拒绝"));
        assert!(
            matches!(err, AppError::Validation(_)),
            "应返回 Validation 错误，实际: {err}"
        );
    }
}

#[test]
fn test_validate_physical_type_accepts_all_valid() {
    for physical_type in [
        "rj45",
        "sfp",
        "sfp_plus",
        "sfp28",
        "qsfp_plus",
        "qsfp28",
        "wifi",
        "virtual",
        "other",
    ] {
        assert!(
            validate_physical_type(physical_type).is_ok(),
            "合法物理类型 {physical_type} 应通过校验"
        );
    }
}

#[test]
fn test_validate_physical_type_rejects_invalid() {
    // 常见别名（如 sfp+、QSFP28 大写）不收录，按非法处理
    for invalid in ["", "SFP", "sfp+", "QSFP28", "rj-45", "aix"] {
        let result = validate_physical_type(invalid);
        let err = result
            .err()
            .unwrap_or_else(|| panic!("非法类型 {invalid:?} 应被拒绝"));
        assert!(
            matches!(err, AppError::Validation(_)),
            "应返回 Validation 错误，实际: {err}"
        );
    }
}

#[test]
fn test_validate_interface_role_accepts_all_valid() {
    for role in ["management", "business", "loopback", "uplink", "other"] {
        assert!(
            validate_interface_role(role).is_ok(),
            "合法接口角色 {role} 应通过校验"
        );
    }
}

#[test]
fn test_validate_interface_role_rejects_invalid() {
    for invalid in ["", "Management", "mgmt", "business ", "downlink", "admin"] {
        let result = validate_interface_role(invalid);
        let err = result
            .err()
            .unwrap_or_else(|| panic!("非法角色 {invalid:?} 应被拒绝"));
        assert!(
            matches!(err, AppError::Validation(_)),
            "应返回 Validation 错误，实际: {err}"
        );
    }
}

#[test]
fn test_port_group_prefix_slash_names() {
    assert_eq!(port_group_prefix("xg1/0/0/1"), "xg1");
    assert_eq!(
        port_group_prefix("GigabitEthernet1/0/1"),
        "GigabitEthernet1"
    );
    assert_eq!(port_group_prefix("FortyGigE1/0/24"), "FortyGigE1");
}

#[test]
fn test_port_group_prefix_plain_names() {
    assert_eq!(port_group_prefix("eth0"), "eth");
    assert_eq!(port_group_prefix("eth10"), "eth");
    assert_eq!(port_group_prefix("Vlan-interface"), "Vlan-interface");
    assert_eq!(port_group_prefix("123"), "123");
    assert_eq!(port_group_prefix(""), "");
    // 首段为空的病态输入走去尾数字路径，结果仅影响分组展示
    assert_eq!(port_group_prefix("/0/1"), "/0/");
}

#[test]
fn test_validate_cards_not_empty() {
    let err = validate_cards_not_empty(&[])
        .err()
        .unwrap_or_else(|| panic!("空 cards 应被拒绝"));
    assert!(
        matches!(err, AppError::Validation(_)),
        "应返回 Validation 错误，实际: {err}"
    );

    // 非空配置（名称合法性由模型 validate 把关）直接放行
    let ok_item: NetworkCardSyncItem =
        serde_json::from_value(serde_json::json!({ "name": "网卡1" }))
            .unwrap_or_else(|e| panic!("合法网卡应反序列化成功: {e}"));
    assert!(validate_cards_not_empty(&[ok_item]).is_ok());
}
