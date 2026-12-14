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

// 节点管理

pub async fn get_topology_nodes(pool: &PgPool) -> Result<Response, VisualizationError> {
    let nodes = sqlx::query_as::<_, TopologyNodeWithDevice>(
        r"SELECT tn.id, tn.device_id, tn.x, tn.y, tn.width, tn.height,
                 d.name AS device_name, d.device_type, d.brand, d.model,
                 d.seller, d.snmp_version, d.snmp_port,
                 w.name AS workstation_name,
                 r.id AS room_id, r.name AS room_name,
                 o.id AS org_id, o.name AS org_name,
                 c.id AS cabinet_id, c.name AS cabinet_name,
                 (SELECT host(dm.ip_address) FROM snmp_neighbor_entries dm
                   WHERE dm.device_id = d.id
                   ORDER BY dm.updated_at DESC, dm.id DESC LIMIT 1) AS ip_address
          FROM topology_nodes tn
          JOIN devices d ON tn.device_id = d.id
          LEFT JOIN workstations w ON d.workstation_id = w.id
          JOIN rooms r ON d.room_id = r.id
          JOIN organizations o ON r.org_id = o.id
          LEFT JOIN positions p ON d.position_id = p.id
          LEFT JOIN cabinets c ON p.cabinet_id = c.id
          ORDER BY tn.created_at",
    )
    .fetch_all(pool)
    .await?;

    Ok(ok_json(
        nodes,
        "server.visualization.topology_nodes_retrieved",
    ))
}

pub async fn save_topology_nodes(
    pool: &PgPool,
    req: TopologyNodesRequest,
) -> Result<Response, VisualizationError> {
    if req.nodes.is_empty() {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.nodes_empty",
        )));
    }

    let mut tx = pool.begin().await?;

    // 去重后再比对存在数：请求携带重复 device_id 时 COUNT≠原始长度
    // 会把合法 id 误报为不存在
    let device_ids: Vec<Uuid> = req
        .nodes
        .iter()
        .map(|n| n.device_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE id = ANY($1)")
        .bind(&device_ids)
        .fetch_one(&mut *tx)
        .await?;

    if existing_count as usize != device_ids.len() {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.device_ids_invalid",
        )));
    }

    for node in &req.nodes {
        sqlx::query(
            r"INSERT INTO topology_nodes (device_id, x, y, width, height)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (device_id)
             DO UPDATE SET
                 x = EXCLUDED.x,
                 y = EXCLUDED.y,
                 width = EXCLUDED.width,
                 height = EXCLUDED.height,
                 updated_at = NOW()",
        )
        .bind(node.device_id)
        .bind(node.x)
        .bind(node.y)
        .bind(node.width)
        .bind(node.height)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(ok_json((), "server.visualization.topology_nodes_saved"))
}

pub async fn delete_topology_node(
    pool: &PgPool,
    device_id: Path<Uuid>,
) -> Result<Response, VisualizationError> {
    let device_id = device_id.0;

    let result = sqlx::query("DELETE FROM topology_nodes WHERE device_id = $1")
        .bind(device_id)
        .execute(pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(VisualizationError::NotFound(msg(
            "server.visualization.topology_node_not_found",
        )));
    }

    Ok(ok_json((), "server.visualization.topology_node_deleted"))
}

// 连线查询（派生 + 存储）

/// 递归 CTE 的派生结果行：via_* 数组按跳展开。
#[derive(Debug, FromRow)]
struct DerivedConnectionRow {
    id: String,
    source_device_id: Uuid,
    source_device_name: Option<String>,
    source_port_id: Uuid,
    source_port_label: Option<String>,
    target_device_id: Uuid,
    target_device_name: Option<String>,
    target_port_id: Uuid,
    target_port_label: Option<String>,
    via_types: Vec<String>,
    via_ids: Vec<Uuid>,
    via_cables: Vec<Uuid>,
    via_cable_labels: Vec<Option<String>>,
}

/// 基于 cable_links 实时推导设备↔设备的物理连线（含多段线路路径）。
///
/// 从每个设备侧端点（交换机端口/设备物理接口）出发，穿过信息点与
/// 配线架中间节点（深度上限 8），到达另一台设备的端点即终止；
/// 同一对端点按最短路径去重，方向取字典序保证 A→B/B→A 不重复。
async fn derive_physical_connections(
    pool: &PgPool,
) -> Result<Vec<TopologyConnectionView>, VisualizationError> {
    let rows = sqlx::query_as::<_, DerivedConnectionRow>(
        r"WITH RECURSIVE
        edges AS (
            SELECT a_endpoint_type AS from_type, a_endpoint_id AS from_id,
                   b_endpoint_type AS to_type, b_endpoint_id AS to_id,
                   id AS cable_id, cable_label
            FROM cable_links
            UNION ALL
            SELECT b_endpoint_type, b_endpoint_id, a_endpoint_type, a_endpoint_id, id, cable_label
            FROM cable_links
        ),
        start_points AS (
            SELECT 'device_interface'::VARCHAR AS ep_type, di.id AS ep_id, di.device_id,
                   di.name AS ep_label
            FROM device_interfaces di
            WHERE di.physical_type <> 'virtual'
        ),
        walk AS (
            SELECT sp.ep_type AS cur_type, sp.ep_id AS cur_id,
                   sp.device_id AS src_device_id, sp.ep_id AS src_ep_id, sp.ep_label AS src_label,
                   ARRAY[]::VARCHAR[] AS via_types, ARRAY[]::UUID[] AS via_ids,
                   ARRAY[]::UUID[] AS via_cables, ARRAY[]::VARCHAR[] AS via_cable_labels,
                   ARRAY[sp.ep_id]::UUID[] AS visited, 0 AS depth
            FROM start_points sp
            UNION ALL
            SELECT e.to_type, e.to_id,
                   w.src_device_id, w.src_ep_id, w.src_label,
                   CASE WHEN w.depth = 0 THEN w.via_types ELSE w.via_types || e.from_type END,
                   CASE WHEN w.depth = 0 THEN w.via_ids ELSE w.via_ids || e.from_id END,
                   w.via_cables || e.cable_id,
                   w.via_cable_labels || e.cable_label,
                   w.visited || e.to_id, w.depth + 1
            FROM walk w
            JOIN edges e ON e.from_type = w.cur_type AND e.from_id = w.cur_id
            WHERE w.depth < 8
              AND NOT (e.to_id = ANY(w.visited))
              AND (w.depth = 0 OR w.cur_type IN ('net_outlet', 'patch_panel'))
        ),
        reached AS (
            SELECT w.src_device_id, w.src_ep_id, w.src_label, w.depth,
                   w.cur_id AS tgt_ep_id,
                   w.via_types, w.via_ids, w.via_cables, w.via_cable_labels,
                   di.device_id AS tgt_device_id,
                   di.name AS tgt_label
            FROM walk w
            JOIN device_interfaces di ON w.cur_type = 'device_interface' AND di.id = w.cur_id
            WHERE w.depth > 0 AND w.cur_type = 'device_interface'
        )
        SELECT DISTINCT ON (LEAST(r.src_ep_id, r.tgt_ep_id), GREATEST(r.src_ep_id, r.tgt_ep_id))
               'cable:' || md5(r.via_cables::text) AS id,
               r.src_device_id AS source_device_id, sd.name AS source_device_name,
               r.src_ep_id AS source_port_id, r.src_label AS source_port_label,
               r.tgt_device_id AS target_device_id, td.name AS target_device_name,
               r.tgt_ep_id AS target_port_id, r.tgt_label AS target_port_label,
               r.via_types, r.via_ids, r.via_cables, r.via_cable_labels
        FROM reached r
        JOIN devices sd ON sd.id = r.src_device_id
        JOIN devices td ON td.id = r.tgt_device_id
        WHERE r.tgt_device_id IS NOT NULL AND r.tgt_device_id <> r.src_device_id
        ORDER BY LEAST(r.src_ep_id, r.tgt_ep_id), GREATEST(r.src_ep_id, r.tgt_ep_id),
                 r.depth, r.src_ep_id",
    )
    .fetch_all(pool)
    .await?;

    // 批量解析中间节点名称（信息点/配线架）
    let mut outlet_ids: Vec<Uuid> = Vec::new();
    let mut panel_ids: Vec<Uuid> = Vec::new();
    for row in &rows {
        for (node_type, node_id) in row.via_types.iter().zip(row.via_ids.iter()) {
            match node_type.as_str() {
                "net_outlet" => outlet_ids.push(*node_id),
                "patch_panel" => panel_ids.push(*node_id),
                _ => {}
            }
        }
    }

    let mut label_map: HashMap<Uuid, String> = HashMap::new();
    if !outlet_ids.is_empty() {
        let names: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, name FROM net_outlets WHERE id = ANY($1)")
                .bind(&outlet_ids)
                .fetch_all(pool)
                .await?;
        label_map.extend(names);
    }
    if !panel_ids.is_empty() {
        let names: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, name FROM patch_panels WHERE id = ANY($1)")
                .bind(&panel_ids)
                .fetch_all(pool)
                .await?;
        label_map.extend(names);
    }

    let connections = rows
        .into_iter()
        .map(|row| {
            let hops = row
                .via_types
                .iter()
                .zip(row.via_ids.iter())
                .map(|(node_type, node_id)| TopologyHop {
                    node_type: node_type.clone(),
                    node_id: *node_id,
                    node_label: label_map.get(node_id).cloned(),
                })
                .collect();
            let cables = row
                .via_cables
                .iter()
                .zip(row.via_cable_labels.iter())
                .map(|(cable_id, cable_label)| TopologyCableSegment {
                    cable_id: *cable_id,
                    cable_label: cable_label.clone(),
                })
                .collect();
            TopologyConnectionView {
                id: row.id,
                connection_type: "physical".to_string(),
                derived: true,
                source_device_id: row.source_device_id,
                target_device_id: row.target_device_id,
                source_device_name: row.source_device_name,
                target_device_name: row.target_device_name,
                source_port_id: Some(row.source_port_id),
                target_port_id: Some(row.target_port_id),
                source_port_label: row.source_port_label,
                target_port_label: row.target_port_label,
                label: None,
                auto_discovered: true,
                hops,
                cables,
                source_members: Vec::new(),
                target_members: Vec::new(),
            }
        })
        .collect();

    Ok(connections)
}

