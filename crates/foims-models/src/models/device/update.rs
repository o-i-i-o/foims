//! 设备更新请求：双层 Option 语义（缺失不修改 / null 清空 / 值设置新值）。

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use crate::models::ip::NetworkCardSyncItem;

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct DeviceUpdate {
    #[serde(
        default,
        deserialize_with = "crate::models::deserialize_trimmed_name_option"
    )]
    #[validate(length(min = 1, max = 100, message = "server.device.validation.name_length"))]
    #[validate(custom(function = "crate::models::validate_path_name_option"))]
    pub name: Option<String>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（SET NULL）、值设置新值
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_hostname_opt",
        message = "server.device.validation.hostname_length"
    ))]
    pub hostname: Option<Option<String>>,
    #[validate(custom(
        function = "crate::models::validate_device_type_option",
        message = "server.device.validation.type_invalid"
    ))]
    pub device_type: Option<String>,
    /// 双层 Option：缺省保留、null 清空；空串沿用原语义作为新值写入
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::device::validate_brand_opt",
        message = "server.device.validation.brand_length"
    ))]
    pub brand: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::device::validate_model_opt",
        message = "server.device.validation.model_length"
    ))]
    pub model: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::device::validate_serial_number_opt",
        message = "server.device.validation.serial_number_length"
    ))]
    pub serial_number: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub workstation_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub position_id: Option<Option<Uuid>>,
    pub room_id: Option<Uuid>,
    /// 双层 Option：缺省保留、null 清空；空串沿用原语义作为新值写入
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::device::validate_seller_opt",
        message = "server.device.validation.seller_length"
    ))]
    pub seller: Option<Option<String>>,
    /// 双层 Option：null 解除模板关联；保存为模板后由响应回读真实新模板 id
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub template_id: Option<Option<Uuid>>,
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version）
    #[validate(custom(
        function = "crate::models::validate_snmp_version_option",
        message = "server.device.validation.snmp_version_invalid"
    ))]
    pub snmp_version: Option<String>,
    /// 双层 Option：null 清空 SNMP 团体名
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_community_opt",
        message = "server.device.validation.snmp_community_length"
    ))]
    pub snmp_community: Option<Option<String>>,
    /// 双层 Option：null 清空（SNMP v3 用户名）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_username_opt",
        message = "server.device.validation.snmp_username_length"
    ))]
    pub snmp_username: Option<Option<String>>,
    /// 双层 Option：null 清空（SNMP v3 认证协议）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_auth_protocol_opt",
        message = "server.device.validation.snmp_auth_protocol_length"
    ))]
    pub snmp_auth_protocol: Option<Option<String>>,
    /// 双层 Option：null 清空（SNMP v3 认证密码）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_auth_password_opt",
        message = "server.device.validation.snmp_auth_password_length"
    ))]
    pub snmp_auth_password: Option<Option<String>>,
    /// 双层 Option：null 清空（SNMP v3 加密协议）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_priv_protocol_opt",
        message = "server.device.validation.snmp_priv_protocol_length"
    ))]
    pub snmp_priv_protocol: Option<Option<String>>,
    /// 双层 Option：null 清空（SNMP v3 加密密码）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_snmp_priv_password_opt",
        message = "server.device.validation.snmp_priv_password_length"
    ))]
    pub snmp_priv_password: Option<Option<String>>,
    #[validate(range(
        min = 1,
        max = 65535,
        message = "server.device.validation.snmp_port_range"
    ))]
    pub snmp_port: Option<i32>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（IPMI 用户名）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_ipmi_username_opt",
        message = "server.device.validation.ipmi_username_length"
    ))]
    pub ipmi_username: Option<Option<String>>,
    /// 双层 Option：掩码回显提交时按原值保留；null 清空 IPMI 口令
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_ipmi_password_opt",
        message = "server.device.validation.ipmi_password_length"
    ))]
    pub ipmi_password: Option<Option<String>>,
    /// 双层 Option：null 清空（IPMI 端口，展示语义）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_ipmi_port_opt",
        message = "server.device.validation.ipmi_port_range"
    ))]
    pub ipmi_port: Option<Option<i32>>,
    /// 双层 Option：null 清空（IPMI 认证算法 sha1|sha256）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_ipmi_auth_algo_option",
        message = "server.device.validation.ipmi_auth_algo_invalid"
    ))]
    pub ipmi_auth_algo: Option<Option<String>>,
    /// 双层 Option：字段缺失不修改、JSON null 清空功耗（SET NULL）、值设置新值
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_power_watts",
        message = "server.common.validation.power_range"
    ))]
    pub power_watts: Option<Option<i32>>,
    /// nested 显式开启：与 DeviceCreate.cards 同口径（网卡→网口→IP 嵌套链）
    #[validate(nested)]
    pub cards: Option<Vec<NetworkCardSyncItem>>,
    /// 双层 Option：null 清空描述
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
    pub save_as_template: Option<bool>,
    #[validate(length(max = 100, message = "server.device.validation.template_name_length"))]
    pub template_name: Option<String>,
}
