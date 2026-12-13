//! 统一端口/网口模型（device_interfaces）及其创建/更新请求。
//!
//! 设备端口与设备网口已合并为同一模型：普通设备为「网卡-网口-IP」
//! 层级，网络设备为「板卡-端口」（板卡即网卡，按端口名前缀自动生成）。
//! device_managed 标记网口是否在设备编辑模态框中展示与维护：
//! 设备模态框新建的网口为 true，端口模态框/SNMP 同步生成的为 false。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::Validate;

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceInterface {
    pub id: Uuid,
    pub device_id: Uuid,
    pub nic_id: Option<Uuid>,
    pub name: String,
    /// IF-MIB ifIndex（SNMP 同步的稳定键；手工/历史行为空）
    pub if_index: Option<i32>,
    /// IF-MIB ifName（设备真实接口名）
    pub if_name: Option<String>,
    /// IF-MIB ifAlias（接口描述）
    pub if_alias: Option<String>,
    /// IANA ifType（6=ethernetCsmacd 等）
    pub if_type: Option<i32>,
    /// 物理介质白名单：rj45/sfp/sfp_plus/sfp28/qsfp_plus/qsfp28/wifi/virtual/other
    pub physical_type: String,
    /// 用途白名单：management/business/loopback/uplink/other
    pub interface_role: String,
    pub mac_address: Option<String>,
    pub vlan_id: Option<i32>,
    pub description: Option<String>,
    pub sort_order: i32,
    /// 二层端口类型白名单：access/trunk/hybrid/uplink/stack/console（网络设备端口属性，SNMP 维护）
    pub port_type: String,
    /// 端口状态（up/down/admin-down，SNMP 维护）
    pub status: String,
    /// 端口速率文本（如 1Gbps/2500Mbps，SNMP 采集换算，未知为 null）
    pub speed: Option<String>,
    /// Trunk 端口的 Native VLAN id（仅 trunk/hybrid 类型使用）
    pub native_vlan_id: Option<i32>,
    /// 是否由设备模态框托管（在设备编辑界面展示）
    pub device_managed: bool,
    /// 最近一次链路状态变化时刻（ifLastChange 换算，SNMP 同步维护）
    pub last_change_at: Option<DateTime<Utc>>,
    /// 24h 链路翻动次数（snmp_events link_flip；仅 /nics 网络配置查询联出，
    /// 其余查询无该列，FromRow 缺列回默认值）
    #[sqlx(default)]
    pub flap_count_24h: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceInterfaceWithDevice {
    pub id: Uuid,
    pub device_id: Uuid,
    pub device_name: String,
    pub nic_id: Option<Uuid>,
    pub name: String,
    pub if_index: Option<i32>,
    pub if_name: Option<String>,
    pub if_alias: Option<String>,
    pub if_type: Option<i32>,
    pub physical_type: String,
    pub interface_role: String,
    pub mac_address: Option<String>,
    pub vlan_id: Option<i32>,
    pub description: Option<String>,
    pub sort_order: i32,
    pub port_type: String,
    pub status: String,
    pub speed: Option<String>,
    pub native_vlan_id: Option<i32>,
    pub device_managed: bool,
    /// 最近一次链路状态变化时刻（ifLastChange 换算，SNMP 同步维护）
    pub last_change_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct DeviceInterfaceCreate {
    #[serde(deserialize_with = "crate::models::deserialize_trimmed_name")]
    #[validate(length(
        min = 1,
        max = 50,
        message = "server.device.validation.interface_name_length"
    ))]
    #[validate(custom(function = "crate::models::validate_interface_path_name"))]
    pub name: String,
    /// 归属网卡；缺省时按端口名前缀自动生成/复用网卡
    pub nic_id: Option<Uuid>,
    pub physical_type: Option<String>,
    pub interface_role: Option<String>,
    #[validate(length(max = 20, message = "server.device.validation.mac_length"))]
    #[validate(custom(
        function = "crate::models::validate_mac_address_option",
        message = "server.device.validation.mac_format"
    ))]
    pub mac_address: Option<String>,
    /// 仅允许 1..=4094（IEEE 802.1Q）
    #[validate(custom(
        function = "crate::models::validate_vlan_id_option",
        message = "server.device.validation.vlan_id_range"
    ))]
    pub vlan_id: Option<i32>,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
    pub port_type: Option<String>,
    pub status: Option<String>,
    #[validate(length(max = 20, message = "server.device.validation.speed_length"))]
    pub speed: Option<String>,
    /// Trunk 端口的 Native VLAN id（其他类型留空）；同 vlan_id 限制 1..=4094
    #[validate(custom(
        function = "crate::models::validate_vlan_id_option",
        message = "server.device.validation.vlan_id_range"
    ))]
    pub native_vlan_id: Option<i32>,
    /// 设备模态框托管标记；缺省 false（端口模态框/SNMP 来源）
    pub device_managed: Option<bool>,
}

/// 部分更新：单层 Option 字段缺失不修改；双层 Option 字段（mac_address/vlan_id/
/// description/speed/native_vlan_id）为「缺失不修改 / JSON null 清空 / 值设置新值」，
/// VLAN 类数值均限 1..=4094
#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct DeviceInterfaceUpdate {
    #[serde(
        default,
        deserialize_with = "crate::models::deserialize_trimmed_name_option"
    )]
    #[validate(length(
        min = 1,
        max = 50,
        message = "server.device.validation.interface_name_length"
    ))]
    #[validate(custom(function = "crate::models::validate_interface_path_name_option"))]
    pub name: Option<String>,
    pub physical_type: Option<String>,
    pub interface_role: Option<String>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_iface_mac_opt",
        message = "server.device.validation.mac_length"
    ))]
    pub mac_address: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_vlan_id_option",
        message = "server.device.validation.vlan_id_range"
    ))]
    pub vlan_id: Option<Option<i32>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
    pub port_type: Option<String>,
    pub status: Option<String>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_speed_opt",
        message = "server.device.validation.speed_length"
    ))]
    pub speed: Option<Option<String>>,
    /// 仅 trunk/hybrid 类型有效，其余类型清空即置空
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_vlan_id_option",
        message = "server.device.validation.vlan_id_range"
    ))]
    pub native_vlan_id: Option<Option<i32>>,
    /// 缺失不修改；SNMP 覆盖同步时保留原值
    pub device_managed: Option<bool>,
}