/// 存储连线成员的临时解析结构。
#[derive(Debug, Deserialize)]
struct StoredMember {
    side: String,
    port_id: Uuid,
    port_number: Option<String>,
}

#[derive(Debug, FromRow)]
struct StoredConnectionRow {
    id: String,
    connection_type: String,
    source_device_id: Uuid,
    target_device_id: Uuid,
    source_device_port_id: Option<Uuid>,
    target_device_port_id: Option<Uuid>,
    label: Option<String>,
    auto_discovered: bool,
    source_device_name: Option<String>,
    target_device_name: Option<String>,
    source_port_label: Option<String>,
    target_port_label: Option<String>,
    members: Option<serde_json::Value>,
}

/// 读取存储连线：手动物理示意 + 逻辑（链路聚合，含成员端口组）。
async fn stored_connections(
    pool: &PgPool,
) -> Result<Vec<TopologyConnectionView>, VisualizationError> {
    let rows = sqlx::query_as::<_, StoredConnectionRow>(
        r"SELECT tc.id::TEXT AS id, tc.connection_type,
                 tc.source_device_id, tc.target_device_id,
                 tc.source_device_port_id, tc.target_device_port_id,
                 tc.label, tc.auto_discovered,
                 sd.name AS source_device_name, td.name AS target_device_name,
                 sp.name AS source_port_label, tp.name AS target_port_label,
                 COALESCE(
                   (SELECT json_agg(json_build_object(
                             'side', m.side, 'port_id', m.device_port_id,
                             'port_number', di.name) ORDER BY di.name)
                    FROM topology_connection_members m
                    JOIN device_interfaces di ON di.id = m.device_port_id
                    WHERE m.connection_id = tc.id),
                   '[]'::json
                 ) AS members
          FROM topology_connections tc
          JOIN devices sd ON sd.id = tc.source_device_id
          JOIN devices td ON td.id = tc.target_device_id
          LEFT JOIN device_interfaces sp ON sp.id = tc.source_device_port_id
          LEFT JOIN device_interfaces tp ON tp.id = tc.target_device_port_id
          ORDER BY tc.created_at",
    )
    .fetch_all(pool)
    .await?;

    let mut connections = Vec::with_capacity(rows.len());
    for row in rows {
        let mut source_members = Vec::new();
        let mut target_members = Vec::new();
        if let Some(serde_json::Value::Array(items)) = &row.members {
            for item in items {
                if let Ok(member) = serde_json::from_value::<StoredMember>(item.clone()) {
                    let entry = TopologyMemberPort {
                        port_id: member.port_id,
                        port_number: member.port_number,
                    };
                    match member.side.as_str() {
                        "source" => source_members.push(entry),
                        "target" => target_members.push(entry),
                        // 未知 side 属存储层数据损坏：静默归 target 会让连线
                        // 两端指向错误端口，显式跳过并告警
                        other => {
                            foims_common::log_warn!(
                                "log.visualization.connection_member_side_invalid",
                                side = other,
                                connection = row.id
                            );
                        }
                    }
                }
            }
        }

        connections.push(TopologyConnectionView {
            id: row.id,
            connection_type: row.connection_type,
            derived: false,
            source_device_id: row.source_device_id,
            target_device_id: row.target_device_id,
            source_device_name: row.source_device_name,
            target_device_name: row.target_device_name,
            source_port_id: row.source_device_port_id,
            target_port_id: row.target_device_port_id,
            source_port_label: row.source_port_label,
            target_port_label: row.target_port_label,
            label: row.label,
            auto_discovered: row.auto_discovered,
            hops: Vec::new(),
            cables: Vec::new(),
            source_members,
            target_members,
        });
    }

    Ok(connections)
}

pub async fn get_topology_connections(pool: &PgPool) -> Result<Response, VisualizationError> {
    let mut connections = derive_physical_connections(pool).await?;
    connections.extend(stored_connections(pool).await?);

    Ok(ok_json(
        connections,
        "server.visualization.topology_connections_retrieved",
    ))
}

// 连线创建/删除

/// 物理连线的一个完整端点：设备与其端口必须作为整体参与无向规范化。
type PhysicalEndpoint = (Uuid, Option<Uuid>);

/// 将两个端点按 UUID 排序，仅用于重复比较，不改变存储和展示方向。
///
/// 不能只规范化设备对后仍保留原端口位置，否则 `(A,p1)->(B,p2)` 与
/// `(B,p2)->(A,p1)` 会被误判为不同组合。
fn normalize_physical_endpoints(
    source_device_id: Uuid,
    source_port_id: Option<Uuid>,
    target_device_id: Uuid,
    target_port_id: Option<Uuid>,
) -> [PhysicalEndpoint; 2] {
    let source = (source_device_id, source_port_id);
    let target = (target_device_id, target_port_id);
    if source <= target {
        [source, target]
    } else {
        [target, source]
    }
}

