//! 设备、模板与 SNMP/LLDP 模型的序列化/校验测试。

use chrono::Utc;
use uuid::Uuid;
use validator::Validate;

use super::*;

fn valid_device_create_json() -> serde_json::Value {
    serde_json::json!({
        "name": "核心交换机",
        "device_type": "switch",
        "hostname": "core-sw-01",
        "room_id": Uuid::new_v4(),
        "brand": "H3C",
        "model": "S6520",
        "seller": "代理商",
        "snmp_version": "v2c",
        "snmp_community": "public",
        "snmp_port": 161,
        "description": "核心设备",
        "save_as_template": false
    })
}

#[test]
fn test_device_create_valid() -> Result<(), serde_json::Error> {
    let req: DeviceCreate = serde_json::from_value(valid_device_create_json())?;
    assert!(req.validate().is_ok());
    assert_eq!(req.device_type.as_deref(), Some("switch"));
    Ok(())
}

#[test]
fn test_device_create_invalid_device_type() -> Result<(), serde_json::Error> {
    // device_type 走自定义校验，非法值拒绝；None 则跳过
    let mut json = valid_device_create_json();
    json["device_type"] = serde_json::json!("hypervisor");
    let req: DeviceCreate = serde_json::from_value(json)?;
    let Err(errors) = req.validate() else {
        panic!("非法设备类型应被拒绝");
    };
    assert!(errors.errors().contains_key("device_type"));

    let mut none_json = valid_device_create_json();
    none_json["device_type"] = serde_json::Value::Null;
    let none_req: DeviceCreate = serde_json::from_value(none_json)?;
    assert!(none_req.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_create_name_and_hostname_invalid() -> Result<(), serde_json::Error> {
    let mut json = valid_device_create_json();
    json["name"] = serde_json::json!("");
    json["hostname"] = serde_json::json!("H".repeat(101));
    let req: DeviceCreate = serde_json::from_value(json)?;
    let Err(errors) = req.validate() else {
        panic!("空名称与超长主机名应被拒绝");
    };
    assert!(errors.errors().contains_key("name"));
    assert!(errors.errors().contains_key("hostname"));
    Ok(())
}

#[test]
fn test_device_names_trim_and_reject_blank() -> Result<(), serde_json::Error> {
    let mut json = valid_device_create_json();
    json["name"] = serde_json::json!("  核心交换机  ");
    let trimmed: DeviceCreate = serde_json::from_value(json)?;
    assert_eq!(trimmed.name, "核心交换机");

    for blank in ["   ", "\t\n"] {
        let mut invalid = valid_device_create_json();
        invalid["name"] = serde_json::json!(blank);
        let req: DeviceCreate = serde_json::from_value(invalid)?;
        assert!(req.validate().is_err(), "纯空白设备名应拒绝: {blank:?}");
    }

    let update: DeviceUpdate = serde_json::from_value(serde_json::json!({ "name": " 新名称 " }))?;
    assert_eq!(update.name.as_deref(), Some("新名称"));
    let blank_update: DeviceUpdate = serde_json::from_value(serde_json::json!({ "name": "  " }))?;
    assert!(blank_update.validate().is_err());
    Ok(())
}

#[test]
fn test_device_update_null_clears_optional_uuid() -> Result<(), serde_json::Error> {
    // workstation_id / position_id 双层 Option：null → Some(None) 清除绑定
    use serde::de::Error as _;
    let req: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "workstation_id": null,
        "position_id": "550e8400-e29b-41d4-a716-446655440000"
    }))?;
    assert_eq!(req.workstation_id, Some(None));
    let expected = Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000")
        .map_err(serde_json::Error::custom)?;
    assert_eq!(req.position_id, Some(Some(expected)));
    Ok(())
}

