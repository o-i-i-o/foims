//! 设备创建请求：基础字段、SNMP/IPMI 凭据与网卡→网口→IP 嵌套链。

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use crate::models::ip::NetworkCardSyncItem;

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct DeviceCreate {
    #[serde(deserialize_with = "crate::models::deserialize_trimmed_name")]
    #[validate(length(min = 1, max = 100, message = "server.device.validation.name_length"))]
    #[validate(custom(function = "crate::models::validate_path_name"))]
    pub name: String,
    #[validate(length(max = 100, message = "server.device.validation.hostname_length"))]
    pub hostname: Option<String>,
    /// 白名单 desktop/laptop/printer/server/network_device/switch/camera/phone/other；
    /// template_id 仅提供类型/品牌/型号默认值，请求显式提交的值优先
    #[validate(custom(
        function = "crate::models::validate_device_type_option",
        message = "server.device.validation.type_invalid"
    ))]
    pub device_type: Option<String>,
    #[validate(length(max = 50, message = "server.device.validation.brand_length"))]
    pub brand: Option<String>,
    #[validate(length(max = 100, message = "server.device.validation.model_length"))]
    pub model: Option<String>,
    #[validate(length(max = 100, message = "server.device.validation.serial_number_length"))]
    pub serial_number: Option<String>,
    pub workstation_id: Option<Uuid>,
    pub position_id: Option<Uuid>,
    pub room_id: Uuid,
    pub template_id: Option<Uuid>,
    #[validate(length(max = 50, message = "server.device.validation.seller_length"))]
    pub seller: Option<String>,
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version 兜底）
    #[validate(custom(
        function = "crate::models::validate_snmp_version_option",
        message = "server.device.validation.snmp_version_invalid"
    ))]
    pub snmp_version: Option<String>,
    /// v1/v2c 团体名：入库加密，响应不回传
    #[validate(length(max = 100, message = "server.device.validation.snmp_community_length"))]
    pub snmp_community: Option<String>,
    #[validate(length(max = 50, message = "server.device.validation.snmp_username_length"))]
    pub snmp_username: Option<String>,
    #[validate(length(
        max = 10,
        message = "server.device.validation.snmp_auth_protocol_length"
    ))]
    pub snmp_auth_protocol: Option<String>,
    /// 仅 v3 使用；入库加密，响应不回传
    #[validate(length(
        max = 100,
        message = "server.device.validation.snmp_auth_password_length"
    ))]
    pub snmp_auth_password: Option<String>,
    #[validate(length(
        max = 10,
        message = "server.device.validation.snmp_priv_protocol_length"
    ))]
    pub snmp_priv_protocol: Option<String>,
    /// 仅 v3 使用；入库加密，响应不回传
    #[validate(length(
        max = 100,
        message = "server.device.validation.snmp_priv_password_length"
    ))]
    pub snmp_priv_password: Option<String>,
    #[validate(range(
        min = 1,
        max = 65535,
        message = "server.device.validation.snmp_port_range"
    ))]
    pub snmp_port: Option<i32>,
    /// IPMI 用户名（带外管理账户，≤16 字节）：与 password 均非空即视为「已配置」
    #[validate(length(max = 16, message = "server.device.validation.ipmi_username_length"))]
    pub ipmi_username: Option<String>,
    /// IPMI 口令（≤20 字节）：入库加密，响应不回传
    #[validate(length(max = 20, message = "server.device.validation.ipmi_password_length"))]
    pub ipmi_password: Option<String>,
    /// IPMI 会话端口（ruipmi 固定 623，本字段仅展示）
    #[validate(range(
        min = 1,
        max = 65535,
        message = "server.device.validation.ipmi_port_range"
    ))]
    pub ipmi_port: Option<i32>,
    /// IPMI 认证算法白名单：sha1/sha256（DB CHECK chk_devices_ipmi_auth_algo 兜底）
    #[validate(custom(
        function = "crate::models::validate_ipmi_auth_algo_option",
        message = "server.device.validation.ipmi_auth_algo_invalid"
    ))]
    pub ipmi_auth_algo: Option<String>,
    /// 设备额定功耗（瓦，0..=10_000_000；缺省/null=未记录）
    #[validate(custom(
        function = "crate::models::validate_power_watts",
        message = "server.common.validation.power_range"
    ))]
    pub power_watts: Option<i32>,
    /// nested 显式开启：validator derive 不自动展开 Option<Vec> 元素，
    /// 缺失时网卡→网口→IP 嵌套链的校验在请求路径不会执行
    #[validate(nested)]
    pub cards: Option<Vec<NetworkCardSyncItem>>,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
    pub save_as_template: Option<bool>,
    #[validate(length(max = 100, message = "server.device.validation.template_name_length"))]
    pub template_name: Option<String>,
}