/// 校验端口列表全部属于指定设备，返回是否合法。
async fn ports_belong_to_device(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    port_ids: &[Uuid],
    device_id: Uuid,
) -> Result<bool, VisualizationError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM device_interfaces WHERE id = ANY($1) AND device_id = $2",
    )
    .bind(port_ids)
    .bind(device_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count as usize == port_ids.len())
}

pub async fn create_topology_connection(
    pool: &PgPool,
    req: TopologyConnectionRequest,
) -> Result<Response, VisualizationError> {
    let connection_type = req
        .connection_type
        .unwrap_or_else(|| "physical".to_string());
    if !matches!(connection_type.as_str(), "physical" | "logical") {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.connection_type_invalid",
        )));
    }

    if req.source_device_id == req.target_device_id {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.self_connection_forbidden",
        )));
    }

    if let Some(label) = &req.label
        && label.chars().count() > 100
    {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.connection_label_too_long",
        )));
    }

    let mut tx = pool.begin().await?;

    // 设备存在性
    let device_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE id = ANY($1)")
        .bind(vec![req.source_device_id, req.target_device_id])
        .fetch_one(&mut *tx)
        .await?;
    if device_count != 2 {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.device_ids_invalid",
        )));
    }

    let new_id: Uuid;

    if connection_type == "logical" {
        // 链路聚合：两端必须提供成员端口组
        let source_port_ids = req.source_port_ids.clone().unwrap_or_default();
        let target_port_ids = req.target_port_ids.clone().unwrap_or_default();
        if source_port_ids.is_empty() || target_port_ids.is_empty() {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.logical_members_required",
            )));
        }
        if source_port_ids.len()
            != source_port_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
            || target_port_ids.len()
                != target_port_ids
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
        {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.logical_members_duplicated",
            )));
        }

        // 端口归属校验
        if !ports_belong_to_device(&mut tx, &source_port_ids, req.source_device_id).await?
            || !ports_belong_to_device(&mut tx, &target_port_ids, req.target_device_id).await?
        {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.connection_ports_invalid",
            )));
        }

        // 成员端口不得同时参与多条逻辑连接
        let mut all_members = source_port_ids.clone();
        all_members.extend(target_port_ids.iter().copied());
        let aggregated: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM topology_connection_members WHERE device_port_id = ANY($1)",
        )
        .bind(&all_members)
        .fetch_one(&mut *tx)
        .await?;
        if aggregated > 0 {
            return Err(VisualizationError::Conflict(msg(
                "server.visualization.member_port_conflict",
            )));
        }

        // 同一对设备仅允许一条逻辑连接（预检给出精确业务文案；
        // 并发窗口下的唯一索引冲突 23505 经 From<sqlx::Error> 映射为 409 冲突）
        let existing: i64 = sqlx::query_scalar(
            r"SELECT COUNT(*) FROM topology_connections
               WHERE connection_type = 'logical'
                 AND LEAST(source_device_id, target_device_id) = LEAST($1, $2)
                 AND GREATEST(source_device_id, target_device_id) = GREATEST($1, $2)",
        )
        .bind(req.source_device_id)
        .bind(req.target_device_id)
        .fetch_one(&mut *tx)
        .await?;
        if existing > 0 {
            return Err(VisualizationError::Conflict(msg(
                "server.visualization.logical_connection_exists",
            )));
        }

        let row = sqlx::query_as::<_, (Uuid,)>(
            r"INSERT INTO topology_connections
                 (source_device_id, target_device_id, label, connection_type)
             VALUES ($1, $2, $3, 'logical')
             RETURNING id",
        )
        .bind(req.source_device_id)
        .bind(req.target_device_id)
        .bind(&req.label)
        .fetch_one(&mut *tx)
        .await?;
        new_id = row.0;

        for (side, port_ids) in [("source", &source_port_ids), ("target", &target_port_ids)] {
            for port_id in port_ids {
                sqlx::query(
                    r"INSERT INTO topology_connection_members
                         (connection_id, device_id, device_port_id, side)
                     VALUES ($1, $2, $3, $4)",
                )
                .bind(new_id)
                .bind(if side == "source" {
                    req.source_device_id
                } else {
                    req.target_device_id
                })
                .bind(port_id)
                .bind(side)
                .execute(&mut *tx)
                .await?;
            }
        }
    } else {
        // 手动物理示意连线：可选端口必须归属对应设备
        for (port_id, device_id) in [
            (req.source_device_port_id, req.source_device_id),
            (req.target_device_port_id, req.target_device_id),
        ] {
            if let Some(port_id) = port_id {
                let ports = vec![port_id];
                if !ports_belong_to_device(&mut tx, &ports, device_id).await? {
                    return Err(VisualizationError::Validation(msg(
                        "server.visualization.connection_ports_invalid",
                    )));
                }
            }
        }

        // 两端作为整体规范化后再双向比较，反向提交时端口随设备一起换向。
        let [
            (first_device_id, first_port_id),
            (second_device_id, second_port_id),
        ] = normalize_physical_endpoints(
            req.source_device_id,
            req.source_device_port_id,
            req.target_device_id,
            req.target_device_port_id,
        );

        // 旧库物理唯一索引只规范化设备对，无法拦住反向端口组合。按完整
        // 端点对加事务级咨询锁，使本 API 的“查重 + 插入”串行执行；
        // 其他写入方仍需修正索引（见 DDL 建议）。
        let first_port_key = first_port_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "null".to_string());
        let second_port_key = second_port_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "null".to_string());
        let lock_key = format!(
            "topology:physical:{first_device_id}:{first_port_key}:{second_device_id}:{second_port_key}"
        );
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(lock_key)
            .execute(&mut *tx)
            .await?;

        let existing: i64 = sqlx::query_scalar(
            r"SELECT COUNT(*) FROM topology_connections
               WHERE connection_type = 'physical'
                 AND (
                   (source_device_id = $1 AND target_device_id = $2
                    AND source_device_port_id IS NOT DISTINCT FROM $3
                    AND target_device_port_id IS NOT DISTINCT FROM $4)
                   OR
                   (source_device_id = $2 AND target_device_id = $1
                    AND source_device_port_id IS NOT DISTINCT FROM $4
                    AND target_device_port_id IS NOT DISTINCT FROM $3)
                 )",
        )
        .bind(first_device_id)
        .bind(second_device_id)
        .bind(first_port_id)
        .bind(second_port_id)
        .fetch_one(&mut *tx)
        .await?;
        if existing > 0 {
            return Err(VisualizationError::Conflict(msg(
                "server.visualization.connection_duplicate",
            )));
        }

        let row = sqlx::query_as::<_, (Uuid,)>(
            r"INSERT INTO topology_connections
                 (source_device_id, target_device_id, source_device_port_id,
                  target_device_port_id, label, connection_type)
             VALUES ($1, $2, $3, $4, $5, 'physical')
             RETURNING id",
        )
        .bind(req.source_device_id)
        .bind(req.target_device_id)
        .bind(req.source_device_port_id)
        .bind(req.target_device_port_id)
        .bind(&req.label)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            // 并发窗口兜底：物理连线唯一索引（设备对+端口组合）冲突映射为 409
            if let sqlx::Error::Database(ref db_err) = e
                && db_err.is_unique_violation()
            {
                return VisualizationError::Conflict(msg(
                    "server.visualization.connection_duplicate",
                ));
            }
            VisualizationError::from(e)
        })?;
        new_id = row.0;
    }

    tx.commit().await?;

    Ok(ok_json(
        serde_json::json!({ "id": new_id }),
        "server.visualization.topology_connection_created",
    ))
}