#[test]
fn test_device_update_missing_optional_uuid_is_none() -> Result<(), serde_json::Error> {
    // 字段缺失 → None（不修改）
    let req: DeviceUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(req.workstation_id, None);
    assert_eq!(req.position_id, None);
    assert!(req.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_update_text_fields_three_states() -> Result<(), serde_json::Error> {
    // 文本字段双层 Option：缺失 → None（不修改）
    let missing: DeviceUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(missing.hostname, None);
    assert_eq!(missing.snmp_community, None);
    assert_eq!(missing.description, None);
    assert!(missing.validate().is_ok());

    // JSON null → Some(None)（清空，SET NULL）
    let cleared: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "hostname": null,
        "snmp_community": null,
        "snmp_username": null,
        "snmp_auth_protocol": null,
        "snmp_auth_password": null,
        "snmp_priv_protocol": null,
        "snmp_priv_password": null,
        "description": null
    }))?;
    assert_eq!(cleared.hostname, Some(None));
    assert_eq!(cleared.snmp_community, Some(None));
    assert_eq!(cleared.description, Some(None));
    assert!(cleared.validate().is_ok());

    // JSON 值 → Some(Some(v))（设置新值）
    let set: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "hostname": "core-sw-01",
        "description": "核心设备"
    }))?;
    assert_eq!(set.hostname, Some(Some("core-sw-01".to_string())));
    assert_eq!(set.description, Some(Some("核心设备".to_string())));
    assert!(set.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_update_template_and_text_three_states() -> Result<(), serde_json::Error> {
    let template_id = Uuid::new_v4();
    let missing: DeviceUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(missing.template_id, None);
    assert_eq!(missing.brand, None);
    assert_eq!(missing.model, None);
    assert_eq!(missing.serial_number, None);
    assert_eq!(missing.seller, None);

    let cleared: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "template_id": null,
        "brand": null,
        "model": null,
        "serial_number": null,
        "seller": null
    }))?;
    assert_eq!(cleared.template_id, Some(None));
    assert_eq!(cleared.brand, Some(None));
    assert_eq!(cleared.model, Some(None));
    assert_eq!(cleared.serial_number, Some(None));
    assert_eq!(cleared.seller, Some(None));

    let set: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "template_id": template_id,
        "brand": "H3C",
        "model": "S6520",
        "serial_number": "",
        "seller": "代理商"
    }))?;
    assert_eq!(set.template_id, Some(Some(template_id)));
    assert_eq!(set.brand, Some(Some("H3C".to_string())));
    assert_eq!(set.model, Some(Some("S6520".to_string())));
    assert_eq!(set.serial_number, Some(Some(String::new())));
    assert_eq!(set.seller, Some(Some("代理商".to_string())));
    assert!(set.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_update_double_option_length_validated() -> Result<(), serde_json::Error> {
    for (field, value) in [
        ("brand", "b".repeat(51)),
        ("model", "m".repeat(101)),
        ("serial_number", "s".repeat(101)),
        ("seller", "s".repeat(51)),
    ] {
        let req: DeviceUpdate = serde_json::from_value(serde_json::json!({ field: value }))?;
        let Err(errors) = req.validate() else {
            panic!("{field} 超长应被拒绝");
        };
        assert!(errors.errors().contains_key(field), "应校验 {field}");
    }
    Ok(())
}

#[test]
fn test_device_power_watts_three_states() -> Result<(), serde_json::Error> {
    // 创建路径：缺省/null 均为 None（未记录），数值经范围校验
    let missing: DeviceCreate = serde_json::from_value(valid_device_create_json())?;
    assert_eq!(missing.power_watts, None);

    let set: DeviceCreate = serde_json::from_value(serde_json::json!({
        "name": "核心交换机",
        "room_id": Uuid::new_v4(),
        "power_watts": 350
    }))?;
    assert_eq!(set.power_watts, Some(350));
    assert!(set.validate().is_ok());

    let bad: DeviceCreate = serde_json::from_value(serde_json::json!({
        "name": "核心交换机",
        "room_id": Uuid::new_v4(),
        "power_watts": -1
    }))?;
    let Err(errors) = bad.validate() else {
        panic!("负功耗应被拒绝");
    };
    assert!(errors.errors().contains_key("power_watts"));

    // 更新路径双层 Option：缺失不修改、null 清空、数值设置新值
    let empty: DeviceUpdate = serde_json::from_value(serde_json::json!({}))?;
    assert_eq!(empty.power_watts, None);

    let cleared: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "power_watts": null
    }))?;
    assert_eq!(cleared.power_watts, Some(None));
    assert!(cleared.validate().is_ok());

    let bad_update: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "power_watts": 10_000_001
    }))?;
    let Err(errors) = bad_update.validate() else {
        panic!("超上限功耗应被拒绝");
    };
    assert!(errors.errors().contains_key("power_watts"));
    Ok(())
}

