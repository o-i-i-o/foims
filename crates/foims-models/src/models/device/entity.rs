//! 设备行模型与 JOIN 派生行模型。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct Device {
    pub id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
    /// 白名单见 DeviceCreate.device_type
    pub device_type: String,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub workstation_id: Option<Uuid>,
    /// 机柜机位（cabinet_positions.id），与工位 workstation 分属两套归属
    pub position_id: Option<Uuid>,
    pub room_id: Uuid,
    pub template_id: Option<Uuid>,
    pub seller: Option<String>,
    // snmp_version/snmp_port 数据库列为可空（仅带 DEFAULT）：
    // 应用路径恒写值，但模型按可空声明避免外部写入 NULL 时解码失败（M-1）
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version）
    pub snmp_version: Option<String>,
    /// v1/v2c 团体名：入库加密，读响应恒为 null（脱敏，凭据不外发）
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    /// 仅 v3 使用：入库加密，读响应恒为 null（脱敏）
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    /// 仅 v3 使用：入库加密，读响应恒为 null（脱敏）
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
    /// IPMI 用户名（带外管理账户）：明文存储，读响应原样返回
    pub ipmi_username: Option<String>,
    /// IPMI 口令：入库加密，读响应恒为 null（脱敏，凭据不外发）
    pub ipmi_password: Option<String>,
    /// IPMI 会话端口：ruipmi 固定 623，本列仅承载展示语义、采集侧不使用
    pub ipmi_port: Option<i32>,
    /// IPMI 认证算法白名单：sha1/sha256（DB CHECK chk_devices_ipmi_auth_algo）
    pub ipmi_auth_algo: Option<String>,
    /// 设备额定功耗（瓦，None=未记录）
    pub power_watts: Option<i32>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Device 附加 JOIN 派生列（工位/房间/机柜/机位 U 位/模板名）；
/// snmp_community/snmp_auth_password/snmp_priv_password 与 Device 同口径响应脱敏为 null
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceWithDetails {
    pub id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
    pub device_type: String,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub serial_number: Option<String>,
    pub workstation_id: Option<Uuid>,
    pub workstation_name: Option<String>,
    pub position_id: Option<Uuid>,
    pub room_id: Uuid,
    pub room_name: Option<String>,
    pub cabinet_id: Option<Uuid>,
    pub cabinet_name: Option<String>,
    /// 机位 U 区间（起止均含、start_u ≤ end_u；未入柜为 null）
    pub start_u: Option<i32>,
    pub end_u: Option<i32>,
    pub template_id: Option<Uuid>,
    pub template_name: Option<String>,
    pub seller: Option<String>,
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
    /// IPMI 凭据：username/端口/算法明文，password 响应脱敏为 null（与 Device 同口径）
    pub ipmi_username: Option<String>,
    pub ipmi_password: Option<String>,
    pub ipmi_port: Option<i32>,
    pub ipmi_auth_algo: Option<String>,
    pub power_watts: Option<i32>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
