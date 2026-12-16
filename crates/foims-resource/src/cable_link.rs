//! 物理链路（cable_link）资源管理。
//!
//! 链路连接两个端点（设备端口/网络接口/信息点/配线架端口），端点按
//! `(类型, id)` 规范序存储以保证 A/B 双向查询去重。列表查询使用
//! sqlx `QueryBuilder` 动态拼接过滤条件，全部用户输入经 `push_bind`
//! 参数绑定，排序字段走白名单。

mod create;
mod delete;
mod list;
mod locking;
mod path;
#[cfg(test)]
mod tests;
mod update;

pub use create::create_cable_link;
pub use delete::delete_cable_link;
pub use list::get_cable_links;
pub(crate) use locking::*;
pub use path::{CablePathQuery, get_cable_path};
pub use update::update_cable_link;

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use foims_common::msg;
use sqlx::{PgExecutor, Postgres, QueryBuilder, Row};
use uuid::Uuid;
use validator::Validate;

use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{CableLinkCreate, CableLinkUpdate, CableLinkWithDetails, CablePathNode};

/// 合法的端点资源类型。
/// 合法端点类型，与 cable_links 的 a/b_endpoint_type DB CHECK 同集。
const VALID_ENDPOINT_TYPES: [&str; 3] = ["net_outlet", "device_interface", "patch_panel"];
/// 合法链路介质，与 cable_links.link_type 的 DB CHECK 同集（列缺省 ethernet）。
const VALID_LINK_TYPES: [&str; 3] = ["ethernet", "fiber", "console"];
/// `cable_links_with_details` 视图与 `CableLinkWithDetails` 映射对应的列清单。
const CABLE_LINK_COLUMNS: &str = "cl.id, cl.a_endpoint_type, cl.a_endpoint_id, cl.a_endpoint_label, \
     cl.a_room_id, cl.a_cabinet_id, cl.a_device_id, \
     cl.b_endpoint_type, cl.b_endpoint_id, cl.b_endpoint_label, \
     cl.b_room_id, cl.b_cabinet_id, cl.b_device_id, \
     cl.link_type, cl.cable_label, cl.length_m, cl.tested, \
     cl.created_at::TIMESTAMPTZ, cl.updated_at::TIMESTAMPTZ";

/// 端点类型白名单校验，越界返回 400 并附有效取值列表。
fn validate_endpoint_type(endpoint_type: &str) -> Result<(), AppError> {
    if VALID_ENDPOINT_TYPES.contains(&endpoint_type) {
        Ok(())
    } else {
        Err(AppError::Validation(
            msg("server.cable_link.invalid_endpoint_type")
                .with("types", VALID_ENDPOINT_TYPES.join(", ")),
        ))
    }
}

/// 链路介质白名单校验，越界返回 400 并附有效取值列表。
fn validate_link_type(link_type: &str) -> Result<(), AppError> {
    if VALID_LINK_TYPES.contains(&link_type) {
        Ok(())
    } else {
        Err(AppError::Validation(
            msg("server.cable_link.invalid_link_type").with("types", VALID_LINK_TYPES.join(", ")),
        ))
    }
}

/// 将 A/B 端点按 `(类型字符串, id)` 升序排序，保证同一条链路唯一存储。
fn sort_endpoints(
    a_type: &str,
    a_id: Uuid,
    b_type: &str,
    b_id: Uuid,
) -> (String, Uuid, String, Uuid) {
    if a_type < b_type || (a_type == b_type && a_id < b_id) {
        (a_type.to_string(), a_id, b_type.to_string(), b_id)
    } else {
        (b_type.to_string(), b_id, a_type.to_string(), a_id)
    }
}

/// 追加列表过滤条件（端点 A/B 双向匹配 + 链路类型），供 COUNT 与数据查询共用。
fn push_link_filters(
    builder: &mut QueryBuilder<Postgres>,
    endpoint: Option<(&str, Uuid)>,
    link_type: Option<&str>,
) {
    let mut first = true;
    if let Some((endpoint_type, endpoint_id)) = endpoint {
        builder
            .push(" WHERE ((cl.a_endpoint_type = ")
            .push_bind(endpoint_type)
            .push(" AND cl.a_endpoint_id = ")
            .push_bind(endpoint_id)
            .push(") OR (cl.b_endpoint_type = ")
            .push_bind(endpoint_type)
            .push(" AND cl.b_endpoint_id = ")
            .push_bind(endpoint_id)
            .push("))");
        first = false;
    }
    if let Some(link_type) = link_type {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("cl.link_type = ")
            .push_bind(link_type);
    }
}

/// 按 id 从 `cable_links_with_details` 视图查询链路详情。
async fn fetch_link_by_id(
    executor: impl PgExecutor<'_>,
    id: Uuid,
) -> Result<Option<CableLinkWithDetails>, sqlx::Error> {
    // 列清单来自内部常量，id 经 push_bind 传参
    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "SELECT {CABLE_LINK_COLUMNS} FROM cable_links_with_details cl WHERE cl.id = "
    ));
    qb.push_bind(id);
    qb.build_query_as::<CableLinkWithDetails>()
        .fetch_optional(executor)
        .await
}

/// 校验两个 device_interface 端点不属于同一台设备。
///
/// 任意两台不同设备允许直连；同一设备的两个端口经物理线路互连
/// 会形成自环，应用层先行拦截（数据库触发器为 CSV 导入等旁路兜底）。
async fn ensure_interfaces_on_different_devices(
    tx: &mut sqlx::PgConnection,
    a_id: Uuid,
    b_id: Uuid,
) -> Result<(), AppError> {
    let same_device: bool = sqlx::query_scalar(
        r"SELECT EXISTS(
            SELECT 1 FROM device_interfaces a
            JOIN device_interfaces b ON a.device_id = b.device_id
            WHERE a.id = $1 AND b.id = $2)",
    )
    .bind(a_id)
    .bind(b_id)
    .fetch_one(tx)
    .await?;
    if same_device {
        return Err(AppError::Validation(msg(
            "server.cable_link.same_device_ports_forbidden",
        )));
    }
    Ok(())
}

/// 端点类型对应的物理表。表名只来自本白名单，禁止拼接外部输入。
fn endpoint_table(endpoint_type: &str) -> Result<&'static str, AppError> {
    match endpoint_type {
        "net_outlet" => Ok("net_outlets"),
        "device_interface" => Ok("device_interfaces"),
        "patch_panel" => Ok("patch_panels"),
        // validate_endpoint_type 已在入口拦截非法类型，此分支仅为白名单完备
        _ => Err(AppError::Validation(
            msg("server.cable_link.invalid_endpoint_type")
                .with("types", VALID_ENDPOINT_TYPES.join(", ")),
        )),
    }
}

/// 获取单条物理链路详情。
pub async fn get_cable_link<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let link = fetch_link_by_id(&state.pool()?.get_conn(), id)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.cable_link.not_found")))?;

    Ok(foims_common::ok_json(link, "server.cable_link.fetched"))
}
