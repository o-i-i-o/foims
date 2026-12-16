use super::*;

/// GET /api/resources/cabinets/{id}/networks：获取机柜所属房间绑定的网段列表（不分页；
/// 机柜不存在返回 404）。
pub async fn get_cabinet_networks<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing_cabinet = sqlx::query_scalar::<_, Uuid>("SELECT id FROM cabinets WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;

    if existing_cabinet.is_none() {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }

    let cabinet_networks = sqlx::query_as::<_, NetworkInfo>(
        r"SELECT n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text as ipv4_cidr, n.ipv6_cidr::text as ipv6_cidr 
           FROM rooms r 
           JOIN room_networks rn ON r.id = rn.room_id
           JOIN network_cidrs n ON rn.subnet_id = n.id 
           JOIN network_regions nr ON n.network_region_id = nr.id 
           WHERE r.id = (SELECT room_id FROM cabinets WHERE id = $1) 
           -- 房型口径与 sync_room_children 对齐：OTHER 房型的机柜同样参与机柜子网（R7）
           AND r.room_type IN ('DATA_CENTER', 'TELECOM_CLOSET', 'OTHER')",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        cabinet_networks,
        "server.cabinet.networks_fetched",
    ))
}
