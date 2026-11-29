//! 房间详情与编辑回显：并行取回网段、工位/机柜/信息点子项与功率摘要。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use foims_common::AppError;
use foims_common::DbProvider;
use foims_common::msg;
use foims_models::{CabinetBrief, NetOutletBrief, NetworkInfo, RoomWithNetworks, WorkstationBrief};
use sqlx::Row;
use uuid::Uuid;

use super::record::room_by_id_query;

/// GET /api/resources/rooms/{id}/brief：房间编辑回显专用轻量端点，房间不存在 404。
///
/// 完整详情接口的组装视图查询较多，而编辑弹窗需要
/// name/room_type/org_id/description/networks 以及工位/机柜/信息点子项，
/// 此处在一次并行查询内取齐，避免编辑保存时空列表同步误删既有子项。
pub async fn get_room_brief<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();
    // QueryAs 借用 QueryBuilder 的内部 SQL 缓冲，builder 必须活到并行任务结束
    let mut room_builder = room_by_id_query(id);
    let room_query = room_builder
        .build_query_as::<super::record::RoomRecord>()
        .persistent(false);
    let (room, room_networks, ws_rows, cab_rows, no_rows) = tokio::join!(
        room_query.fetch_optional(&conn),
        sqlx::query_as::<_, NetworkInfo>(
            r"SELECT n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text as ipv4_cidr, n.ipv6_cidr::text as ipv6_cidr
               FROM room_networks rn
               JOIN network_cidrs n ON rn.subnet_id = n.id
               JOIN network_regions nr ON n.network_region_id = nr.id
               WHERE rn.room_id = $1",
        )
        .bind(id)
        .fetch_all(&conn),
        // 工位/机柜/信息点按房型由前端过滤展示，这里统一取全量保证"其他"房型两类子项齐全
        sqlx::query(
            "SELECT w.id, w.name, e.name AS manager_name, w.manager_employee_id FROM workstations w \
             LEFT JOIN employees e ON w.manager_employee_id = e.id \
             WHERE w.room_id = $1 ORDER BY w.name",
        )
        .bind(id)
        .fetch_all(&conn),
        sqlx::query("SELECT id, name, capacity FROM cabinets WHERE room_id = $1 ORDER BY name")
            .bind(id)
            .fetch_all(&conn),
        sqlx::query("SELECT id, name FROM net_outlets WHERE room_id = $1 ORDER BY name")
            .bind(id)
            .fetch_all(&conn)
    );

    let room = room?.ok_or_else(|| AppError::NotFound(msg("server.room.not_found")))?;
    let room_networks = room_networks?;

    let workstations: Vec<WorkstationBrief> = ws_rows?
        .iter()
        .map(|r| WorkstationBrief {
            id: r.get("id"),
            name: r.get("name"),
            manager_name: r.get("manager_name"),
            manager_employee_id: r.get("manager_employee_id"),
        })
        .collect();
    let cabinets: Vec<CabinetBrief> = cab_rows?
        .iter()
        .map(|r| CabinetBrief {
            id: r.get("id"),
            name: r.get("name"),
            capacity: r.get("capacity"),
        })
        .collect();
    let net_outlets: Vec<NetOutletBrief> = no_rows?
        .iter()
        .map(|r| NetOutletBrief {
            id: r.get("id"),
            name: r.get("name"),
        })
        .collect();

    Ok(foims_common::ok_json(
        serde_json::json!({
            "id": room.id,
            "name": room.name,
            "room_type": room.room_type,
            "org_id": room.org_id,
            "org_name": room.org_name,
            "total_power_watts": room.total_power_watts,
            "description": room.description,
            "networks": room_networks,
            "workstations": workstations,
            "cabinets": cabinets,
            "net_outlets": net_outlets,
        }),
        "server.room.fetched",
    ))
}

