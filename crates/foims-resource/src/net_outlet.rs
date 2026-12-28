//! 信息点（net_outlets）资源管理。

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::msg;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{NetOutlet, NetOutletCreate, NetOutletUpdate, NetOutletWithDetails};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

/// GET /api/resources/net-outlets：分页获取信息点（`search` 名称模糊匹配与
/// `room_id` 过滤，排序白名单 name/created_at；`room_id` 非法值显式 400，
/// 不静默忽略退化为全量列表）。
pub async fn get_net_outlets<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    let room_id = query.get("room_id").cloned();
    let sort_by = query
        .get("sort_by")
        .cloned()
        .unwrap_or_else(|| "name".to_string());
    let sort_order = query
        .get("sort_order")
        .cloned()
        .unwrap_or_else(|| "asc".to_string());

    let search_pattern = foims_common::net::escape_like(&search);
    let parsed_room_id = room_id
        .as_ref()
        .map(|id| {
            Uuid::parse_str(id)
                .map_err(|_| AppError::Validation(msg("server.net_outlet.room_id_invalid")))
        })
        .transpose()?;

    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY ap.name DESC, ap.id DESC",
        ("created_at", "desc") => "ORDER BY ap.created_at DESC, ap.id DESC",
        ("created_at", _) => "ORDER BY ap.created_at ASC, ap.id ASC",
        _ => "ORDER BY ap.name ASC, ap.id ASC",
    };

    let has_room_filter = parsed_room_id.is_some();
    let has_search = !search.is_empty();

    let mut count_qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT COUNT(*) FROM net_outlets_with_details ap WHERE 1=1",
    );
    if has_search {
        count_qb
            .push(" AND ap.name ILIKE ")
            .push_bind(&search_pattern);
    }
    if has_room_filter {
        count_qb
            .push(" AND ap.room_id = ")
            .push_bind(parsed_room_id);
    }
    let total: i64 = count_qb
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT ap.id, ap.name, ap.room_id, ap.room_name, \
         ap.created_at::TIMESTAMPTZ, ap.updated_at::TIMESTAMPTZ \
         FROM net_outlets_with_details ap WHERE 1=1",
    );
    if has_search {
        qb.push(" AND ap.name ILIKE ").push_bind(&search_pattern);
    }
    if has_room_filter {
        qb.push(" AND ap.room_id = ").push_bind(parsed_room_id);
    }
    // 排序段为白名单常量，经 push 拼接
    qb.push(" ").push(order_clause);
    qb.push(" LIMIT ").push_bind(page_size);
    qb.push(" OFFSET ").push_bind(offset);
    let net_outlets = qb
        .build_query_as::<NetOutletWithDetails>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(net_outlets, total, &pagination),
        "server.net_outlet.fetched",
    ))
}

/// POST /api/resources/net-outlets：创建信息点（先校验房间存在，否则 400；
/// 名称为全局唯一约束 `uq_net_outlets_name`，重名转 409）。
pub async fn create_net_outlet<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<NetOutletCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    sqlx::query_scalar::<_, Uuid>("SELECT id FROM rooms WHERE id = $1")
        .bind(req.room_id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.room.not_found")))?;

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO net_outlets (id, name, room_id, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(req.room_id)
    .bind(now)
    .bind(now)
    .execute(&state.pool()?.get_conn())
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.net_outlet.name_exists"));
        }
        AppError::from(e)
    })?;

    let net_outlet = NetOutlet {
        id,
        name: req.name.clone(),
        room_id: req.room_id,
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": net_outlet.name,
        "room_id": net_outlet.room_id
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "net_outlet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        net_outlet,
        "server.net_outlet.created",
    ))
}

/// GET /api/resources/net-outlets/{id}：读取单条信息点（走
/// `net_outlets_with_details` 视图回填房间名；不存在返回 404）。
pub async fn get_net_outlet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let net_outlet = sqlx::query_as::<_, NetOutletWithDetails>(
        "SELECT id, name, room_id, room_name, \
         created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ \
         FROM net_outlets_with_details WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.net_outlet.not_found")))?;

    Ok(foims_common::ok_json(
        net_outlet,
        "server.net_outlet.fetched",
    ))
}

/// PUT /api/resources/net-outlets/{id}：更新信息点（事务内先校验存在性，
/// 名称/房间缺省不修改；不存在 404、换绑到不存在的房间 400、重名 409）。
pub async fn update_net_outlet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<NetOutletUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM net_outlets WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.net_outlet.not_found")));
    }

    if let Some(room_id) = req.room_id {
        let room_exists: Option<Uuid> = sqlx::query_scalar("SELECT id FROM rooms WHERE id = $1")
            .bind(room_id)
            .fetch_optional(&mut *tx)
            .await?;
        if room_exists.is_none() {
            return Err(AppError::Validation(msg("server.room.not_found")));
        }
    }

    let now = Utc::now();

    sqlx::query(
        "UPDATE net_outlets \
         SET name = COALESCE($1, name), \
             room_id = COALESCE($2, room_id), \
             updated_at = $3 \
         WHERE id = $4",
    )
    .bind(&req.name)
    .bind(req.room_id)
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.net_outlet.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let net_outlet = sqlx::query_as::<_, NetOutletWithDetails>(
        "SELECT id, name, room_id, room_name, \
         created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ \
         FROM net_outlets_with_details WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let details = serde_json::json!({
        "name": net_outlet.name,
        "room_id": net_outlet.room_id
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "net_outlet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        net_outlet,
        "server.net_outlet.updated",
    ))
}

/// DELETE /api/resources/net-outlets/{id}：删除信息点（不存在 404；
/// 被布线链路引用时由防删触发器转 400，提示先解除链路）。
pub async fn delete_net_outlet<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 与链路创建/改挂共用端点行锁，且先于防删触发器检查与 DELETE。
    if sqlx::query_scalar::<_, Uuid>("SELECT id FROM net_outlets WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Err(AppError::NotFound(msg("server.net_outlet.not_found")));
    }

    sqlx::query("DELETE FROM net_outlets WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(db_err) = &e {
                let db_msg = db_err.message();
                if db_msg.contains("ERR_CABLE_LINK_REFERENCE") {
                    return AppError::Validation(msg("server.net_outlet.linked_by_cable"));
                }
            }
            AppError::from(e)
        })?;

    tx.commit().await?;

    let details = serde_json::json!({ "net_outlet_id": id.to_string() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "net_outlet",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.net_outlet.deleted"))
}