pub async fn delete_topology_connection(
    pool: &PgPool,
    id: Path<Uuid>,
) -> Result<Response, VisualizationError> {
    let id = id.0;

    let result = sqlx::query("DELETE FROM topology_connections WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(VisualizationError::NotFound(msg(
            "server.visualization.topology_connection_not_found",
        )));
    }

    Ok(ok_json(
        (),
        "server.visualization.topology_connection_deleted",
    ))
}

// 自动发现（基于线路数据确保节点）

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct AutoDiscoverResult {
    pub added_nodes: usize,
    pub discovered_connections: usize,
}

/// 自动发现：为设备模块中存在而布局中缺失的设备补齐拓扑节点，
/// 并基于线路数据派生物理连线。
///
/// 物理连线自 SQL 派生后无需落库，自动发现仅负责补节点。
///
/// 无来源列可区分本轮自动连线与 CSV 导入的 `auto_discovered` 行，因此
/// 保守地完全不删除旧存储连线，避免误删导入数据。
pub async fn auto_discover_all_topology(
    pool: &PgPool,
) -> Result<AutoDiscoverResult, VisualizationError> {
    let derived = derive_physical_connections(pool).await?;
    let mut tx = pool.begin().await?;

    // 坐标分配单语句完成：候选设备按名称排序，以现有节点总数为基偏移
    // 计算网格坐标；ON CONFLICT 容忍并发自动发现已补建同一设备节点。
    let added_nodes = sqlx::query_scalar::<_, Uuid>(
        r"WITH candidates AS (
            SELECT d.id, d.name
            FROM devices d
            WHERE NOT EXISTS (
                SELECT 1 FROM topology_nodes tn WHERE tn.device_id = d.id
            )
        ),
        ranked AS (
            SELECT c.id AS device_id,
                   ROW_NUMBER() OVER (ORDER BY c.name, c.id)
                       + (SELECT COUNT(*) FROM topology_nodes) AS ordinal
            FROM candidates c
        )
        INSERT INTO topology_nodes (device_id, x, y, width, height)
        SELECT device_id,
               (100 + ((ordinal - 1) % 8) * 250)::int,
               (100 + ((ordinal - 1) / 8) * 150)::int,
               200,
               100
        FROM ranked
        ON CONFLICT (device_id) DO NOTHING
        RETURNING device_id",
    )
    .fetch_all(&mut *tx)
    .await?
    .len();

    // 本轮没有新创建的存储连线可清理；节点补建与（未来若恢复的）本轮
    // 连线清理保持在同一事务内。当前不执行任何旧连线删除。
    tx.commit().await?;

    Ok(AutoDiscoverResult {
        added_nodes,
        discovered_connections: derived.len(),
    })
}

/// 批量自动发现：按线路数据补建缺失节点，返回新增节点数与派生连线数；
/// 不删除来源不可辨的历史存储连线。
pub async fn trigger_auto_discover(pool: &PgPool) -> Result<Response, VisualizationError> {
    let result = auto_discover_all_topology(pool).await?;
    Ok(ok_json(
        result,
        "server.visualization.auto_discover_completed",
    ))
}

// LLDP/CDP 链路候选

/// LLDP/CDP 链路候选行（JOIN 设备名，供拓扑页发现候选面板展示）
#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct TopologyLinkCandidate {
    pub id: Uuid,
    /// lldp | cdp
    pub discovery_source: String,
    pub device_id: Uuid,
    pub device_name: Option<String>,
    pub local_port: String,
    pub local_interface_id: Option<Uuid>,
    pub peer_device_id: Option<Uuid>,
    pub peer_device_name: Option<String>,
    pub peer_chassis_id: String,
    pub peer_port_id: Option<String>,
    /// high（LLDP 双向命中）| medium（单侧 LLDP/CDP 解析到设备）| low（对端不可解析）
    pub confidence: String,
    /// pending | accepted | rejected
    pub status: String,
    /// 生成证据（chassis/port/双向命中标记等）
    pub evidence: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// 候选生成结果
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct LinkCandidateGenerateResult {
    pub generated: usize,
    /// 本轮未再观测到而清理的 pending 候选数
    pub removed: usize,
}

/// 候选生成器的 LLDP 输入行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct LldpObsRow {
    pub device_id: Uuid,
    pub local_port: String,
    pub chassis_id: Option<String>,
    pub port_id: Option<String>,
}

/// 候选生成器的 CDP 输入行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct CdpObsRow {
    pub device_id: Uuid,
    pub local_port: String,
    pub neighbor_device: Option<String>,
    pub neighbor_port: Option<String>,
}

/// 候选生成器的接口台账行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct IfaceRow {
    pub id: Uuid,
    pub device_id: Uuid,
    pub name: String,
    pub if_name: Option<String>,
    pub mac_address: Option<String>,
}

/// 候选生成器的设备行
#[derive(Debug, Clone, FromRow)]
pub(crate) struct DeviceRow {
    pub id: Uuid,
    pub name: String,
    pub hostname: Option<String>,
}

/// 候选草稿（生成器输出，落库前中间态）
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LinkCandidateDraft {
    pub source: &'static str,
    pub device_id: Uuid,
    pub local_port: String,
    pub local_interface_id: Option<Uuid>,
    pub peer_device_id: Option<Uuid>,
    pub peer_chassis_id: String,
    pub peer_port_id: Option<String>,
    pub confidence: &'static str,
    pub evidence: serde_json::Value,
}

/// 接口台账端口名归一键：name 与 if_name 都参与匹配。
fn iface_port_key(port: &str) -> String {
    port.trim().to_lowercase()
}

/// 从全部接口行构建：MAC → 设备、(设备, 端口名) → 接口 两张索引。
fn build_iface_indexes(
    ifaces: &[IfaceRow],
) -> (HashMap<String, Uuid>, HashMap<(Uuid, String), Uuid>) {
    let mut mac_to_device: HashMap<String, Uuid> = HashMap::new();
    let mut iface_by_port: HashMap<(Uuid, String), Uuid> = HashMap::new();
    for iface in ifaces {
        if let Some(mac) = &iface.mac_address {
            // 空/非法 MAC 不参与设备识别
            if valid_mac(mac) {
                mac_to_device
                    .entry(normalize_mac(mac))
                    .or_insert(iface.device_id);
            }
        }
        iface_by_port
            .entry((iface.device_id, iface_port_key(&iface.name)))
            .or_insert(iface.id);
        if let Some(if_name) = &iface.if_name {
            iface_by_port
                .entry((iface.device_id, iface_port_key(if_name)))
                .or_insert(iface.id);
        }
    }
    (mac_to_device, iface_by_port)
}

/// 设备名/主机名 → 设备索引（文本归一：trim + 小写）。
fn build_device_name_index(devices: &[DeviceRow]) -> HashMap<String, Uuid> {
    let mut index = HashMap::new();
    for device in devices {
        index
            .entry(device.name.trim().to_lowercase())
            .or_insert(device.id);
        if let Some(hostname) = &device.hostname {
            index
                .entry(hostname.trim().to_lowercase())
                .or_insert(device.id);
        }
    }
    index
}

