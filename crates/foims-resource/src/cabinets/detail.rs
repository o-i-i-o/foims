use super::*;

/// GET /api/resources/cabinets/{id}：获取机柜详情（含机位与配线架清单、机位数与已分配功率摘要；
/// 机柜不存在返回 404）。
pub async fn get_cabinet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let cabinet = sqlx::query_as::<_, Cabinet>(
        "SELECT id, name, room_id, capacity, total_power_watts, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM cabinets WHERE id = $1"
    ).bind(id)
    .fetch_optional(&state.pool()?.get_conn()).await?
    .ok_or_else(|| AppError::NotFound(msg("server.cabinet.not_found")))?;

    let position_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
            .bind(cabinet.id)
            .fetch_one(&state.pool()?.get_conn())
            .await?;

    // 已分配功率：柜内经机位关联的设备功耗之和（SUM 忽略 NULL）
    let allocated_power: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = $1",
    )
    .bind(cabinet.id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let room_name: Option<String> = sqlx::query_scalar("SELECT name FROM rooms WHERE id = $1")
        .bind(cabinet.room_id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;

    let pos_rows = sqlx::query(
        "SELECT id, name, start_u, end_u, description FROM positions WHERE cabinet_id = $1 ORDER BY start_u, name",
    )
    .bind(cabinet.id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    let positions: Vec<PositionBrief> = pos_rows
        .iter()
        .map(|r| PositionBrief {
            id: r.get("id"),
            name: r.get("name"),
            start_u: r.get("start_u"),
            end_u: r.get("end_u"),
            description: r.get("description"),
        })
        .collect();

    let pp_rows =
        sqlx::query("SELECT id, name FROM patch_panels WHERE cabinet_id = $1 ORDER BY name")
            .bind(cabinet.id)
            .fetch_all(&state.pool()?.get_conn())
            .await?;
    let patch_panels: Vec<PatchPanelBrief> = pp_rows
        .iter()
        .map(|r| PatchPanelBrief {
            id: r.get("id"),
            name: r.get("name"),
        })
        .collect();

    let cabinet_with_networks = CabinetWithNetworks {
        id: cabinet.id,
        name: cabinet.name,
        room_id: cabinet.room_id,
        room_name,
        capacity: cabinet.capacity,
        total_power_watts: cabinet.total_power_watts,
        allocated_power_watts: allocated_power,
        position_count,
        positions: Some(positions),
        patch_panels: Some(patch_panels),
        description: cabinet.description,
        created_at: cabinet.created_at,
        updated_at: cabinet.updated_at,
    };

    Ok(foims_common::ok_json(
        cabinet_with_networks,
        "server.cabinet.fetched",
    ))
}
