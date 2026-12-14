//! 工位领域模型：工位行模型、创建/更新请求，附带 IP 明细的详情响应，
//! 以及房间/机柜下子资源（工位、机位、信息点、配线架）的整体同步请求。

use super::ip::IpDetail;
use crate::models::{deserialize_trimmed_name, deserialize_trimmed_name_option};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::{Validate, ValidationError};

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct Workstation {
    pub id: Uuid,
    pub name: String,
    pub room_id: Uuid,
    pub room_name: Option<String>,
    /// 管理人员工引用（可空：工位未必已指定责任人）
    pub manager_employee_id: Option<Uuid>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone, sqlx::FromRow, ts_rs::TS)]
#[ts(export)]
pub struct WorkstationWithDetails {
    pub id: Uuid,
    pub name: String,
    pub room_id: Uuid,
    pub room_name: Option<String>,
    /// 管理人姓名（联查 employees；未配管理人的工位为空）
    pub manager_name: Option<String>,
    pub manager_employee_id: Option<Uuid>,
    /// IP 明细不从 SQL 映射（列表不携带、详情单独查询后手动填充）
    #[sqlx(skip)]
    pub ips: Vec<IpDetail>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct WorkstationCreate {
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 50,
        message = "server.workstation.validation.name_length"
    ))]
    #[validate(custom(function = "crate::models::validate_path_name"))]
    pub name: String,
    pub room_id: Uuid,
    /// 管理人（可空；有值时必须是房间所属组织内员工，存在性与同组织在 handler 内校验）
    pub manager_employee_id: Option<Uuid>,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct WorkstationUpdate {
    #[serde(default, deserialize_with = "deserialize_trimmed_name_option")]
    #[validate(length(
        min = 1,
        max = 50,
        message = "server.workstation.validation.name_length"
    ))]
    #[validate(custom(function = "crate::models::validate_path_name_option"))]
    pub name: Option<String>,
    pub room_id: Option<Uuid>,
    /// 双层 Option：字段缺失不修改、JSON null 清空管理人、值则换人（缺省保留原值）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub manager_employee_id: Option<Option<Uuid>>,
    /// 双层 Option：null 清空描述
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct WorkstationSyncItem {
    pub id: Option<Uuid>,
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 50,
        message = "server.workstation.validation.name_length"
    ))]
    #[validate(custom(function = "crate::models::validate_path_name"))]
    pub name: String,
    /// 管理人（可空，从房间所属组织人员中选择）
    pub manager_employee_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct CabinetSyncItem {
    pub id: Option<Uuid>,
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(min = 1, max = 50, message = "server.cabinet.validation.name_length"))]
    #[validate(custom(function = "crate::models::validate_path_name"))]
    pub name: String,
    #[validate(range(
        min = 1,
        max = 48,
        message = "server.cabinet.validation.capacity_range"
    ))]
    pub capacity: i32,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct NetOutletSyncItem {
    pub id: Option<Uuid>,
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 100,
        message = "server.net_outlet.validation.name_length"
    ))]
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct RoomNetOutletsSync {
    /// nested 显式开启：同步 handler 仅调用容器 validate()，
    /// 缺失时 NetOutletSyncItem 的字段校验不会执行（同 CabinetPositionsSync）
    #[validate(nested)]
    pub net_outlets: Vec<NetOutletSyncItem>,
}

#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct NetOutletBrief {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct PatchPanelBrief {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
#[validate(schema(function = "validate_position_sync_u_order"))]
pub struct PositionSyncItem {
    pub id: Option<Uuid>,
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(min = 1, max = 50, message = "server.position.validation.name_length"))]
    pub name: String,
    #[validate(range(
        min = 1,
        max = 48,
        message = "server.position.validation.start_u_range"
    ))]
    pub start_u: i32,
    #[validate(range(min = 1, max = 48, message = "server.position.validation.end_u_range"))]
    pub end_u: i32,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
}