/// LLDP/CDP 观测 → 链路候选草稿（纯函数，可单测）。
///
/// 置信度口径：
/// - LLDP 双向命中（A→B 与 B→A 互指且端口对应）= high；
/// - LLDP 单侧 / CDP 解析到设备（chassis MAC 命中接口台账 / 邻居名
///   命中设备名或主机名）= medium；
/// - 对端不可解析（chassis 非 MAC 或邻居名未命中台账）= low。
///
/// 同一连接键（设备、本地接口、来源、对端标识、对端端口）保留置信度
/// 最高的草稿。
pub(crate) fn generate_link_candidates(
    lldp: &[LldpObsRow],
    cdp: &[CdpObsRow],
    ifaces: &[IfaceRow],
    devices: &[DeviceRow],
) -> Vec<LinkCandidateDraft> {
    let (mac_to_device, iface_by_port) = build_iface_indexes(ifaces);
    let name_to_device = build_device_name_index(devices);

    let local_iface_of = |device_id: Uuid, port: &str| -> Option<Uuid> {
        iface_by_port
            .get(&(device_id, iface_port_key(port)))
            .copied()
    };
    // LLDP chassis MAC → 对端设备（非 MAC 形态的 chassis 不做设备识别）
    let peer_device_by_chassis = |chassis: Option<&String>| -> Option<Uuid> {
        chassis
            .filter(|c| valid_mac(c))
            .map(|c| normalize_mac(c))
            .and_then(|mac| mac_to_device.get(&mac).copied())
    };

    let mut drafts: HashMap<(Uuid, Uuid, &'static str, String, String), LinkCandidateDraft> =
        HashMap::new();
    let nil_iface = Uuid::nil();

    let mut push = |draft: LinkCandidateDraft| {
        let key = (
            draft.device_id,
            draft.local_interface_id.unwrap_or(nil_iface),
            draft.source,
            draft.peer_chassis_id.trim().to_lowercase(),
            draft.peer_port_id.clone().unwrap_or_default(),
        );
        let existing = drafts.entry(key).or_insert(draft.clone());
        // 高置信度优先保留（high > medium > low）
        let rank = |c: &str| match c {
            "high" => 0,
            "medium" => 1,
            _ => 2,
        };
        if rank(draft.confidence) < rank(existing.confidence) {
            *existing = draft;
        }
    };

    // LLDP：chassis MAC 命中接口台账识别对端；port_id 匹配对端接口名
    for row in lldp {
        let peer_device = peer_device_by_chassis(row.chassis_id.as_ref());
        let local_iface = local_iface_of(row.device_id, &row.local_port);
        let peer_iface = peer_device
            .zip(row.port_id.as_ref())
            .and_then(|(peer, port)| local_iface_of(peer, port));
        // 双向命中：对端设备也有一条 LLDP 指回本设备，且其对端本地
        // 接口即本端解析出的 peer 接口
        let bidirectional = match (peer_device, peer_iface) {
            (Some(peer), Some(peer_iface)) => lldp.iter().any(|reverse| {
                reverse.device_id == peer
                    && peer_device_by_chassis(reverse.chassis_id.as_ref()) == Some(row.device_id)
                    && local_iface_of(reverse.device_id, &reverse.local_port) == Some(peer_iface)
            }),
            _ => false,
        };
        let confidence = if bidirectional {
            "high"
        } else if peer_device.is_some() {
            "medium"
        } else {
            "low"
        };
        push(LinkCandidateDraft {
            source: "lldp",
            device_id: row.device_id,
            local_port: row.local_port.clone(),
            local_interface_id: local_iface,
            peer_device_id: peer_device,
            peer_chassis_id: row.chassis_id.clone().unwrap_or_default(),
            peer_port_id: row.port_id.clone(),
            confidence,
            evidence: json!({
                "chassis_id": row.chassis_id,
                "local_port": row.local_port,
                "peer_port": row.port_id,
                "bidirectional": bidirectional,
            }),
        });
    }

    // CDP：邻居设备名/主机名文本匹配识别对端
    for row in cdp {
        let peer_device = row.neighbor_device.as_ref().and_then(|name| {
            name_to_device
                .get(name.trim().to_lowercase().as_str())
                .copied()
        });
        let local_iface = local_iface_of(row.device_id, &row.local_port);
        let confidence = if peer_device.is_some() {
            "medium"
        } else {
            "low"
        };
        push(LinkCandidateDraft {
            source: "cdp",
            device_id: row.device_id,
            local_port: row.local_port.clone(),
            local_interface_id: local_iface,
            peer_device_id: peer_device,
            peer_chassis_id: row.neighbor_device.clone().unwrap_or_default(),
            peer_port_id: row.neighbor_port.clone(),
            confidence,
            evidence: json!({
                "neighbor_device": row.neighbor_device,
                "local_port": row.local_port,
                "peer_port": row.neighbor_port,
            }),
        });
    }

    drafts.into_values().collect()
}

/// 从 device_lldps/device_cdps/device_interfaces/devices 生成候选并落库：
/// 已有候选按幂等键更新证据与置信度（status 不回退），消失的 pending
/// 候选清理（快照口径）；accepted/rejected 保留。
///
/// 台账同步（lldp/cdp 段）后调用，也可经 API 手动触发。
pub async fn refresh_link_candidates(
    pool: &PgPool,
) -> Result<LinkCandidateGenerateResult, VisualizationError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7_342_819_506_118_247)")
        .execute(&mut *tx)
        .await?;

    let lldp: Vec<LldpObsRow> = sqlx::query_as(
        "SELECT device_id, local_port, neighbor_chassis_id AS chassis_id, neighbor_port_id AS port_id
           FROM device_lldps",
    )
    .fetch_all(&mut *tx)
    .await?;
    let cdp: Vec<CdpObsRow> = sqlx::query_as(
        "SELECT device_id, local_port, neighbor_device_id AS neighbor_device, neighbor_port
           FROM device_cdps",
    )
    .fetch_all(&mut *tx)
    .await?;
    let ifaces: Vec<IfaceRow> =
        sqlx::query_as("SELECT id, device_id, name, if_name, mac_address FROM device_interfaces")
            .fetch_all(&mut *tx)
            .await?;
    let devices: Vec<DeviceRow> = sqlx::query_as("SELECT id, name, hostname FROM devices")
        .fetch_all(&mut *tx)
        .await?;

    let drafts = generate_link_candidates(&lldp, &cdp, &ifaces, &devices);

    // HTTP 手动生成与定时任务可能同时刷新；事务级咨询锁覆盖读取、
    // 快照清理与幂等键 UPSERT，等待者取得锁后读取最新观测。
    // 调度器的任务 advisory lock 仍保留，用于避免同一任务重复执行。
    let mut generated = 0usize;
    for draft in &drafts {
        // 幂等键与唯一索引 uq_topology_link_candidates_key 表达式一致；
        // 先 UPDATE 后 INSERT 避免 ON CONFLICT 表达式推断的版本差异
        let updated = sqlx::query(
            "UPDATE topology_link_candidates
                SET local_port = $3, peer_device_id = $4, confidence = $5,
                    evidence = $6, updated_at = NOW()
              WHERE device_id = $1
                AND discovery_source = $2
                AND COALESCE(local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid)
                    = COALESCE($7, '00000000-0000-0000-0000-000000000000'::uuid)
                AND peer_chassis_id = $8
                AND COALESCE(peer_port_id, '') = COALESCE($9, '')",
        )
        .bind(draft.device_id)
        .bind(draft.source)
        .bind(&draft.local_port)
        .bind(draft.peer_device_id)
        .bind(draft.confidence)
        .bind(&draft.evidence)
        .bind(draft.local_interface_id)
        .bind(&draft.peer_chassis_id)
        .bind(&draft.peer_port_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();

        if updated == 0 {
            sqlx::query(
                "INSERT INTO topology_link_candidates
                    (device_id, discovery_source, local_port, local_interface_id, peer_device_id, peer_chassis_id, peer_port_id, confidence, evidence)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(draft.device_id)
            .bind(draft.source)
            .bind(&draft.local_port)
            .bind(draft.local_interface_id)
            .bind(draft.peer_device_id)
            .bind(&draft.peer_chassis_id)
            .bind(&draft.peer_port_id)
            .bind(draft.confidence)
            .bind(&draft.evidence)
            .execute(&mut *tx)
            .await?;
            generated += 1;
        }
    }

    // 清理本轮未再观测到的 pending 候选（快照口径）；已决候选保留
    let removed: i64 = sqlx::query_scalar(
        "WITH dead AS (
            DELETE FROM topology_link_candidates
             WHERE status = 'pending'
               AND NOT EXISTS (
                   SELECT 1
                     FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::text[])
                     AS t(device_id, local_interface_id, source, chassis, peer_port)
                    WHERE t.device_id = topology_link_candidates.device_id
                      AND t.source = topology_link_candidates.discovery_source
                      AND COALESCE(t.local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid)
                          = COALESCE(topology_link_candidates.local_interface_id,
                                     '00000000-0000-0000-0000-000000000000'::uuid)
                      AND t.chassis = topology_link_candidates.peer_chassis_id
                      AND COALESCE(t.peer_port, '') = COALESCE(topology_link_candidates.peer_port_id, '')
               )
           RETURNING 1
         ) SELECT COUNT(*) FROM dead",
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.device_id)
            .collect::<Vec<_>>(),
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.local_interface_id)
            .collect::<Vec<_>>(),
    )
    .bind(drafts.iter().map(|d| d.source).collect::<Vec<_>>())
    .bind(
        drafts
            .iter()
            .map(|d| d.peer_chassis_id.clone())
            .collect::<Vec<_>>(),
    )
    .bind(
        drafts
            .iter()
            .map(|d| d.peer_port_id.clone())
            .collect::<Vec<_>>(),
    )
    .fetch_one(&mut *tx)
    .await?;
    let removed = usize::try_from(removed).unwrap_or(0);

    tx.commit().await?;

    Ok(LinkCandidateGenerateResult { generated, removed })
}

