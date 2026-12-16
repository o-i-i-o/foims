//! 设备管理列表读模型：台账/网络定位与采集摘要按逻辑设备归并。
//!
//! 该模型只用于运行观测页面，不承载 SNMP/IPMI 凭据，也不替代设备台账
//! 的 DeviceWithDetails。监控摘要仅由具备原主机监控权限的角色获取。

use chrono::{DateTime, Utc};
use serde::Serialize;
use ts_rs::TS;
use uuid::Uuid;

/// 设备管理主表行。device_id 与 independent_host_id 至多一个有值：
/// 前者为台账设备，后者为尚未关联台账的独立采集主机。
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DeviceManagementItem {
    pub device_id: Option<Uuid>,
    pub independent_host_id: Option<Uuid>,
    pub display_name: String,
    /// 台账主机名；独立主机无台账字段时为采集主机名。
    pub hostname: Option<String>,
    pub device_type: Option<String>,
    pub room_name: Option<String>,
    pub workstation_name: Option<String>,
    pub cabinet_name: Option<String>,
    pub start_u: Option<i32>,
    pub end_u: Option<i32>,
    pub primary_ip: Option<String>,
    pub primary_mac: Option<String>,
    pub ip_count: i64,
    /// 全部 IP 的自动判活汇总：任一 active 即为 active，否则为 inactive。
    pub ip_status: Option<String>,
    /// 主表统一状态：有采集来源时取采集综合状态，否则取 IP 判活状态。
    pub status: Option<String>,
    /// monitor=采集综合状态，ip=IP 判活，none=无可用状态。
    pub status_source: String,
    pub last_activity_at: Option<DateTime<Utc>>,
    /// last_activity_at 的时间来源：monitor/ip。
    pub activity_kind: Option<String>,
    /// 仅 admin/secadmin 返回；其他角色恒为 None。
    pub monitor: Option<DeviceMonitorSummary>,
}

/// 同一设备各采集来源的列表级摘要。指标分别取最近的可用值，详情再按
/// monitored_hosts.id 加载具体来源、曲线和系统信息。
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct DeviceMonitorSummary {
    /// 用于打开默认详情和执行启停/删除的首选采集行。
    pub primary_host_id: Uuid,
    pub primary_source: String,
    /// 同一逻辑设备的全部采集记录 ID，用于当前页实时订阅。
    pub host_ids: Vec<Uuid>,
    pub status: String,
    pub last_seen: Option<DateTime<Utc>>,
    pub cpu_usage: Option<f64>,
    pub mem_usage_pct: Option<f64>,
    pub disk_usage_pct: Option<f64>,
    pub max_temp: Option<f64>,
}