/// 跨字段校验：start_u <= end_u（与 CabinetPositionCreate 同口径）
fn validate_position_sync_u_order(req: &PositionSyncItem) -> Result<(), ValidationError> {
    if req.start_u <= req.end_u {
        Ok(())
    } else {
        Err(ValidationError::new(
            "server.position.validation.u_order_invalid",
        ))
    }
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct RoomChildrenSync {
    /// nested 显式开启：validator derive 不自动展开 Option<Vec> 元素，
    /// 缺失时同步子项的字段校验在同步路径不会执行（同 CabinetPositionsSync）
    #[validate(nested)]
    pub workstations: Option<Vec<WorkstationSyncItem>>,
    #[validate(nested)]
    pub cabinets: Option<Vec<CabinetSyncItem>>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct CabinetPositionsSync {
    /// nested 显式开启：同步 handler 仅调用容器 validate()，
    /// 缺失时 PositionSyncItem 的字段与跨字段校验不会执行
    #[validate(nested)]
    pub positions: Vec<PositionSyncItem>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct PatchPanelSyncItem {
    pub id: Option<Uuid>,
    #[serde(deserialize_with = "deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 100,
        message = "server.patch_panel.validation.name_length"
    ))]
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct CabinetPatchPanelsSync {
    /// nested 显式开启：同步 handler 仅调用容器 validate()，
    /// 缺失时 PatchPanelSyncItem 的字段校验不会执行（同 CabinetPositionsSync）
    #[validate(nested)]
    pub patch_panels: Vec<PatchPanelSyncItem>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::Validate;

    #[test]
    fn test_workstation_create_valid() -> Result<(), serde_json::Error> {
        let req: WorkstationCreate = serde_json::from_value(serde_json::json!({
            "name": "研发-01",
            "room_id": Uuid::new_v4(),
            "manager_employee_id": Uuid::new_v4(),
            "description": "靠窗工位"
        }))?;
        assert!(req.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_workstation_create_invalid() -> Result<(), serde_json::Error> {
        // 空名称 / 超长描述同时拒绝
        let req: WorkstationCreate = serde_json::from_value(serde_json::json!({
            "name": "",
            "room_id": Uuid::new_v4(),
            "manager_employee_id": Uuid::new_v4(),
            "description": "D".repeat(256)
        }))?;
        let Err(errors) = req.validate() else {
            panic!("非法工位应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        assert!(errors.errors().contains_key("description"));

        // 管理人可空：缺省即 None，反序列化与校验都应通过
        let no_manager: WorkstationCreate = serde_json::from_value(serde_json::json!({
            "name": "研发-01",
            "room_id": Uuid::new_v4()
        }))?;
        assert_eq!(no_manager.manager_employee_id, None);
        assert!(no_manager.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_workstation_and_sync_names_trimmed() -> Result<(), serde_json::Error> {
        let create: WorkstationCreate = serde_json::from_value(serde_json::json!({
            "name": " 研发-01 ",
            "room_id": Uuid::new_v4()
        }))?;
        assert!(create.validate().is_ok());
        assert_eq!(create.name, "研发-01");

        let update: WorkstationUpdate =
            serde_json::from_value(serde_json::json!({ "name": " 研发-02\t" }))?;
        assert!(update.validate().is_ok());
        assert_eq!(update.name.as_deref(), Some("研发-02"));

        let ws: WorkstationSyncItem =
            serde_json::from_value(serde_json::json!({ "name": " 研发-03 " }))?;
        assert_eq!(ws.name, "研发-03");
        let cabinet: CabinetSyncItem =
            serde_json::from_value(serde_json::json!({ "name": " A 柜 ", "capacity": 42 }))?;
        assert_eq!(cabinet.name, "A 柜");
        let position: PositionSyncItem = serde_json::from_value(serde_json::json!({
            "name": " U1 ", "start_u": 1, "end_u": 1
        }))?;
        assert_eq!(position.name, "U1");

        let blank: WorkstationSyncItem =
            serde_json::from_value(serde_json::json!({ "name": "  " }))?;
        assert!(blank.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_workstation_update_valid_and_invalid() -> Result<(), serde_json::Error> {
        let ok: WorkstationUpdate = serde_json::from_value(serde_json::json!({
            "name": "研发-02",
            "manager_employee_id": Uuid::new_v4()
        }))?;
        assert!(ok.validate().is_ok());

        let bad: WorkstationUpdate = serde_json::from_value(serde_json::json!({ "name": "" }))?;
        let Err(errors) = bad.validate() else {
            panic!("空工位名应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        Ok(())
    }

    #[test]
    fn test_workstation_sync_item_validation() -> Result<(), serde_json::Error> {
        let ok: WorkstationSyncItem = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "name": "研发-03",
            "manager_employee_id": Uuid::new_v4()
        }))?;
        assert!(ok.validate().is_ok());

        let bad: WorkstationSyncItem = serde_json::from_value(serde_json::json!({
            "name": "",
            "manager_employee_id": Uuid::new_v4()
        }))?;
        assert!(bad.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_cabinet_sync_item_validation() -> Result<(), serde_json::Error> {
        let ok: CabinetSyncItem = serde_json::from_value(serde_json::json!({
            "name": "B 机柜",
            "capacity": 24
        }))?;
        assert!(ok.validate().is_ok());

        // 容量越界拒绝
        let bad: CabinetSyncItem =
            serde_json::from_value(serde_json::json!({ "name": "B 机柜", "capacity": 50 }))?;
        let Err(errors) = bad.validate() else {
            panic!("越界容量应被拒绝");
        };
        assert!(errors.errors().contains_key("capacity"));
        Ok(())
    }

    #[test]
    fn test_net_outlet_sync_item_validation() -> Result<(), serde_json::Error> {
        let ok: NetOutletSyncItem = serde_json::from_value(serde_json::json!({
            "name": "D201"
        }))?;
        assert!(ok.validate().is_ok());

        let bad: NetOutletSyncItem =
            serde_json::from_value(serde_json::json!({ "name": "N".repeat(101) }))?;
        let Err(errors) = bad.validate() else {
            panic!("超长信息点名应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        Ok(())
    }

    #[test]
    fn test_position_sync_item_validation() -> Result<(), serde_json::Error> {
        let ok: PositionSyncItem = serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4(),
            "name": "U1-U2",
            "start_u": 1,
            "end_u": 2,
            "description": null
        }))?;
        assert!(ok.validate().is_ok());

        // 起始 U 越界拒绝
        let bad: PositionSyncItem = serde_json::from_value(serde_json::json!({
            "name": "机位",
            "start_u": 0,
            "end_u": 2
        }))?;
        let Err(errors) = bad.validate() else {
            panic!("越界 start_u 应被拒绝");
        };
        assert!(errors.errors().contains_key("start_u"));

        // 跨字段校验：倒挂机位（start_u > end_u）拒绝
        let reversed: PositionSyncItem = serde_json::from_value(serde_json::json!({
            "name": "倒挂机位",
            "start_u": 40,
            "end_u": 2
        }))?;
        assert!(reversed.validate().is_err(), "倒挂机位应被拒绝");
        Ok(())
    }

    #[test]
    fn test_patch_panel_sync_item_validation() -> Result<(), serde_json::Error> {
        let ok: PatchPanelSyncItem = serde_json::from_value(serde_json::json!({
            "name": "配线架 1"
        }))?;
        assert!(ok.validate().is_ok());

        let bad: PatchPanelSyncItem = serde_json::from_value(serde_json::json!({ "name": "" }))?;
        assert!(bad.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_room_net_outlets_sync() -> Result<(), serde_json::Error> {
        let req: RoomNetOutletsSync = serde_json::from_value(serde_json::json!({
            "net_outlets": [
                { "id": Uuid::new_v4(), "name": "D201" },
                { "name": "D202" }
            ]
        }))?;
        assert!(req.validate().is_ok());
        assert_eq!(req.net_outlets.len(), 2);
        Ok(())
    }

    #[test]
    fn test_room_children_sync_and_cabinet_positions_sync() -> Result<(), serde_json::Error> {
        // 子项全部合法 → 通过
        let ok: RoomChildrenSync = serde_json::from_value(serde_json::json!({
            "workstations": [{ "name": "研发-01", "manager_employee_id": Uuid::new_v4() }],
            "cabinets": [{ "name": "A 柜", "capacity": 42 }]
        }))?;
        assert!(ok.validate().is_ok());

        // 容器自身字段（Vec 容量等）无校验规则，空对象也可通过
        let empty: RoomChildrenSync = serde_json::from_value(serde_json::json!({}))?;
        assert!(empty.validate().is_ok());
        assert!(empty.workstations.is_none());

        // nested 校验生效：子项非法（空工位名 / 越界容量）时容器校验失败
        let bad_ws: RoomChildrenSync = serde_json::from_value(serde_json::json!({
            "workstations": [{ "name": "", "manager_employee_id": Uuid::new_v4() }]
        }))?;
        assert!(bad_ws.validate().is_err(), "空工位名应使容器被拒绝");

        let bad_cab: RoomChildrenSync = serde_json::from_value(serde_json::json!({
            "cabinets": [{ "name": "X", "capacity": 9999 }]
        }))?;
        assert!(bad_cab.validate().is_err(), "越界容量应使容器被拒绝");

        // 信息点 / 配线架同步容器：超长子项名使容器校验失败
        let bad_outlet: RoomNetOutletsSync = serde_json::from_value(serde_json::json!({
            "net_outlets": [{ "name": "N".repeat(101) }]
        }))?;
        assert!(bad_outlet.validate().is_err(), "超长信息点名应使容器被拒绝");

        let bad_panel: CabinetPatchPanelsSync = serde_json::from_value(serde_json::json!({
            "patch_panels": [{ "name": "" }]
        }))?;
        assert!(bad_panel.validate().is_err(), "空配线架名应使容器被拒绝");

        let positions: CabinetPositionsSync = serde_json::from_value(serde_json::json!({
            "positions": [{ "name": "U1", "start_u": 1, "end_u": 1 }]
        }))?;
        assert!(positions.validate().is_ok());

        let panels: CabinetPatchPanelsSync = serde_json::from_value(serde_json::json!({
            "patch_panels": [{ "name": "配线架 1" }]
        }))?;
        assert!(panels.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_workstation_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
        let ws = Workstation {
            id: Uuid::new_v4(),
            name: "研发-01".to_string(),
            room_id: Uuid::new_v4(),
            room_name: Some("301".to_string()),
            manager_employee_id: Some(Uuid::new_v4()),
            description: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&ws)?;
        let back: Workstation = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn test_workstation_with_details_serde_roundtrip() -> Result<(), serde_json::Error> {
        let details = WorkstationWithDetails {
            id: Uuid::new_v4(),
            name: "研发-01".to_string(),
            room_id: Uuid::new_v4(),
            room_name: None,
            manager_name: Some("张三".to_string()),
            manager_employee_id: Some(Uuid::new_v4()),
            // ips 为 sqlx(skip) 字段，serde 往返仍保留
            ips: Vec::new(),
            description: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&details)?;
        let back: WorkstationWithDetails = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }
}