#[test]
fn test_device_update_double_option_length_enforced() -> Result<(), serde_json::Error> {
    // 双层 Option 的长度经 custom 函数校验：超长 hostname 拒绝
    let req: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "hostname": "H".repeat(101)
    }))?;
    let Err(errors) = req.validate() else {
        panic!("超长 hostname 应被拒绝");
    };
    assert!(errors.errors().contains_key("hostname"));

    // null（清除）合法
    let null_host: DeviceUpdate = serde_json::from_value(serde_json::json!({ "hostname": null }))?;
    assert!(null_host.validate().is_ok());
    Ok(())
}

#[test]
fn test_device_create_invalid_snmp_version() -> Result<(), serde_json::Error> {
    // snmp_version 仅允许 v1/v2c/v3（VARCHAR(3)，DB 侧有 CHECK 约束兜底，应用层同步拦截）
    let mut json = valid_device_create_json();
    json["snmp_version"] = serde_json::json!("version3");
    let req: DeviceCreate = serde_json::from_value(json)?;
    let Err(errors) = req.validate() else {
        panic!("非法 SNMP 版本应被拒绝");
    };
    assert!(errors.errors().contains_key("snmp_version"));

    // 合法枚举值通过
    for ok in ["v1", "v2c", "v3"] {
        let mut json = valid_device_create_json();
        json["snmp_version"] = serde_json::json!(ok);
        let req: DeviceCreate = serde_json::from_value(json)?;
        assert!(req.validate().is_ok(), "版本 {ok} 应合法");
    }
    Ok(())
}

#[test]
fn test_device_update_invalid_fields() -> Result<(), serde_json::Error> {
    let req: DeviceUpdate = serde_json::from_value(serde_json::json!({
        "name": "",
        "device_type": "unknown_type"
    }))?;
    let Err(errors) = req.validate() else {
        panic!("非法设备更新应被拒绝");
    };
    assert!(errors.errors().contains_key("name"));
    assert!(errors.errors().contains_key("device_type"));
    Ok(())
}

#[test]
fn test_snmp_test_request_deserialize() -> Result<(), serde_json::Error> {
    let req: SnmpTestRequest = serde_json::from_value(serde_json::json!({
        "ip_address": "192.168.1.10",
        "snmp_version": "3",
        "snmp_port": 1610
    }))?;
    assert_eq!(req.ip_address.as_deref(), Some("192.168.1.10"));
    assert_eq!(req.device_id, None);
    Ok(())
}

