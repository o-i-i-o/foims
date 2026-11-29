//! 子资源名称唯一性预检：信息点全局唯一，工位/机柜同房间内唯一。

use foims_common::AppError;
use uuid::Uuid;

/// 信息点名称唯一性预检（全局范围、不限房间；冲突返回 409）。
pub(super) async fn validate_net_outlet_name(
    conn: &mut sqlx::PgConnection,
    name: &str,
    exclude_id: Option<Uuid>,
) -> Result<(), AppError> {
    crate::helpers::ensure_unique_name(
        conn,
        "net_outlets",
        None,
        None,
        name,
        exclude_id,
        "server.net_outlet.name_exists",
    )
    .await
}

/// 工位名称唯一性预检（同房间内唯一；冲突返回 409）。
pub(super) async fn validate_workstation_name(
    conn: &mut sqlx::PgConnection,
    name: &str,
    room_id: Uuid,
    exclude_id: Option<Uuid>,
) -> Result<(), AppError> {
    crate::helpers::ensure_unique_name(
        conn,
        "workstations",
        Some("room_id"),
        Some(room_id),
        name,
        exclude_id,
        "server.workstation.name_exists",
    )
    .await
}

/// 机柜名称唯一性预检（同房间内唯一，与独立创建路径的 UNIQUE(room_id, name) 同口径；冲突返回 409）。
pub(super) async fn validate_cabinet_name(
    conn: &mut sqlx::PgConnection,
    name: &str,
    room_id: Uuid,
    exclude_id: Option<Uuid>,
) -> Result<(), AppError> {
    crate::helpers::ensure_unique_name(
        conn,
        "cabinets",
        Some("room_id"),
        Some(room_id),
        name,
        exclude_id,
        "server.cabinet.name_exists",
    )
    .await
}
