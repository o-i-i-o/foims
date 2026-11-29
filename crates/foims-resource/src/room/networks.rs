//! 房间绑定网段查询。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use foims_common::AppError;
use foims_common::DbProvider;
use foims_common::msg;
use foims_models::NetworkInfo;
use uuid::Uuid;

/// GET /api/resources/rooms/{id}/networks：获取房间绑定的网段列表（不分页；房间不存在返回 404）。
pub async fn get_room_networks<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing_room = sqlx::query_scalar::<_, Uuid>("SELECT id FROM rooms WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;

    if existing_room.is_none() {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    }

    let room_networks = sqlx::query_as::<_, NetworkInfo>(
        r"SELECT n.id, n.name, nr.name as network_region, n.network_region_id, n.ipv4_cidr::text as ipv4_cidr, n.ipv6_cidr::text as ipv6_cidr
           FROM room_networks rn
           JOIN network_cidrs n ON rn.subnet_id = n.id
           JOIN network_regions nr ON n.network_region_id = nr.id
           WHERE rn.room_id = $1",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        room_networks,
        "server.room.networks_retrieved",
    ))
}