#[test]
fn test_neighbor_entry_serde_roundtrip() -> Result<(), serde_json::Error> {
    let entry = NeighborEntry {
        ip_address: "192.168.1.10".to_string(),
        mac_address: "aa:bb:cc:dd:ee:ff".to_string(),
        interface: Some("G1/0/1".to_string()),
        if_index: Some(1),
        vlan_id: Some(100),
    };
    let first = serde_json::to_value(&entry)?;
    let back: NeighborEntry = serde_json::from_value(first.clone())?;
    let second = serde_json::to_value(&back)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn test_lldp_neighbor_serde_roundtrip() -> Result<(), serde_json::Error> {
    let neighbor = LldpNeighbor {
        local_port: "G1/0/24".to_string(),
        rem_index: 7,
        neighbor_chassis_id: Some("aa:bb:cc:dd:ee:ff".to_string()),
        neighbor_port_id: None,
        neighbor_port_desc: None,
        neighbor_sys_name: Some("core-sw-01".to_string()),
        neighbor_sys_desc: None,
        neighbor_mgmt_address: Some("10.0.0.1".to_string()),
    };
    let first = serde_json::to_value(&neighbor)?;
    let back: LldpNeighbor = serde_json::from_value(first.clone())?;
    let second = serde_json::to_value(&back)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn test_update_device_template_request_validation() -> Result<(), serde_json::Error> {
    let ok: UpdateDeviceTemplateRequest = serde_json::from_value(serde_json::json!({
        "name": "核心交换机模板",
        "device_type": "switch"
    }))?;
    assert!(ok.validate().is_ok());

    let bad: UpdateDeviceTemplateRequest = serde_json::from_value(serde_json::json!({
        "name": "",
        "device_type": ""
    }))?;
    let Err(errors) = bad.validate() else {
        panic!("空模板名称应被拒绝");
    };
    assert!(errors.errors().contains_key("name"));
    assert!(errors.errors().contains_key("device_type"));

    // 非白名单类型拒绝（与 DeviceCreate 同口径），长度校验已由白名单取代
    let bad_type: UpdateDeviceTemplateRequest = serde_json::from_value(serde_json::json!({
        "name": "模板",
        "device_type": "hypervisor"
    }))?;
    let Err(errors) = bad_type.validate() else {
        panic!("非法模板设备类型应被拒绝");
    };
    assert!(errors.errors().contains_key("device_type"));
    Ok(())
}

#[test]
fn test_device_create_cards_nested_validation() -> Result<(), serde_json::Error> {
    // nested 校验生效：cards 内网口的非法 IP 应使整个 DeviceCreate 校验失败
    let mut json = valid_device_create_json();
    json["cards"] = serde_json::json!([
        { "name": "eth0", "ports": [{ "name": "eth0", "ips": [{ "ip_address": "bad-ip" }] }] }
    ]);
    let req: DeviceCreate = serde_json::from_value(json)?;
    let Err(errors) = req.validate() else {
        panic!("嵌套链非法 IP 应被拒绝");
    };
    assert!(errors.errors().contains_key("cards"), "错误应挂在 cards 上");
    Ok(())
}

#[test]
fn test_device_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
    let device = Device {
        id: Uuid::new_v4(),
        name: "核心交换机".to_string(),
        hostname: Some("core-sw-01".to_string()),
        device_type: "switch".to_string(),
        brand: Some("H3C".to_string()),
        model: Some("S6520".to_string()),
        serial_number: None,
        workstation_id: None,
        position_id: None,
        room_id: Uuid::new_v4(),
        template_id: None,
        seller: None,
        snmp_version: Some("2c".to_string()),
        snmp_community: Some("public".to_string()),
        snmp_username: None,
        snmp_auth_protocol: None,
        snmp_auth_password: None,
        snmp_priv_protocol: None,
        snmp_priv_password: None,
        snmp_port: Some(161),
        ipmi_username: None,
        ipmi_password: None,
        ipmi_port: None,
        ipmi_auth_algo: None,
        power_watts: Some(350),
        description: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let first = serde_json::to_value(&device)?;
    let back: Device = serde_json::from_value(first.clone())?;
    let second = serde_json::to_value(&back)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn test_device_with_details_serde_roundtrip() -> Result<(), serde_json::Error> {
    let details = DeviceWithDetails {
        id: Uuid::new_v4(),
        name: "服务器".to_string(),
        hostname: None,
        device_type: "server".to_string(),
        brand: None,
        model: None,
        serial_number: None,
        workstation_id: None,
        workstation_name: Some("工位 1".to_string()),
        position_id: None,
        room_id: Uuid::new_v4(),
        room_name: Some("机房".to_string()),
        cabinet_id: None,
        cabinet_name: None,
        start_u: Some(1),
        end_u: Some(4),
        template_id: None,
        template_name: None,
        seller: None,
        snmp_version: None,
        snmp_community: None,
        snmp_username: None,
        snmp_auth_protocol: None,
        snmp_auth_password: None,
        snmp_priv_protocol: None,
        snmp_priv_password: None,
        snmp_port: None,
        ipmi_username: None,
        ipmi_password: None,
        ipmi_port: None,
        ipmi_auth_algo: None,
        power_watts: None,
        description: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let first = serde_json::to_value(&details)?;
    let back: DeviceWithDetails = serde_json::from_value(first.clone())?;
    let second = serde_json::to_value(&back)?;
    assert_eq!(first, second);
    Ok(())
}
