//! SNMP/IPMI 探测请求、MIB 对照、ARP/LLDP 观测与观测行模型。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// SNMP 实时拉取的端口（未落库的原始数据，字段与统一网口模型对齐）
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct SnmpPort {
    /// 端口标识（如 xg1/0/0/1、GigabitEthernet1/0/1）
    pub name: String,
    pub port_type: Option<String>,
    pub vlan_id: Option<i32>,
    /// 端口状态（up/down/admin-down）
    pub status: Option<String>,
    /// 端口速率文本（如 1Gbps/2500Mbps）
    pub speed: Option<String>,
    pub description: Option<String>,
}

/// SNMP 连通性测试：device_id 为 Some 时读取该设备已存配置、本请求字段逐项覆盖
///（可临时改地址/凭据）；device_id 为 None 时用原始字段直连（version 缺省 v2c、port 缺省 161）
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpTestRequest {
    pub device_id: Option<Uuid>,
    pub ip_address: Option<String>,
    /// SNMP 版本白名单：v1/v2c/v3（DB CHECK chk_devices_snmp_version）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
}

/// IPMI 连通性测试：device_id 为 Some 时读取该设备已存配置、本请求字段逐项覆盖
///（可临时改地址/凭据）；device_id 为 None 时用原始字段直连（auth_algo 缺省 sha256）。
/// 会话端口固定 623（ruipmi 约束），端口不可临时覆盖。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct IpmiTestRequest {
    pub device_id: Option<Uuid>,
    pub ip_address: Option<String>,
    pub ipmi_username: Option<String>,
    pub ipmi_password: Option<String>,
    /// IPMI 认证算法白名单：sha1/sha256
    pub ipmi_auth_algo: Option<String>,
}

/// 主机监控调试：一次性 SNMP GET/WALK 探测（手动输入目标 + 凭据，不依赖设备库）。
/// 目标地址受 SSRF 约束（与 test-snmp 同口径），凭据字段缺省按匿名 v2c community 处理。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpDebugRequest {
    /// 目标主机名或 IP（主机名先解析为 IP 再走 SSRF 校验）
    pub target: String,
    /// 操作：`get`（对 oids 逐个 GET）| `walk`（对首个基 OID bulk 遍历）
    pub op: String,
    /// 目标 OID 列表（get 可多值；walk 仅用首个作基 OID）
    pub oids: Vec<String>,
    /// SNMP 版本白名单：v1/v2c/v3（缺省 v2c）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    /// SNMP 端口（缺省 161）
    pub snmp_port: Option<i32>,
}

/// SNMP 调试结果行：`oid` 为响应变量绑定的原始点分文本，`name` 命中内置
/// MIB 对照表时填符号名（否则空串），`value_type` 为 SNMP 类型，`value` 为可读文本。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpDebugRow {
    pub oid: String,
    pub name: String,
    pub value_type: String,
    pub value: String,
}

/// MIB 名称/OID 双向对照查询请求（纯静态表，不入库、不触网）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct MibQueryRequest {
    /// OID（点分，可带或不带前导点）或名称/缩写关键字（大小写不敏感子串匹配）
    pub query: String,
}

/// MIB 对照条目。
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct MibEntry {
    pub oid: String,
    pub name: String,
    pub description: String,
}

/// ARP/FDB 实时观测原始条目（不落库，供轮询比对与拉取回显）
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ArpEntry {
    pub ip_address: String,
    pub mac_address: String,
    pub interface: Option<String>,
    pub vlan_id: Option<i32>,
}

/// LLDP 邻居实时观测原始条目（不落库，供轮询比对与拉取回显）
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct LldpNeighbor {
    pub local_port: String,
    pub neighbor_chassis_id: Option<String>,
    pub neighbor_port_id: Option<String>,
    pub neighbor_port_desc: Option<String>,
    pub neighbor_sys_name: Option<String>,
    pub neighbor_sys_desc: Option<String>,
}

/// SNMP 观测表 snmp_arp_entries 行模型：设备 ARP/FDB 学到的 IP ↔ MAC 条目
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct SnmpMac {
    pub id: Uuid,
    pub device_id: Uuid,
    pub ip_address: String,
    pub mac_address: String,
    /// 观测端口名（如 G1/0/1）
    pub interface: Option<String>,
    pub vlan_id: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// device_lldps 表行模型：LLDP 邻居观测落库（SNMP 轮询同步）
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct DeviceLldp {
    pub id: Uuid,
    pub device_id: Uuid,
    pub local_port: String,
    pub neighbor_chassis_id: Option<String>,
    pub neighbor_port_id: Option<String>,
    pub neighbor_port_desc: Option<String>,
    pub neighbor_sys_name: Option<String>,
    pub neighbor_sys_desc: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DeviceLldpCreate {
    pub local_port: String,
    pub neighbor_chassis_id: Option<String>,
    pub neighbor_port_id: Option<String>,
    pub neighbor_port_desc: Option<String>,
    pub neighbor_sys_name: Option<String>,
    pub neighbor_sys_desc: Option<String>,
}
