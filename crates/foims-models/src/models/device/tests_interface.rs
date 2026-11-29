//! 网卡与统一端口模型的序列化/校验测试。

use validator::Validate;

use super::*;

#[test]
fn test_network_card_create_valid_and_invalid() -> Result<(), serde_json::Error> {
    let ok: NetworkCardCreate = serde_json::from_value(serde_json::json!({
        "name": "eth0",
        "card_type": "onboard",
        "description": "板载网卡"
    }))?;
    assert!(ok.validate().is_ok());

    let bad: NetworkCardCreate = serde_json::from_value(serde_json::json!({ "name": "" }))?;
    let Err(errors) = bad.validate() else {
        panic!("空网卡名应被拒绝");
    };
    assert!(errors.errors().contains_key("name"));
    Ok(())
}

#[test]
fn test_network_card_update_description_three_states() -> Result<(), serde_json::Error> {
    // 字段缺失 → None（不修改）
    let missing: NetworkCardUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(missing.description, None);

    // JSON null → Some(None)（清除描述）
    let null_desc: NetworkCardUpdate = serde_json::from_value(serde_json::json!({
        "description": null
    }))?;
    assert_eq!(null_desc.description, Some(None));

    // JSON 值 → Some(Some(v))（设置新描述）
    let set_desc: NetworkCardUpdate = serde_json::from_value(serde_json::json!({
        "description": "新描述"
    }))?;
    assert_eq!(set_desc.description, Some(Some("新描述".to_string())));
    assert!(set_desc.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_interface_create_mac_too_long() -> Result<(), serde_json::Error> {
    let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
        "name": "eth0",
        "mac_address": "AA:BB:CC:DD:EE:FF:00:11"
    }))?;
    let Err(errors) = req.validate() else {
        panic!("超长 MAC 应被拒绝");
    };
    assert!(errors.errors().contains_key("mac_address"));
    Ok(())
}

#[test]
fn test_device_interface_create_mac_format() -> Result<(), serde_json::Error> {
    // 合法格式：冒号 / 横线分隔的 6 组十六进制（大小写均可）
    for ok_mac in [
        "AA:BB:CC:DD:EE:FF",
        "aa-bb-cc-dd-ee-ff",
        "00:11:22:33:44:55",
    ] {
        let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
            "name": "eth0",
            "mac_address": ok_mac
        }))?;
        assert!(req.validate().is_ok(), "MAC {ok_mac} 应合法");
    }
    // 非法格式：组数不足 / 非十六进制 / 空串 / 含 IP 样式点分
    for bad_mac in [
        "AA:BB:CC",
        "AA:BB:CC:DD:EE:GG",
        "",
        "192.168.1.1",
        "aa::bb:cc:dd:ee",
    ] {
        let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
            "name": "eth0",
            "mac_address": bad_mac
        }))?;
        let Err(errors) = req.validate() else {
            panic!("MAC {bad_mac:?} 应被拒绝");
        };
        assert!(
            errors.errors().contains_key("mac_address"),
            "MAC {bad_mac:?}"
        );
    }
    // 缺省（None）不做格式校验
    let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({ "name": "eth0" }))?;
    assert!(req.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_interface_create_valid() -> Result<(), serde_json::Error> {
    let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
        "name": "eth0",
        "physical_type": "rj45",
        "interface_role": "management",
        "mac_address": "AA:BB:CC:DD:EE:FF",
        "vlan_id": 10
    }))?;
    assert!(req.validate().is_ok());
    assert_eq!(req.device_managed, None, "未显式指定时缺省不托管");
    Ok(())
}

#[test]
fn test_device_interface_create_snmp_port_defaults() -> Result<(), serde_json::Error> {
    // 端口模态框/SNMP 来源：仅携带名称与端口属性，托管标记缺省
    let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
        "name": "xg1/0/0/1",
        "port_type": "access",
        "status": "up"
    }))?;
    assert!(req.validate().is_ok());
    assert_eq!(req.nic_id, None, "网卡由后端按名称前缀自动生成");
    Ok(())
}

