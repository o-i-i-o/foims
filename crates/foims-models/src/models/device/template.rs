//! 设备模板模型与更新请求。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceTemplate {
    pub id: Uuid,
    pub name: String,
    pub device_type: String,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceTemplateSummary {
    pub id: Uuid,
    pub name: String,
    pub device_type: String,
    pub brand: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateDeviceTemplateRequest {
    #[serde(deserialize_with = "crate::models::deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 100,
        message = "server.device_template.validation.name_length"
    ))]
    pub name: String,
    /// 与 DeviceCreate 同一白名单校验（模板保存后要作为设备创建的类型来源）
    #[validate(custom(
        function = "crate::models::validate_device_type_string",
        message = "server.device.validation.type_invalid"
    ))]
    pub device_type: String,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub description: Option<String>,
}
