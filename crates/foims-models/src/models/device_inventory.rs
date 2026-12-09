//! SNMP 第二层网络侧清单/台账共享类型：6 类设备台账的数据库行模型
//!（`FromRow` + `Serialize` + `ts_rs::TS`，供 GET 读库与同步回填）与
//! 采集原始记录（供 foims-snmp::collect 返回、资源域 handler 落库）。
//!
//! 设计口径与第一层 LLDP/邻居表完全同构：
//! - 采集原始类型（`*Record`）只含 SNMP 可得的数据列，不含 id/device_id/
//!   时间戳——它们由落库 handler 补齐；
//! - 数据库行类型（`Device*`）与 `schema/tables/device_inventory.rs` 建表
//!   列一一对应，JSONB 列（成员端口 / 聚合成员）用 `serde_json::Value`
//!   承载（ts-rs 生成 `unknown`，前端按数组收窄）。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// `entPhysicalTable` 采集原始记录（落库前由 handler 补齐 id/device_id/时间）。
#[derive(Debug, Clone)]
pub struct EntityRecord {
    pub ent_index: i32,
    pub ent_class: Option<String>,
    pub name: Option<String>,
    pub descr: Option<String>,
    pub model_name: Option<String>,
    pub serial_num: Option<String>,
    pub mfg_name: Option<String>,
    pub hw_rev: Option<String>,
    pub fw_rev: Option<String>,
    pub sw_rev: Option<String>,
    pub is_fru: Option<bool>,
    pub parent_index: Option<i32>,
    /// 别名映射出的接口 ifIndex 列表（E13，entAliasMappingIdentifier）
    pub interface_ifindexes: Vec<u32>,
}

/// `device_entities` 表行模型：设备硬件物理实体清单（含序列号/固件版本等）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceEntity {
    pub id: Uuid,
    pub device_id: Uuid,
    pub ent_index: i32,
    pub ent_class: Option<String>,
    pub name: Option<String>,
    pub descr: Option<String>,
    pub model_name: Option<String>,
    pub serial_num: Option<String>,
    pub mfg_name: Option<String>,
    pub hw_rev: Option<String>,
    pub fw_rev: Option<String>,
    pub sw_rev: Option<String>,
    pub is_fru: Option<bool>,
    pub parent_index: Option<i32>,
    /// 别名映射出的接口 ifIndex 数组（E13，entAliasMappingIdentifier）
    #[ts(type = "unknown")]
    pub interface_ifindexes: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `entSensorTable` 采集原始记录。
#[derive(Debug, Clone)]
pub struct SensorRecord {
    pub ent_index: i32,
    pub sensor_type: Option<i32>,
    pub sensor_scale: Option<i32>,
    pub sensor_precision: Option<i32>,
    pub sensor_value: Option<f64>,
    pub sensor_status: Option<i32>,
    pub name: Option<String>,
    /// 计量单位文本（E13，按 entPhySensorType 映射）
    pub sensor_unit: Option<String>,
}

/// `device_poe_budget` 表行模型：设备 PoE 供电预算（E12，每设备一行）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DevicePoeBudget {
    pub device_id: Uuid,
    /// 供电总容量（瓦）
    pub capacity_watts: Option<f64>,
    /// 实测总功耗（瓦）
    pub consumed_watts: Option<f64>,
    pub updated_at: DateTime<Utc>,
}

/// `device_sensors` 表行模型：设备传感器读数（温度/电压等，当前态）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceSensor {
    pub id: Uuid,
    pub device_id: Uuid,
    pub ent_index: i32,
    pub sensor_type: Option<i32>,
    pub sensor_scale: Option<i32>,
    pub sensor_precision: Option<i32>,
    pub sensor_value: Option<f64>,
    pub sensor_status: Option<i32>,
    pub name: Option<String>,
    /// 计量单位文本（E13）
    pub sensor_unit: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `dot1qVlanStaticTable` 采集原始记录（成员为 ifIndex 数组）。
#[derive(Debug, Clone)]
pub struct VlanRecord {
    pub vlan_id: i32,
    pub name: Option<String>,
    pub member_ports: Vec<u32>,
    pub untagged_ports: Vec<u32>,
    /// 成员端口名（E5，ifName 优先、ifDescr 回退、ifIndex 兜底）
    pub member_names: Vec<String>,
    /// 运行态成员端口 ifIndex（E7，dot1qVlanCurrentEgressPorts；设备未实现
    /// 运行态表或该 VLAN 无运行态行时为 None）
    pub current_member_ports: Option<Vec<u32>>,
}

