//! 房间删除预检：关联资源依赖树（机柜→机位/设备、工位→设备、信息点、
//! 直挂设备），与 delete_room 的拦截口径一致但区分归属层级。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use foims_common::dependencies::{DEPENDENCY_ITEM_LIMIT, DependencyItem, DependencyNode};
use foims_common::{AppError, DbProvider, msg};
use sqlx::Row;
use uuid::Uuid;

/// GET /api/resources/rooms/{id}/dependencies：删除房间前的关联资源预检
/// （房间不存在 404；返回空数组表示无关联资源，可直接删除）。
///
/// 设备按归属层级拆分展示：机柜/工位明细内含各自占用设备计数，
/// 顶层 device 节点仅统计不经机位/工位直接挂载的设备，
/// 避免同一台设备在多个节点重复计数。
pub async fn get_room_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let room_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM rooms WHERE id = $1)")
        .bind(id)
        .fetch_one(&conn)
        .await?;
    if !room_exists {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    }

    // 机柜：总数 + 名称抽样，机柜明细附机位数与占用设备数
    let cabinet_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets WHERE room_id = $1")
        .bind(id)
        .fetch_one(&conn)
        .await?;
    let cabinets: Vec<DependencyItem> = sqlx::query(
        "SELECT c.name, \
         (SELECT COUNT(*) FROM positions p WHERE p.cabinet_id = c.id) AS position_count, \
         (SELECT COUNT(*) FROM devices d JOIN positions p ON d.position_id = p.id \
          WHERE p.cabinet_id = c.id) AS device_count \
         FROM cabinets c WHERE c.room_id = $1 ORDER BY c.name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![
            DependencyNode {
                kind: "cabinet_position".to_string(),
                count: row.get("position_count"),
                items: Vec::new(),
            },
            DependencyNode {
                kind: "device".to_string(),
                count: row.get("device_count"),
                items: Vec::new(),
            },
        ],
    })
    .collect();

    // 工位：总数 + 名称抽样，工位明细附占用设备数
    let workstation_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM workstations WHERE room_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let workstations: Vec<DependencyItem> = sqlx::query(
        "SELECT w.name, \
         (SELECT COUNT(*) FROM devices d WHERE d.workstation_id = w.id) AS device_count \
         FROM workstations w WHERE w.room_id = $1 ORDER BY w.name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![DependencyNode {
            kind: "device".to_string(),
            count: row.get("device_count"),
            items: Vec::new(),
        }],
    })
    .collect();

    // 信息点：总数 + 名称抽样
    let net_outlet_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM net_outlets WHERE room_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let net_outlets: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM net_outlets WHERE room_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    // 直挂设备：不经机位/工位、直接归属房间的设备
    let device_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM devices \
         WHERE room_id = $1 AND position_id IS NULL AND workstation_id IS NULL",
    )
    .bind(id)
    .fetch_one(&conn)
    .await?;
    let devices: Vec<DependencyItem> = sqlx::query(
        "SELECT name FROM devices \
         WHERE room_id = $1 AND position_id IS NULL AND workstation_id IS NULL \
         ORDER BY name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: Vec::new(),
    })
    .collect();

    let nodes: Vec<DependencyNode> = vec![
        DependencyNode {
            kind: "cabinet".to_string(),
            count: cabinet_count,
            items: cabinets,
        },
        DependencyNode {
            kind: "workstation".to_string(),
            count: workstation_count,
            items: workstations,
        },
        DependencyNode {
            kind: "net_outlet".to_string(),
            count: net_outlet_count,
            items: net_outlets,
        },
        DependencyNode {
            kind: "device".to_string(),
            count: device_count,
            items: devices,
        },
    ]
    .into_iter()
    .filter(|node| node.count > 0)
    .collect();

    Ok(foims_common::ok_json(
        nodes,
        "server.dependencies.retrieved",
    ))
}
