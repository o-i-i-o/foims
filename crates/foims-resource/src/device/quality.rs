//! 设备以太网链路质量查询（EtherLike-MIB 采集在 foims-snmp::
//! collect::topology::etherlike，落库由趋势轮询路径 snmp_poll 维护，
//! 本模块仅提供读库 handler；无手动同步路由——质量快照随轮询自动更新）。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::DbProvider;
use foims_common::{AppError, msg};
use foims_models::DeviceInterfaceQuality;

/// GET /api/resources/devices/{id}/interface-quality：读库返回链路质量快照
/// （按接口名排序，联查端口台账补 if_name；设备不存在 404）。
pub async fn get_device_interface_quality<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(device_id)
        .fetch_one(&conn)
        .await?;

    if !exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let rows: Vec<DeviceInterfaceQuality> = sqlx::query_as::<_, DeviceInterfaceQuality>(
        r"SELECT q.*, di.name AS if_name
            FROM device_interface_quality q
            LEFT JOIN device_interfaces di
                   ON di.device_id = q.device_id AND di.if_index = q.if_index
           WHERE q.device_id = $1
           ORDER BY q.if_index",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    Ok(foims_common::ok_json(rows, "server.device.quality.fetched"))
}
