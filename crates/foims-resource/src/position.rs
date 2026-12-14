//! 机柜机位（positions）资源：U 位区间 CRUD 与占用设备的 IP 明细，
//! 供前端机位台账、机柜可视化与设备上架使用。
//!
//! 机位是机柜内的 U 位区间，可被设备占用并绑定 IP。列表过滤使用
//! sqlx `QueryBuilder` 动态拼接（关键字经 `escape_like` 转义、排序走
//! 白名单），行映射统一为 `query_as` + `FromRow` 强类型结构。

mod create;
mod delete;
mod detail;
mod list;
mod locks;
mod update;

pub use create::create_cabinet_position;
pub use delete::delete_cabinet_position;
pub use detail::get_cabinet_position;
pub(crate) use detail::{fetch_position_base, fetch_position_ips};
pub use list::get_positions;
pub(crate) use locks::*;
pub use locks::{lock_device_space_parents, lock_position_for_device};
pub use update::update_cabinet_position;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use sqlx::{PgExecutor, Postgres, QueryBuilder};
use uuid::Uuid;
use validator::Validate;

use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, msg};
use foims_models::{
    CabinetPosition, CabinetPositionCreate, CabinetPositionUpdate, CabinetPositionWithDetails,
    IpDetail,
};

use crate::helpers::PowerScope;

/// 批量复核机柜最终容量，供 CSV 全部写入后使用。返回首个越界机柜，
/// 不依据 CSV 中单行的旧容量或中间 U 值提前拒绝。
pub async fn validate_cabinets_positions_capacity(
    conn: &mut sqlx::PgConnection,
    cabinet_ids: &[Uuid],
) -> Result<(), AppError> {
    if cabinet_ids.is_empty() {
        return Ok(());
    }
    let exceeded: Option<(Uuid, i32, i32)> = sqlx::query_as(
        "SELECT c.id, c.capacity, MAX(p.end_u)::int AS max_end_u \
           FROM cabinets c JOIN positions p ON p.cabinet_id = c.id \
          WHERE c.id = ANY($1) \
          GROUP BY c.id, c.capacity \
         HAVING MAX(p.end_u) > c.capacity \
          LIMIT 1",
    )
    .bind(cabinet_ids)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((_, capacity, max_end_u)) = exceeded {
        tracing::warn!(capacity, max_end_u, "机柜最终容量低于机位结束 U");
        return Err(AppError::Validation(
            msg("server.position.u_exceeds_capacity")
                .with("capacity", capacity)
                .with("end_u", max_end_u),
        ));
    }
    Ok(())
}