/// GET /api/resources/topology/link-candidates?status=pending
pub async fn get_link_candidates(
    pool: &PgPool,
    status: Option<String>,
) -> Result<Response, VisualizationError> {
    // status 白名单校验：非法值 400（不静默回退全量）
    if let Some(status) = &status
        && !matches!(status.as_str(), "pending" | "accepted" | "rejected")
    {
        return Err(foims_common::AppError::Validation(msg(
            "server.visualization.candidate_status_invalid",
        )));
    }

    let rows: Vec<TopologyLinkCandidate> = sqlx::query_as::<_, TopologyLinkCandidate>(
        r"SELECT c.id, c.discovery_source, c.device_id, d.name AS device_name,
                  c.local_port, c.local_interface_id, c.peer_device_id,
                  pd.name AS peer_device_name, c.peer_chassis_id, c.peer_port_id,
                  c.confidence, c.status, c.evidence, c.created_at, c.updated_at
             FROM topology_link_candidates c
             JOIN devices d ON d.id = c.device_id
             LEFT JOIN devices pd ON pd.id = c.peer_device_id
            WHERE ($1::text IS NULL OR c.status = $1)
            ORDER BY CASE c.confidence WHEN 'high' THEN 0 WHEN 'medium' THEN 1 ELSE 2 END,
                     c.updated_at DESC",
    )
    .bind(status)
    .fetch_all(pool)
    .await?;

    Ok(ok_json(rows, "server.visualization.candidates_fetched"))
}

/// POST /api/resources/topology/link-candidates/{id}/accept：pending 候选
/// 写入 cable_links（device_interface ↔ device_interface，端点按 UUID
/// 规范化排序满足 chk_cable_links_canonical），连线已存在时直接标记接受；
/// 任一端点接口未解析 400。
pub async fn accept_link_candidate(
    pool: &PgPool,
    id: Uuid,
) -> Result<Response, VisualizationError> {
    let mut tx = pool.begin().await?;

    let candidate: (Option<Uuid>, Option<Uuid>, Option<String>, String) = sqlx::query_as(
        "SELECT local_interface_id, peer_device_id, peer_port_id, status
           FROM topology_link_candidates WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        foims_common::AppError::NotFound(msg("server.visualization.candidate_not_found"))
    })?;

    let (local_interface_id, peer_device_id, peer_port_id, status) = candidate;
    if status != "pending" {
        return Err(foims_common::AppError::Validation(msg(
            "server.visualization.candidate_not_pending",
        )));
    }

    // 建线前置条件：本端接口与对端设备均已在生成阶段解析；
    // 对端接口按 peer_port_id 匹配其 name/if_name（name 精确命中优先）
    let local = local_interface_id.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;
    let peer_device = peer_device_id.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;
    let peer: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM device_interfaces
          WHERE device_id = $1 AND (name = $2 OR if_name = $2)
          ORDER BY CASE WHEN name = $2 THEN 0 ELSE 1 END LIMIT 1",
    )
    .bind(peer_device)
    .bind(&peer_port_id)
    .fetch_optional(&mut *tx)
    .await?;
    let peer = peer.ok_or_else(|| {
        foims_common::AppError::Validation(msg(
            "server.visualization.candidate_endpoint_unresolved",
        ))
    })?;

    // chk_no_self_link 与 chk_cable_links_canonical 由端点排序规避：
    // device_interface 同型端点按 UUID 小端为 A
    let (a_endpoint_id, b_endpoint_id) = if local < peer {
        (local, peer)
    } else {
        (peer, local)
    };
    // 已有同端点连线（uq_cable_links_endpoint_pair）时容忍重复接受
    sqlx::query(
        "INSERT INTO cable_links (a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id, link_type)
         VALUES ('device_interface', $1, 'device_interface', $2, 'ethernet')
         ON CONFLICT (a_endpoint_type, a_endpoint_id, b_endpoint_type, b_endpoint_id) DO NOTHING",
    )
    .bind(a_endpoint_id)
    .bind(b_endpoint_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "UPDATE topology_link_candidates SET status = 'accepted', updated_at = NOW() WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(ok_json(
        json!({ "id": id, "status": "accepted" }),
        "server.visualization.candidate_accepted",
    ))
}

