//! 员工（employees）资源管理。
//!
//! 员工挂在组织节点下（组织模板不变），供工位管理人下拉选择与
//! 设备 IP 分配后的邮件通知使用。列表过滤使用 sqlx `QueryBuilder`
//! 动态拼接（关键字经 `escape_like` 转义）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;
use validator::Validate;

use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::{AppError, msg};
use foims_models::{Employee, EmployeeCreate, EmployeeUpdate, is_valid_phone};

use crate::organization::{blank_to_none, lock_organization_for_update, normalize_name};

/// 员工基础查询列（含组织名联表）
const EMPLOYEE_COLUMNS: &str = "e.id, e.org_id,
        o.name as org_name,
        e.name, e.gender, e.phone, e.email, e.hire_date,
        e.created_at::TIMESTAMPTZ, e.updated_at::TIMESTAMPTZ";

/// 手机号格式校验（非空时执行，空串视为清空）
fn validate_phone(phone: &Option<String>) -> Result<(), AppError> {
    if let Some(phone) = phone.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && !is_valid_phone(phone)
    {
        return Err(AppError::Validation(msg(
            "server.employee.validation.phone_invalid",
        )));
    }
    Ok(())
}

/// GET /api/resources/employees：获取员工分页列表（可选 org_id / search
/// 过滤，登录即可读；page_size 上限 1000，下拉选择器须处理分页）。
pub async fn get_employees<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let org_id = query.get("org_id").cloned();
    let search = query.get("search").cloned().unwrap_or_default();
    let pagination = foims_common::pagination::Pagination::from_query(&query);
    let parsed_org_id = org_id.as_ref().and_then(|id| Uuid::parse_str(id).ok());
    // org_id 参数给了但解析失败时直接返回校验错误（避免误当全量查询）
    if org_id.is_some() && parsed_org_id.is_none() {
        return Err(AppError::Validation(msg(
            "server.common.validation.uuid_invalid",
        )));
    }

    let search_pattern = (!search.is_empty()).then(|| foims_common::net::escape_like(&search));

    let mut builder = QueryBuilder::<Postgres>::new(format!(
        "SELECT {EMPLOYEE_COLUMNS}
        FROM employees e
        JOIN organizations o ON e.org_id = o.id"
    ));

    let mut first = true;
    if let Some(pattern) = search_pattern.as_deref() {
        builder
            .push(" WHERE (e.name ILIKE ")
            .push_bind(pattern)
            .push(" OR e.phone ILIKE ")
            .push_bind(pattern)
            .push(" OR e.email ILIKE ")
            .push_bind(pattern)
            .push(")");
        first = false;
    }
    if let Some(org_id) = parsed_org_id {
        builder
            .push(if first { " WHERE " } else { " AND " })
            .push("e.org_id = ")
            .push_bind(org_id);
    }

    let mut count_builder = QueryBuilder::<Postgres>::new(
        "SELECT COUNT(*) FROM employees e JOIN organizations o ON e.org_id = o.id",
    );
    if let Some(pattern) = search_pattern.as_deref() {
        count_builder
            .push(" WHERE (e.name ILIKE ")
            .push_bind(pattern)
            .push(" OR e.phone ILIKE ")
            .push_bind(pattern)
            .push(" OR e.email ILIKE ")
            .push_bind(pattern)
            .push(")");
        if let Some(org_id) = parsed_org_id {
            count_builder.push(" AND e.org_id = ").push_bind(org_id);
        }
    } else if let Some(org_id) = parsed_org_id {
        count_builder.push(" WHERE e.org_id = ").push_bind(org_id);
    }
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    builder
        .push(" ORDER BY e.name ASC, e.id ASC LIMIT ")
        .push_bind(pagination.page_size)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let items = builder
        .build_query_as::<Employee>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        foims_common::pagination::paged_response(items, total, &pagination),
        "server.employee.list_retrieved",
    ))
}

/// GET /api/resources/employees/{id}：查询单个员工，不存在 404。
pub async fn get_employee<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "SELECT {EMPLOYEE_COLUMNS}
        FROM employees e
        JOIN organizations o ON e.org_id = o.id
        WHERE e.id = "
    ));
    qb.push_bind(id);
    let employee = qb
        .build_query_as::<Employee>()
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.employee.not_found")))?;

    Ok(foims_common::ok_json(employee, "server.employee.fetched"))
}

