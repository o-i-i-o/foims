//! 房间读模型与按 id 查询构建器：列表与详情共用。

use chrono::Utc;
use uuid::Uuid;

/// 房间读模型：`Room` 实体 + 联查的组织名。
///
/// 房间组织为非空外键（RESTRICT），故联表用 INNER JOIN，查询结果恒有组织名。
#[derive(sqlx::FromRow)]
pub(super) struct RoomRecord {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) room_type: String,
    pub(super) org_id: Uuid,
    pub(super) total_power_watts: Option<i32>,
    pub(super) description: Option<String>,
    pub(super) org_name: String,
    pub(super) created_at: chrono::DateTime<Utc>,
    pub(super) updated_at: chrono::DateTime<Utc>,
}

/// 房间读模型查询（列表与单条共用）：实体列 + 组织名。
pub(super) const ROOM_RECORD_SELECT: &str = "SELECT r.id, r.name, r.room_type, r.org_id, \
     r.total_power_watts, r.description, \
     r.created_at::TIMESTAMPTZ, r.updated_at::TIMESTAMPTZ, \
     o.name AS org_name \
     FROM rooms r \
     JOIN organizations o ON r.org_id = o.id";

/// 按 id 取单个房间读模型（id 经 QueryBuilder 绑定，不拼接到 SQL 文本）。
pub(super) fn room_by_id_query(room_id: Uuid) -> sqlx::QueryBuilder<sqlx::Postgres> {
    let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new(ROOM_RECORD_SELECT);
    builder.push(" WHERE r.id = ");
    builder.push_bind(room_id);
    builder
}