/// POST /api/resources/topology/link-candidates/{id}/reject：pending 候选
/// 标记拒绝（不再出现在待处理面板；证据保留）。
pub async fn reject_link_candidate(
    pool: &PgPool,
    id: Uuid,
) -> Result<Response, VisualizationError> {
    let updated = sqlx::query(
        "UPDATE topology_link_candidates SET status = 'rejected', updated_at = NOW()
          WHERE id = $1 AND status = 'pending'",
    )
    .bind(id)
    .execute(pool)
    .await?
    .rows_affected();

    if updated == 0 {
        return Err(foims_common::AppError::NotFound(msg(
            "server.visualization.candidate_not_found",
        )));
    }

    Ok(ok_json(
        json!({ "id": id, "status": "rejected" }),
        "server.visualization.candidate_rejected",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 固定 UUID 便于断言（末字节承载序号，字符串形式为 ...00NN）
    fn uuid(n: u8) -> Uuid {
        let mut bytes = [0u8; 16];
        bytes[15] = n;
        Uuid::from_bytes(bytes)
    }

    #[test]
    fn 物理端点规范化_反向提交随设备交换端口() {
        let device_a = uuid(1);
        let device_b = uuid(2);
        let port_a = uuid(0xa1);
        let port_b = uuid(0xb2);

        let forward = normalize_physical_endpoints(device_a, Some(port_a), device_b, Some(port_b));
        let reverse = normalize_physical_endpoints(device_b, Some(port_b), device_a, Some(port_a));

        assert_eq!(forward, reverse);
        assert_eq!(
            forward,
            [(device_a, Some(port_a)), (device_b, Some(port_b))]
        );
    }

    #[test]
    fn 物理端点规范化_保留空端口并区分不同端口组合() {
        let device_a = uuid(1);
        let device_b = uuid(2);
        let port_a = uuid(0xa1);
        let port_b = uuid(0xb2);

        let null_forward = normalize_physical_endpoints(device_a, None, device_b, Some(port_b));
        let null_reverse = normalize_physical_endpoints(device_b, Some(port_b), device_a, None);
        assert_eq!(null_forward, null_reverse);

        let other_ports =
            normalize_physical_endpoints(device_a, Some(port_b), device_b, Some(port_a));
        assert_ne!(
            null_forward, other_ports,
            "None 与具体端口不能视为同一端点组合"
        );

        let both_null = normalize_physical_endpoints(device_a, None, device_b, None);
        assert_ne!(both_null, null_forward);
    }

    fn iface(id: Uuid, device: Uuid, name: &str, mac: Option<&str>) -> IfaceRow {
        IfaceRow {
            id,
            device_id: device,
            name: name.to_string(),
            if_name: None,
            mac_address: mac.map(str::to_string),
        }
    }

    fn device(id: Uuid, name: &str, hostname: Option<&str>) -> DeviceRow {
        DeviceRow {
            id,
            name: name.to_string(),
            hostname: hostname.map(str::to_string),
        }
    }

    fn lldp(
        device: Uuid,
        local_port: &str,
        chassis: Option<&str>,
        port_id: Option<&str>,
    ) -> LldpObsRow {
        LldpObsRow {
            device_id: device,
            local_port: local_port.to_string(),
            chassis_id: chassis.map(str::to_string),
            port_id: port_id.map(str::to_string),
        }
    }

    fn cdp(
        device: Uuid,
        local_port: &str,
        neighbor: Option<&str>,
        port: Option<&str>,
    ) -> CdpObsRow {
        CdpObsRow {
            device_id: device,
            local_port: local_port.to_string(),
            neighbor_device: neighbor.map(str::to_string),
            neighbor_port: port.map(str::to_string),
        }
    }

    fn fixture() -> (Uuid, Uuid, Vec<IfaceRow>, Vec<DeviceRow>) {
        let dev_a = uuid(1);
        let dev_b = uuid(2);
        let ifaces = vec![
            iface(uuid(0xa1), dev_a, "GE1/0/1", Some("AA:AA:AA:00:00:01")),
            iface(uuid(0xa2), dev_a, "GE1/0/2", Some("AA:AA:AA:00:00:02")),
            iface(uuid(0xb1), dev_b, "GE1/0/1", Some("BB:BB:BB:00:00:01")),
            iface(uuid(0xb2), dev_b, "GE1/0/2", Some("BB:BB:BB:00:00:02")),
        ];
        let devices = vec![
            device(dev_a, "sw-a", Some("sw-a.corp")),
            device(dev_b, "sw-b", Some("sw-b.corp")),
        ];
        (dev_a, dev_b, ifaces, devices)
    }

    #[test]
    fn 候选_lldp_双向命中为_high() {
        let (dev_a, dev_b, ifaces, devices) = fixture();
        let lldp = vec![
            lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
            lldp(dev_b, "GE1/0/2", Some("AA:AA:AA:00:00:01"), Some("GE1/0/1")),
        ];
        let drafts = generate_link_candidates(&lldp, &[], &ifaces, &devices);
        assert_eq!(drafts.len(), 2, "双向互指各产生一条候选");
        let a_side = drafts.iter().find(|d| d.device_id == dev_a).unwrap();
        assert_eq!(a_side.confidence, "high");
        assert_eq!(a_side.local_interface_id, Some(uuid(0xa1)));
        assert_eq!(a_side.peer_device_id, Some(dev_b));
        assert_eq!(a_side.peer_port_id, Some("GE1/0/2".to_string()));
    }

    #[test]
    fn 候选_lldp_单侧为_medium_对端不可解析为_low() {
        let (dev_a, dev_b, ifaces, devices) = fixture();
        // 单侧：仅 A 指向 B
        let drafts = generate_link_candidates(
            &[lldp(
                dev_a,
                "GE1/0/1",
                Some("BB:BB:BB:00:00:01"),
                Some("GE1/0/2"),
            )],
            &[],
            &ifaces,
            &devices,
        );
        assert_eq!(drafts[0].confidence, "medium");

        // 对端 chassis 非 MAC（如系统名）→ low，peer_device_id 为 None
        let drafts = generate_link_candidates(
            &[lldp(dev_a, "GE1/0/1", Some("core-sw-01"), Some("GE1/0/2"))],
            &[],
            &ifaces,
            &devices,
        );
        assert_eq!(drafts[0].confidence, "low");
        assert_eq!(drafts[0].peer_device_id, None);
        let _ = dev_b;
    }

    #[test]
    fn 候选_cdp_按设备名与主机名解析对端() {
        let (dev_a, dev_b, ifaces, devices) = fixture();
        let drafts = generate_link_candidates(
            &[],
            &[cdp(dev_a, "GE1/0/2", Some("sw-b"), Some("GE1/0/2"))],
            &ifaces,
            &devices,
        );
        assert_eq!(drafts[0].confidence, "medium");
        assert_eq!(drafts[0].peer_device_id, Some(dev_b));

        let drafts = generate_link_candidates(
            &[],
            &[cdp(dev_a, "GE1/0/2", Some("sw-b.corp"), None)],
            &ifaces,
            &devices,
        );
        assert_eq!(drafts[0].peer_device_id, Some(dev_b), "主机名也应命中");

        let drafts = generate_link_candidates(
            &[],
            &[cdp(dev_a, "GE1/0/2", Some("unknown-box"), None)],
            &ifaces,
            &devices,
        );
        assert_eq!(drafts[0].confidence, "low");
    }

    #[test]
    fn 候选_同键保留一条_不同chassis各自成键() {
        let (dev_a, _dev_b, ifaces, devices) = fixture();
        // 完全相同键的重复观测只保留一条草稿
        let rows = vec![
            lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
            lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
        ];
        let drafts = generate_link_candidates(&rows, &[], &ifaces, &devices);
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].confidence, "medium");

        // 连接键含对端 chassis：同端口不同 chassis 是不同候选（共享介质
        // 场景下各自成立），不做跨 chassis 合并
        let rows = vec![
            lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
            lldp(dev_a, "GE1/0/1", Some("non-mac-chassis"), Some("GE1/0/2")),
        ];
        let drafts = generate_link_candidates(&rows, &[], &ifaces, &devices);
        assert_eq!(drafts.len(), 2);
    }

    #[test]
    fn 拓扑节点条目_序列化键名与往返() {
        let item = TopologyNodeItem {
            device_id: uuid(1),
            x: 10,
            y: 20,
            width: 200,
            height: 100,
        };
        let json = serde_json::to_string(&item).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        assert_eq!(
            json,
            r#"{"device_id":"00000000-0000-0000-0000-000000000001","x":10,"y":20,"width":200,"height":100}"#
        );
        let back: TopologyNodeItem =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(back.device_id, item.device_id);
        assert_eq!(
            (back.x, back.y, back.width, back.height),
            (10, 20, 200, 100)
        );
    }

    #[test]
    fn 拓扑节点保存请求_空列表与多节点反序列化() {
        let req: TopologyNodesRequest = serde_json::from_str(r#"{"nodes": []}"#)
            .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert!(req.nodes.is_empty());

        let req: TopologyNodesRequest = serde_json::from_str(
            r#"{"nodes": [
                {"device_id": "00000000-0000-0000-0000-000000000001", "x": 0, "y": 0, "width": 1, "height": 1},
                {"device_id": "00000000-0000-0000-0000-000000000002", "x": 5, "y": 6, "width": 7, "height": 8}
            ]}"#,
        )
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(req.nodes.len(), 2);
        assert_eq!(req.nodes[1].device_id, uuid(2));
        assert_eq!((req.nodes[1].x, req.nodes[1].y), (5, 6));
    }

    /// 节点坐标校验：合法范围通过，负坐标/极值/非正尺寸拒绝
    #[test]
    fn 拓扑节点保存请求_坐标校验() {
        let node_json = |x: i32, y: i32, w: i32, h: i32| {
            format!(
                r#"{{"nodes": [{{"device_id": "00000000-0000-0000-0000-000000000001",
                     "x": {x}, "y": {y}, "width": {w}, "height": {h}}}]}}"#
            )
        };

        let ok: TopologyNodesRequest = serde_json::from_str(&node_json(0, 100000, 1, 10000))
            .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert!(ok.validate().is_ok(), "边界坐标应合法");

        for (x, y, w, h) in [
            (-1, 0, 200, 100),
            (0, 100001, 200, 100),
            (0, 0, 0, 100),
            (0, 0, 200, 10001),
        ] {
            let req: TopologyNodesRequest = serde_json::from_str(&node_json(x, y, w, h))
                .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
            assert!(req.validate().is_err(), "({x},{y},{w},{h}) 应被拒绝");
        }
    }

    #[test]
    fn 连线请求_缺省connection_type为none() {
        let req: TopologyConnectionRequest = serde_json::from_str(
            r#"{"source_device_id": "00000000-0000-0000-0000-000000000001",
                "target_device_id": "00000000-0000-0000-0000-000000000002"}"#,
        )
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(
            req.connection_type, None,
            "未提供时为 None，由处理函数默认 physical"
        );
        assert!(req.label.is_none());
        assert!(req.source_port_ids.is_none());
        assert!(req.target_port_ids.is_none());
    }

    #[test]
    fn 连线请求_逻辑连线全字段反序列化() {
        let req: TopologyConnectionRequest = serde_json::from_str(
            r#"{"connection_type": "logical",
                "source_device_id": "00000000-0000-0000-0000-000000000001",
                "target_device_id": "00000000-0000-0000-0000-000000000002",
                "label": "聚合链路",
                "source_port_ids": ["00000000-0000-0000-0000-00000000000a"],
                "target_port_ids": ["00000000-0000-0000-0000-00000000000b"]}"#,
        )
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(req.connection_type.as_deref(), Some("logical"));
        assert_eq!(req.label.as_deref(), Some("聚合链路"));
        assert_eq!(req.source_port_ids.as_deref(), Some(&[uuid(0xa)][..]));
        assert_eq!(req.target_port_ids.as_deref(), Some(&[uuid(0xb)][..]));
    }

    /// 派生连线视图的序列化：合成 id、hops/cables/members 空数组也应出现
    #[test]
    fn 连线视图序列化_包含全部键() {
        let view = TopologyConnectionView {
            id: "cable:abc".to_string(),
            connection_type: "physical".to_string(),
            derived: true,
            source_device_id: uuid(1),
            target_device_id: uuid(2),
            source_device_name: Some("sw1".to_string()),
            target_device_name: Some("sw2".to_string()),
            source_port_id: Some(uuid(3)),
            target_port_id: Some(uuid(4)),
            source_port_label: Some("G1".to_string()),
            target_port_label: Some("G2".to_string()),
            label: None,
            auto_discovered: true,
            hops: vec![TopologyHop {
                node_type: "net_outlet".to_string(),
                node_id: uuid(5),
                node_label: Some("A1".to_string()),
            }],
            cables: vec![TopologyCableSegment {
                cable_id: uuid(6),
                cable_label: Some("C1".to_string()),
            }],
            source_members: Vec::new(),
            target_members: Vec::new(),
        };
        let json = serde_json::to_string(&view).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        for key in [
            "\"id\":\"cable:abc\"",
            "\"connection_type\":\"physical\"",
            "\"derived\":true",
            "\"auto_discovered\":true",
            "\"hops\":[",
            "\"cables\":[",
            "\"source_members\":[]",
            "\"target_members\":[]",
            "\"node_type\":\"net_outlet\"",
        ] {
            assert!(json.contains(key), "应包含 {key}，实际: {json}");
        }
        // 往返保持字段
        let back: TopologyConnectionView =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(back.id, "cable:abc");
        assert!(back.derived);
        assert_eq!(back.hops.len(), 1);
        assert_eq!(back.hops[0].node_type, "net_outlet");
        assert_eq!(back.cables.len(), 1);
        assert_eq!(back.cables[0].cable_label.as_deref(), Some("C1"));
    }

    #[test]
    fn 连线视图_成员端口序列化() {
        let view = TopologyConnectionView {
            id: "00000000-0000-0000-0000-00000000000f".to_string(),
            connection_type: "logical".to_string(),
            derived: false,
            source_device_id: uuid(1),
            target_device_id: uuid(2),
            source_device_name: None,
            target_device_name: None,
            source_port_id: None,
            target_port_id: None,
            source_port_label: None,
            target_port_label: None,
            label: None,
            auto_discovered: false,
            hops: Vec::new(),
            cables: Vec::new(),
            source_members: vec![TopologyMemberPort {
                port_id: uuid(0xa),
                port_number: Some("G1".to_string()),
            }],
            target_members: vec![TopologyMemberPort {
                port_id: uuid(0xb),
                port_number: None,
            }],
        };
        let json = serde_json::to_string(&view).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        assert!(json.contains(r#""port_number":"G1""#), "序列化输出: {json}");
        assert!(
            json.contains(r#""port_number":null"#),
            "None 端口号序列化为 null: {json}"
        );
        let back: TopologyConnectionView =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(back.source_members.len(), 1);
        assert_eq!(back.source_members[0].port_id, uuid(0xa));
        assert_eq!(back.target_members[0].port_number, None);
    }

    #[test]
    fn 自动发现结果_序列化() {
        let result = AutoDiscoverResult {
            added_nodes: 3,
            discovered_connections: 5,
        };
        let json = serde_json::to_string(&result).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        assert_eq!(json, r#"{"added_nodes":3,"discovered_connections":5}"#);
    }

    #[test]
    fn 拓扑节点带设备信息_可选字段序列化为null() {
        let node = TopologyNodeWithDevice {
            id: uuid(1),
            device_id: uuid(2),
            x: 0,
            y: 0,
            width: 200,
            height: 100,
            device_name: Some("core-sw".to_string()),
            device_type: None,
            brand: None,
            model: None,
            seller: None,
            snmp_version: None,
            snmp_port: None,
            workstation_name: None,
            room_id: uuid(3),
            room_name: "机房".to_string(),
            org_id: uuid(4),
            org_name: "总部".to_string(),
            cabinet_id: None,
            cabinet_name: None,
            ip_address: None,
        };
        let json = serde_json::to_string(&node).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        assert!(
            json.contains(r#""device_name":"core-sw""#),
            "序列化输出: {json}"
        );
        assert!(json.contains(r#""device_type":null"#), "序列化输出: {json}");
        assert!(json.contains(r#""ip_address":null"#), "序列化输出: {json}");
    }
}