/// POST /api/resources/employees：创建员工（同组织内名称唯一，预检与写入同事务：
/// 组织不存在 404、重名 409）。
pub async fn create_employee<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<EmployeeCreate>,
) -> Result<Response, AppError> {
    normalize_name(&mut req.name);
    req.validate()?;
    let phone = blank_to_none(req.phone.clone());
    let email = blank_to_none(req.email.clone());
    validate_phone(&phone)?;

    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    // 与组织删除锁同一父行：删除事务若先持锁，本插入等待后会看到父行不存在；
    // 本事务先持锁并提交员工后，删除事务的 EXISTS 检查必然能看到该员工。
    let org_id = lock_organization_for_update(&mut tx, req.org_id).await?;
    if org_id.is_none() {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }

    let name_conflict: Option<Uuid> =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM employees WHERE name = $1 AND org_id = $2")
            .bind(&req.name)
            .bind(req.org_id)
            .fetch_optional(&mut *tx)
            .await?;
    if name_conflict.is_some() {
        return Err(AppError::Conflict(msg("server.employee.name_exists")));
    }

    let id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO employees (id, org_id, name, gender, phone, email, hire_date, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(req.org_id)
    .bind(&req.name)
    .bind(req.normalized_gender())
    .bind(&phone)
    .bind(&email)
    .bind(req.hire_date)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发重名兜底：预检与写入之间仍有窗口，唯一冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.employee.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": req.name,
        "org_id": req.org_id.to_string(),
        "email": email,
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "employee",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.employee.created"))
}

/// PUT /api/resources/employees/{id}：更新员工（字段缺失经 COALESCE 保留旧值、
/// 空串清空对应字段；同组织内名称唯一，预检与写入同事务：不存在 404、
/// 重名 409）。
pub async fn update_employee<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<EmployeeUpdate>,
) -> Result<Response, AppError> {
    if let Some(name) = &mut req.name {
        normalize_name(name);
    }
    req.validate()?;
    // 三态语义：字段缺省（None）不修改、JSON null（Some(None)）清空、
    // 提交值（Some(Some(v))）设置新值；文本值先经 blank_to_none 规范化，
    // 空串等同清空
    let phone_set = req.phone.is_some();
    let phone = blank_to_none(req.phone.clone().flatten());
    let email_set = req.email.is_some();
    let email = blank_to_none(req.email.clone().flatten());
    let hire_date_set = req.hire_date.is_some();
    let hire_date = req.hire_date.flatten();
    validate_phone(&phone)?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 与删除路径共用员工行锁，避免普通 EXISTS 后被并发删除仍提交更新。
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM employees WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound(msg("server.employee.not_found")));
    }

    // 名称唯一性：同组织下重名（排除自身）时拒绝
    if let Some(name) = &req.name {
        let conflict: Option<Uuid> = sqlx::query_scalar(
            "SELECT e.id FROM employees e
             WHERE e.name = $1 AND e.org_id = (SELECT org_id FROM employees WHERE id = $2)
               AND e.id <> $2",
        )
        .bind(name)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if conflict.is_some() {
            return Err(AppError::Conflict(msg("server.employee.name_exists")));
        }
    }

    // 更新语义：name/gender 缺省保留旧值；phone/email/hire_date 三态
    // （缺省保留 / null 清空 / 值覆盖），CASE WHEN 与 network.rs 同口径
    let updated = sqlx::query(
        "UPDATE employees SET
         name = COALESCE($1, name),
         gender = COALESCE($2, gender),
         phone = CASE WHEN $3::boolean THEN $4::VARCHAR(20) ELSE phone END,
         email = CASE WHEN $5::boolean THEN $6::VARCHAR(100) ELSE email END,
         hire_date = CASE WHEN $7::boolean THEN $8::date ELSE hire_date END,
         updated_at = $9
         WHERE id = $10",
    )
    .bind(&req.name)
    .bind(req.normalized_gender())
    .bind(phone_set)
    .bind(&phone)
    .bind(email_set)
    .bind(&email)
    .bind(hire_date_set)
    .bind(hire_date)
    .bind(Utc::now())
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发重名兜底：预检与写入之间仍有窗口，唯一冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.employee.name_exists"));
        }
        AppError::from(e)
    })?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound(msg("server.employee.not_found")));
    }

    tx.commit().await?;

    let details = serde_json::json!({
        "name": req.name,
        "email": email,
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "employee",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.employee.updated"))
}

/// DELETE /api/resources/employees/{id}：删除员工并解除其工位管理人引用；
/// 员工不存在返回 404。解绑与删除同事务，避免预检后并发挂接产生孤儿引用。
pub async fn delete_employee<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM employees WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::NotFound(msg("server.employee.not_found")));
    }

    // 显式解绑使操作日志能记录影响数量；外键 ON DELETE SET NULL 兜底其他删除路径。
    let unbound = sqlx::query(
        "UPDATE workstations SET manager_employee_id = NULL, updated_at = NOW() \
         WHERE manager_employee_id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();

    sqlx::query("DELETE FROM employees WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let details = serde_json::json!({
        "employee_id": id.to_string(),
        "unbound_workstations": unbound,
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "employee",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.employee.deleted"))
}