#[test]
fn test_device_interface_update_null_semantics() -> Result<(), serde_json::Error> {
    // mac_address 与 description 均为双层 Option：null 表示清除
    let req: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "mac_address": null,
        "description": "新描述"
    }))?;
    assert_eq!(req.mac_address, Some(None));
    assert_eq!(req.description, Some(Some("新描述".to_string())));
    assert_eq!(req.device_managed, None, "字段缺失表示不修改托管标记");
    assert!(req.validate().is_ok());

    // 字段全部缺失 → 双层均为 None
    let empty: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(empty.mac_address, None);
    assert_eq!(empty.description, None);
    assert_eq!(empty.speed, None);
    Ok(())
}

#[test]
fn test_device_interface_update_invalid() -> Result<(), serde_json::Error> {
    // 名称超长拒绝
    let req: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "name": "N".repeat(51)
    }))?;
    let Err(errors) = req.validate() else {
        panic!("非法接口更新应被拒绝");
    };
    assert!(errors.errors().contains_key("name"));
    Ok(())
}

#[test]
fn test_device_interface_update_mac_length_enforced() -> Result<(), serde_json::Error> {
    // 修复后：双层 Option 的长度经 custom 函数校验，超长 MAC 被拒绝
    let req: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "mac_address": "M".repeat(21)
    }))?;
    let Err(errors) = req.validate() else {
        panic!("超长 MAC 应被拒绝");
    };
    assert!(errors.errors().contains_key("mac_address"));

    // null（清除）合法
    let null_mac: DeviceInterfaceUpdate =
        serde_json::from_value(serde_json::json!({ "mac_address": null }))?;
    assert!(null_mac.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_interface_update_speed_length_enforced() -> Result<(), serde_json::Error> {
    // 双层 Option 的速率长度校验：超长拒绝、null 清除合法
    let req: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "speed": "S".repeat(21)
    }))?;
    let Err(errors) = req.validate() else {
        panic!("超长速率应被拒绝");
    };
    assert!(errors.errors().contains_key("speed"));

    let null_speed: DeviceInterfaceUpdate =
        serde_json::from_value(serde_json::json!({ "speed": null }))?;
    assert_eq!(null_speed.speed, Some(None));
    assert!(null_speed.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_interface_vlan_id_range() -> Result<(), serde_json::Error> {
    // 创建路径：vlan_id / native_vlan_id 仅允许 1..=4094
    for bad_vlan in [0i32, -1, 4095] {
        let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
            "name": "eth0",
            "vlan_id": bad_vlan
        }))?;
        let Err(errors) = req.validate() else {
            panic!("vlan_id={bad_vlan} 应被拒绝");
        };
        assert!(errors.errors().contains_key("vlan_id"));

        let req: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
            "name": "eth0",
            "native_vlan_id": bad_vlan
        }))?;
        let Err(errors) = req.validate() else {
            panic!("native_vlan_id={bad_vlan} 应被拒绝");
        };
        assert!(errors.errors().contains_key("native_vlan_id"));
    }
    let ok: DeviceInterfaceCreate = serde_json::from_value(serde_json::json!({
        "name": "eth0",
        "vlan_id": 1,
        "native_vlan_id": 4094
    }))?;
    assert!(ok.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_interface_update_vlan_id_range() -> Result<(), serde_json::Error> {
    // 更新路径：vlan_id 与 native_vlan_id 均为双层 Option，数值均限 1..=4094
    let bad: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "vlan_id": 4096
    }))?;
    let Err(errors) = bad.validate() else {
        panic!("vlan_id=4096 应被拒绝");
    };
    assert!(errors.errors().contains_key("vlan_id"));

    let bad_trunk: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "native_vlan_id": 0
    }))?;
    let Err(errors) = bad_trunk.validate() else {
        panic!("native_vlan_id=0 应被拒绝");
    };
    assert!(errors.errors().contains_key("native_vlan_id"));

    // null 清除（Some(None)）与缺失（None）均跳过校验
    let null_vlan: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "vlan_id": null
    }))?;
    assert_eq!(null_vlan.vlan_id, Some(None));
    assert!(null_vlan.validate().is_ok());

    let null_trunk: DeviceInterfaceUpdate = serde_json::from_value(serde_json::json!({
        "native_vlan_id": null
    }))?;
    assert_eq!(null_trunk.native_vlan_id, Some(None));
    assert!(null_trunk.validate().is_ok());
    Ok(())
}