/// GET /api/resources/rooms/{id}：获取房间详情（组装视图：网段、工位/机柜/信息点子项与功率摘要并行取回；
/// 房间不存在 404）。
pub async fn get_room<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let room = room_by_id_query(id)
        .build_query_as::<super::record::RoomRecord>()
        .persistent(false)
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.room.not_found")))?;

    // 以下查询相互独立，并行执行避免串行等待
    let conn = state.pool()?.get_conn();
    // 办公类（含"其他"）携带工位、机房类（含"其他"）携带机柜，
    // 与 helpers::room_allows_workstation / room_allows_cabinet 同一判定
    let is_office = crate::helpers::room_allows_workstation(&room.room_type);
    let is_dc = crate::helpers::room_allows_cabinet(&room.room_type);

    let (room_networks, workstation_count, ws_rows, cab_rows, no_rows, allocated_power) =
        tokio::join!(
            sqlx::query_as::<_, NetworkInfo>(
                r"SELECT n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text as ipv4_cidr, n.ipv6_cidr::text as ipv6_cidr
                   FROM room_networks rn
                   JOIN network_cidrs n ON rn.subnet_id = n.id
                   JOIN network_regions nr ON n.network_region_id = nr.id
                   WHERE rn.room_id = $1",
            )
            .bind(room.id)
            .fetch_all(&conn),
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM workstations WHERE room_id = $1")
                .bind(room.id)
                .fetch_one(&conn),
            async {
                if is_office {
                    sqlx::query(
                        "SELECT w.id, w.name, e.name AS manager_name, w.manager_employee_id FROM workstations w LEFT JOIN employees e ON w.manager_employee_id = e.id WHERE w.room_id = $1 ORDER BY w.name",
                    )
                    .bind(room.id)
                    .fetch_all(&conn)
                    .await
                    .map_err(AppError::from)
                } else {
                    Ok(Vec::new())
                }
            },
            async {
                if is_dc {
                    sqlx::query(
                        "SELECT id, name, capacity FROM cabinets WHERE room_id = $1 ORDER BY name",
                    )
                    .bind(room.id)
                    .fetch_all(&conn)
                    .await
                    .map_err(AppError::from)
                } else {
                    Ok(Vec::new())
                }
            },
            sqlx::query("SELECT id, name FROM net_outlets WHERE room_id = $1 ORDER BY name")
                .bind(room.id)
                .fetch_all(&conn),
            // 已分配功率：房间归属设备的功耗求和（SUM 忽略 NULL，无设备返回 0）
            sqlx::query_scalar::<_, i64>(
                "SELECT COALESCE(SUM(power_watts), 0) FROM devices WHERE room_id = $1",
            )
            .bind(room.id)
            .fetch_one(&conn)
        );

    let workstation_count = workstation_count?;
    let allocated_power = allocated_power?;

    let workstations = if is_office {
        Some(
            ws_rows?
                .iter()
                .map(|r| WorkstationBrief {
                    id: r.get("id"),
                    name: r.get("name"),
                    manager_name: r.get("manager_name"),
                    manager_employee_id: r.get("manager_employee_id"),
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    let cabinets = if is_dc {
        Some(
            cab_rows?
                .iter()
                .map(|r| CabinetBrief {
                    id: r.get("id"),
                    name: r.get("name"),
                    capacity: r.get("capacity"),
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    let net_outlets: Vec<NetOutletBrief> = no_rows?
        .iter()
        .map(|r| NetOutletBrief {
            id: r.get("id"),
            name: r.get("name"),
        })
        .collect();

    let room_with_networks = RoomWithNetworks {
        id: room.id,
        name: room.name,
        room_type: room.room_type,
        org_id: room.org_id,
        org_name: room.org_name,
        total_power_watts: room.total_power_watts,
        allocated_power_watts: allocated_power,
        description: room.description,
        networks: room_networks?,
        workstation_count,
        workstations,
        cabinets,
        net_outlets,
        created_at: room.created_at,
        updated_at: room.updated_at,
    };

    Ok(foims_common::ok_json(
        room_with_networks,
        "server.room.fetched",
    ))
}
