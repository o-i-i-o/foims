//! 设备可视化：拓扑节点与连线管理。
//!
//! 连线分三类：
//! - 派生物理连线：由 cable_links 实时推导（设备↔设备，途经信息点/
//!   配线架，支持多段线路），不落库，随线路数据自动同步；
//! - 手动物理连线：topology_connections 中 connection_type='physical'
//!   的示意连线（未录入线路时的草图）；
//! - 逻辑连线：connection_type='logical'，两端成员端口组记录于
//!   topology_connection_members（链路聚合，同一对设备仅允许一条）。

use axum::extract::Path;
use axum::response::Response;
use chrono::{DateTime, Utc};
use foims_common::msg;
use foims_common::net::{normalize_mac, valid_mac};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;
use validator::{Validate, ValidationError};

use crate::layout::{VisualizationError, ok_json};

// 请求/响应模型

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TopologyNodeItem {
    pub device_id: Uuid,
    /// 坐标 0..=100000，尺寸 1..=10000（极值/负值直写库前拦截）
    #[validate(range(
        min = 0,
        max = 100000,
        message = "server.visualization.position_invalid"
    ))]
    pub x: i32,
    #[validate(range(
        min = 0,
        max = 100000,
        message = "server.visualization.position_invalid"
    ))]
    pub y: i32,
    #[validate(range(
        min = 1,
        max = 10000,
        message = "server.visualization.position_invalid"
    ))]
    pub width: i32,
    #[validate(range(
        min = 1,
        max = 10000,
        message = "server.visualization.position_invalid"
    ))]
    pub height: i32,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[validate(schema(function = "validate_topology_nodes_coords"))]
#[ts(export)]
pub struct TopologyNodesRequest {
    pub nodes: Vec<TopologyNodeItem>,
}

/// 节点坐标逐项校验（Vec 嵌套不由 derive 自动展开，显式迭代）
fn validate_topology_nodes_coords(req: &TopologyNodesRequest) -> Result<(), ValidationError> {
    for node in &req.nodes {
        node.validate()
            .map_err(|_| ValidationError::new("server.visualization.position_invalid"))?;
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct TopologyConnectionRequest {
    /// 连线类型：physical（默认，手动示意）/ logical（链路聚合）
    pub connection_type: Option<String>,
    pub source_device_id: Uuid,
    pub target_device_id: Uuid,
    /// 手动物理连线：可选的单侧端口
    pub source_device_port_id: Option<Uuid>,
    pub target_device_port_id: Option<Uuid>,
    pub label: Option<String>,
    /// 逻辑连线：源侧成员端口组（链路聚合）
    pub source_port_ids: Option<Vec<Uuid>>,
    /// 逻辑连线：目标侧成员端口组
    pub target_port_ids: Option<Vec<Uuid>>,
}

/// 派生物理连线的中间节点（信息点/配线架）。
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct TopologyHop {
    pub node_type: String,
    pub node_id: Uuid,
    pub node_label: Option<String>,
}

/// 派生物理连线的一段线路。
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct TopologyCableSegment {
    pub cable_id: Uuid,
    pub cable_label: Option<String>,
}

/// 逻辑连线的成员端口。
#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct TopologyMemberPort {
    pub port_id: Uuid,
    pub port_number: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct TopologyConnectionView {
    /// 派生物理连线为合成 id（cable:{md5}），存储连线为 UUID
    pub id: String,
    /// physical | logical
    pub connection_type: String,
    /// 是否由线路（cable_links）实时派生
    pub derived: bool,
    pub source_device_id: Uuid,
    pub target_device_id: Uuid,
    pub source_device_name: Option<String>,
    pub target_device_name: Option<String>,
    pub source_port_id: Option<Uuid>,
    pub target_port_id: Option<Uuid>,
    pub source_port_label: Option<String>,
    pub target_port_label: Option<String>,
    pub label: Option<String>,
    pub auto_discovered: bool,
    /// 物理派生：途经的中间节点（信息点/配线架）
    pub hops: Vec<TopologyHop>,
    /// 物理派生：逐段线路（段数 = hops 数 + 1）
    pub cables: Vec<TopologyCableSegment>,
    /// 逻辑连线：源/目标侧成员端口组
    pub source_members: Vec<TopologyMemberPort>,
    pub target_members: Vec<TopologyMemberPort>,
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct TopologyNodeWithDevice {
    pub id: Uuid,
    pub device_id: Uuid,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub device_name: Option<String>,
    pub device_type: Option<String>,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub seller: Option<String>,
    pub snmp_version: Option<String>,
    pub snmp_port: Option<i32>,
    pub workstation_name: Option<String>,
    /// 设备必须归房间（devices.room_id NOT NULL），房间必须归组织
    /// （rooms.org_id NOT NULL），故房间与组织四个字段恒有值，不做空值回退
    pub room_id: Uuid,
    pub room_name: String,
    pub org_id: Uuid,
    pub org_name: String,
    pub cabinet_id: Option<Uuid>,
    pub cabinet_name: Option<String>,
    pub ip_address: Option<String>,
}

mod candidates;
mod connections;
mod discovery;
mod nodes;
#[cfg(test)]
mod tests;

pub use candidates::{
    LinkCandidateGenerateResult, TopologyLinkCandidate, accept_link_candidate, get_link_candidates,
    refresh_link_candidates, reject_link_candidate,
};
pub use connections::{
    create_topology_connection, delete_topology_connection, get_topology_connections,
};
pub use discovery::{AutoDiscoverResult, auto_discover_all_topology, trigger_auto_discover};
pub use nodes::{delete_topology_node, get_topology_nodes, save_topology_nodes};