/// `device_vlans` 表行模型：设备 VLAN 台账（成员端口以 JSONB 数组落库）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceVlan {
    pub id: Uuid,
    pub device_id: Uuid,
    pub vlan_id: i32,
    pub name: Option<String>,
    #[ts(type = "unknown")]
    pub member_ports: serde_json::Value,
    #[ts(type = "unknown")]
    pub untagged_ports: serde_json::Value,
    /// 成员端口名数组（E5，与 member_ports 按 ifIndex 对齐）
    #[ts(type = "unknown")]
    pub member_names: serde_json::Value,
    /// 运行态成员端口 ifIndex 数组（E7，未采集为 null）
    #[ts(type = "unknown")]
    pub current_member_ports: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `cdpCacheTable` 采集原始记录。
#[derive(Debug, Clone)]
pub struct CdpRecord {
    pub local_port: String,
    pub neighbor_device_id: Option<String>,
    pub neighbor_port: Option<String>,
    pub neighbor_address: Option<String>,
    pub neighbor_platform: Option<String>,
    /// 邻居 Native VLAN（E9，cdpCacheNativeVLAN 列 11）
    pub native_vlan: Option<i32>,
}

/// `device_cdps` 表行模型：设备 CDP 邻居（Cisco 专有，非 Cisco 设备空集）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceCdp {
    pub id: Uuid,
    pub device_id: Uuid,
    pub local_port: String,
    pub neighbor_device_id: Option<String>,
    pub neighbor_port: Option<String>,
    pub neighbor_address: Option<String>,
    pub neighbor_platform: Option<String>,
    /// 邻居 Native VLAN（E9，cdpCacheNativeVLAN）
    pub native_vlan: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `dot3adAggPortTable` 聚合口采集原始记录。
#[derive(Debug, Clone)]
pub struct LagRecord {
    pub agg_ifindex: i32,
    pub agg_name: Option<String>,
    pub member_ifindexes: Vec<u32>,
    pub member_names: Vec<String>,
    pub lacp_state: Option<String>,
}

/// `device_lags` 表行模型：设备聚合口台账（含 LACP 与手工负载分担，
/// 成员以 JSONB 数组落库）。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceLag {
    pub id: Uuid,
    pub device_id: Uuid,
    pub agg_ifindex: i32,
    pub agg_name: Option<String>,
    #[ts(type = "unknown")]
    pub member_ifindexes: serde_json::Value,
    #[ts(type = "unknown")]
    pub member_names: serde_json::Value,
    pub lacp_state: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `pethPsePortTable` 采集原始记录。
#[derive(Debug, Clone)]
pub struct PoeRecord {
    pub if_index: i32,
    pub if_name: Option<String>,
    pub admin_status: Option<i32>,
    pub detection_status: Option<i32>,
    pub power_class: Option<i32>,
    pub measured_power_w: Option<f64>,
    /// 供电优先级（E12，pethPsePortPowerPriority：1 critical/2 high/3 low）
    pub power_priority: Option<i32>,
    /// 供电线对（E12，pethPsePortPowerPairs：1 signal/2 spare）
    pub power_pairs: Option<i32>,
}

/// PoE 供电预算（E12，pethMainPseTable 标量，每设备一组）。
#[derive(Debug, Clone, Default)]
pub struct PoeBudget {
    /// 供电总容量（瓦，pethMainPsePower）
    pub capacity_watts: Option<f64>,
    /// 实测总功耗（瓦，pethMainPseConsumptionPower）
    pub consumed_watts: Option<f64>,
}

/// `device_poe_ports` 表行模型：设备 PoE 供电端口当前态。
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DevicePoePort {
    pub id: Uuid,
    pub device_id: Uuid,
    pub if_index: i32,
    pub if_name: Option<String>,
    pub admin_status: Option<i32>,
    pub detection_status: Option<i32>,
    pub power_class: Option<i32>,
    pub measured_power_w: Option<f64>,
    /// 供电优先级（E12，1 critical/2 high/3 low）
    pub power_priority: Option<i32>,
    /// 供电线对（E12，1 signal/2 spare）
    pub power_pairs: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
