//! 机柜领域模型：机柜行模型、创建/更新请求，及聚合机位、配线架与功耗
//! 统计的详情响应。

use super::room::PositionBrief;
use super::workstation::PatchPanelBrief;
use crate::models::{deserialize_trimmed_name, deserialize_trimmed_name_option};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct Cabinet {
    pub id: Uuid,
    pub name: String,
    pub room_id: Uuid,
    pub capacity: i32,
    /// 机柜总功率上限（瓦，None=不限制）
    pub total_power_watts: Option<i32>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct CabinetWithNetworks {
    pub id: Uuid,
    pub name: String,
    pub room_id: Uuid,
    pub room_name: Option<String>,
    pub capacity: i32,
    /// 机柜总功率上限（瓦，None=不限制）
    pub total_power_watts: Option<i32>,
    /// 柜内设备功耗之和（瓦，含未挂机位的设备为 0）
    pub allocated_power_watts: i64,
    pub position_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub positions: Option<Vec<PositionBrief>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch_panels: Option<Vec<PatchPanelBrief>>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct CabinetCreate {
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(min = 1, max = 50, message = "server.cabinet.validation.name_length"))]
    #[validate(custom(function = "crate::models::validate_path_name"))]
    pub name: String,
    pub room_id: Uuid,
    #[validate(range(
        min = 1,
        max = 48,
        message = "server.cabinet.validation.capacity_range"
    ))]
    pub capacity: i32,
    /// 机柜总功率上限（瓦，0..=10_000_000；缺省/null=不限制）
    #[validate(custom(
        function = "crate::models::validate_power_watts",
        message = "server.common.validation.power_range"
    ))]
    pub total_power_watts: Option<i32>,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct CabinetUpdate {
    #[serde(default, deserialize_with = "deserialize_trimmed_name_option")]
    #[validate(length(min = 1, max = 50, message = "server.cabinet.validation.name_length"))]
    #[validate(custom(function = "crate::models::validate_path_name_option"))]
    pub name: Option<String>,
    pub room_id: Option<Uuid>,
    #[validate(range(
        min = 1,
        max = 48,
        message = "server.cabinet.validation.capacity_range"
    ))]
    pub capacity: Option<i32>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（即不设上限）、值设置新值；
    /// 设置新值时柜内设备功耗之和不得超过该值
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_power_watts",
        message = "server.common.validation.power_range"
    ))]
    pub total_power_watts: Option<Option<i32>>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（SET NULL）、值设置新值
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::Validate;

    #[test]
    fn test_cabinet_create_valid() -> Result<(), serde_json::Error> {
        let req: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": "A 机柜",
            "room_id": Uuid::new_v4(),
            "capacity": 42,
            "description": "主机柜"
        }))?;
        assert!(req.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_cabinet_names_trimmed_and_blank_rejected() -> Result<(), serde_json::Error> {
        let create: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": " A 机柜 ",
            "room_id": Uuid::new_v4(),
            "capacity": 42
        }))?;
        assert!(create.validate().is_ok());
        assert_eq!(create.name, "A 机柜");

        let update: CabinetUpdate =
            serde_json::from_value(serde_json::json!({ "name": " B 机柜\t" }))?;
        assert!(update.validate().is_ok());
        assert_eq!(update.name.as_deref(), Some("B 机柜"));

        let blank: CabinetUpdate = serde_json::from_value(serde_json::json!({ "name": " \n " }))?;
        assert!(blank.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_cabinet_create_capacity_range() -> Result<(), serde_json::Error> {
        // 容量边界：1 与 48 合法；0 与 49 非法
        for capacity in [1, 48] {
            let req: CabinetCreate = serde_json::from_value(serde_json::json!({
                "name": "A 机柜",
                "room_id": Uuid::new_v4(),
                "capacity": capacity
            }))?;
            assert!(req.validate().is_ok(), "容量 {capacity} 应合法");
        }
        for capacity in [0, 49, -1] {
            let req: CabinetCreate = serde_json::from_value(serde_json::json!({
                "name": "A 机柜",
                "room_id": Uuid::new_v4(),
                "capacity": capacity
            }))?;
            let Err(errors) = req.validate() else {
                panic!("容量 {capacity} 应被拒绝");
            };
            assert!(errors.errors().contains_key("capacity"));
        }
        Ok(())
    }

    #[test]
    fn test_cabinet_create_name_length() -> Result<(), serde_json::Error> {
        let req: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": "",
            "room_id": Uuid::new_v4(),
            "capacity": 42
        }))?;
        let Err(errors) = req.validate() else {
            panic!("空机柜名应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        Ok(())
    }

    #[test]
    fn test_cabinet_update_valid_and_invalid() -> Result<(), serde_json::Error> {
        // 全缺省通过
        let empty: CabinetUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert!(empty.validate().is_ok());
        assert_eq!(empty.description, None, "字段缺失表示不修改");

        // 容量越界拒绝
        let bad: CabinetUpdate = serde_json::from_value(serde_json::json!({ "capacity": 100 }))?;
        let Err(errors) = bad.validate() else {
            panic!("超界容量应被拒绝");
        };
        assert!(errors.errors().contains_key("capacity"));
        Ok(())
    }

    #[test]
    fn test_cabinet_power_watts_validation() -> Result<(), serde_json::Error> {
        // 创建路径：缺省=不限制，负数/超上限拒绝
        let ok: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": "A 机柜",
            "room_id": Uuid::new_v4(),
            "capacity": 42
        }))?;
        assert_eq!(ok.total_power_watts, None);

        let set: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": "A 机柜",
            "room_id": Uuid::new_v4(),
            "capacity": 42,
            "total_power_watts": 10000
        }))?;
        assert_eq!(set.total_power_watts, Some(10000));
        assert!(set.validate().is_ok());

        let bad: CabinetCreate = serde_json::from_value(serde_json::json!({
            "name": "A 机柜",
            "room_id": Uuid::new_v4(),
            "capacity": 42,
            "total_power_watts": -1
        }))?;
        let Err(errors) = bad.validate() else {
            panic!("负总功率应被拒绝");
        };
        assert!(errors.errors().contains_key("total_power_watts"));

        // 更新路径双层 Option：缺失不修改、null 清空、数值设置新值
        let missing: CabinetUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert_eq!(missing.total_power_watts, None);

        let cleared: CabinetUpdate = serde_json::from_value(serde_json::json!({
            "total_power_watts": null
        }))?;
        assert_eq!(cleared.total_power_watts, Some(None));
        assert!(cleared.validate().is_ok());

        let bad_update: CabinetUpdate = serde_json::from_value(serde_json::json!({
            "total_power_watts": 10_000_001
        }))?;
        let Err(errors) = bad_update.validate() else {
            panic!("超上限总功率应被拒绝");
        };
        assert!(errors.errors().contains_key("total_power_watts"));
        Ok(())
    }

    #[test]
    fn test_cabinet_update_description_three_states() -> Result<(), serde_json::Error> {
        // 双层 Option：null 清空描述、值设置新值且超长被拒绝
        let cleared: CabinetUpdate = serde_json::from_value(serde_json::json!({
            "description": null
        }))?;
        assert_eq!(cleared.description, Some(None));
        assert!(cleared.validate().is_ok());

        let bad: CabinetUpdate = serde_json::from_value(serde_json::json!({
            "description": "D".repeat(256)
        }))?;
        let Err(errors) = bad.validate() else {
            panic!("超长描述应被拒绝");
        };
        assert!(errors.errors().contains_key("description"));
        Ok(())
    }

    #[test]
    fn test_cabinet_with_networks_skip_serialization() -> Result<(), serde_json::Error> {
        // positions / patch_panels 为 None 时跳过序列化
        let cabinet = CabinetWithNetworks {
            id: Uuid::new_v4(),
            name: "A 机柜".to_string(),
            room_id: Uuid::new_v4(),
            room_name: Some("机房".to_string()),
            capacity: 42,
            total_power_watts: Some(10_000),
            allocated_power_watts: 1_200,
            position_count: 3,
            positions: None,
            patch_panels: None,
            description: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let value = serde_json::to_value(&cabinet)?;
        let obj = value
            .as_object()
            .unwrap_or_else(|| panic!("应为 JSON 对象"));
        assert!(!obj.contains_key("positions"));
        assert!(!obj.contains_key("patch_panels"));

        // 有值时包含
        let full = CabinetWithNetworks {
            positions: Some(vec![PositionBrief {
                id: Uuid::new_v4(),
                name: "U1-U4".to_string(),
                start_u: 1,
                end_u: 4,
                description: None,
            }]),
            patch_panels: Some(vec![PatchPanelBrief {
                id: Uuid::new_v4(),
                name: "配线架 1".to_string(),
            }]),
            ..cabinet
        };
        let full_value = serde_json::to_value(&full)?;
        let full_obj = full_value
            .as_object()
            .unwrap_or_else(|| panic!("应为 JSON 对象"));
        assert!(full_obj.contains_key("positions"));
        assert!(full_obj.contains_key("patch_panels"));
        Ok(())
    }

    #[test]
    fn test_cabinet_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
        let cabinet = Cabinet {
            id: Uuid::new_v4(),
            name: "A 机柜".to_string(),
            room_id: Uuid::new_v4(),
            capacity: 42,
            total_power_watts: Some(10_000),
            description: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&cabinet)?;
        let back: Cabinet = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }
}
