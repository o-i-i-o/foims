//! 用户管理 CRUD。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;
use validator::Validate;

use crate::meta::{RequestMeta, log_op_best_effort};
use crate::provider::AuthProvider;
use foims_common::AppJson;
use foims_common::crypto::hash_password;
use foims_common::log_info;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, msg};
use foims_models::{
    User, UserCreate, UserUpdate, is_valid_phone, normalize_email, normalize_username,
};

/// 管理员删除、降权与禁用共用的固定事务咨询锁键（"FOIMS" 魔数 + 序号 2）。
pub(crate) const ADMIN_MUTATION_ADVISORY_LOCK_KEY: i64 = 0x464F_494D_5300_0002;

/// 手机号格式校验（非空时执行，空串视为未填写；口径同 employees 侧）
fn validate_phone(phone: &Option<String>) -> Result<(), AppError> {
    if let Some(phone) = phone.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && !is_valid_phone(phone)
    {
        return Err(AppError::Validation(msg(
            "server.user.validation.phone_invalid",
        )));
    }
    Ok(())
}

/// 手机号规范化：trim 后空串转 NULL（选填字段不落空串）
fn normalize_phone(phone: Option<String>) -> Option<String> {
    phone
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
}

/// GET /api/users：用户列表（登录即可读：只读系统模块的普通用户/审计员需
/// 展示账户信息；增删改由账户管理员端点约束；search 模糊匹配用户名/邮箱，
/// sort_by/sort_order 走白名单，未知列回落 created_at DESC）。
pub async fn get_users<P: AuthProvider>(
    _user: crate::extractor::AuthUser,
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();

    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("username", "desc") => "ORDER BY username DESC",
        ("username", _) => "ORDER BY username ASC",
        ("email", "desc") => "ORDER BY email DESC",
        ("email", _) => "ORDER BY email ASC",
        ("role", "desc") => "ORDER BY role DESC, username ASC",
        ("role", _) => "ORDER BY role ASC, username ASC",
        ("enabled", "desc") => "ORDER BY enabled DESC, username ASC",
        ("enabled", _) => "ORDER BY enabled ASC, username ASC",
        ("two_factor_enabled", "desc") => "ORDER BY two_factor_enabled DESC, username ASC",
        ("two_factor_enabled", _) => "ORDER BY two_factor_enabled ASC, username ASC",
        ("created_at", "asc") => "ORDER BY created_at ASC",
        _ => "ORDER BY created_at DESC",
    };

    let search_pattern = foims_common::net::escape_like(&search);
    let conn = state.pool()?.get_conn();

    let (total, users) = if search.is_empty() {
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&conn)
            .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT id, username, email, phone, role, enabled, password_expiry_days, two_factor_enabled, two_factor_verified, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM users",
        );
        // 排序段为白名单常量，经 push 拼接
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let users = qb
            .build_query_as::<User>()
            .persistent(false)
            .fetch_all(&conn)
            .await?;

        (total, users)
    } else {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users WHERE username ILIKE $1 OR email ILIKE $1",
        )
        .bind(&search_pattern)
        .fetch_one(&conn)
        .await?;

        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT id, username, email, phone, role, enabled, password_expiry_days, two_factor_enabled, two_factor_verified, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM users WHERE username ILIKE ",
        );
        qb.push_bind(&search_pattern)
            .push(" OR email ILIKE ")
            .push_bind(&search_pattern);
        // 排序段为白名单常量，经 push 拼接
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        let users = qb
            .build_query_as::<User>()
            .persistent(false)
            .fetch_all(&conn)
            .await?;

        (total, users)
    };

    Ok(foims_common::ok_json(
        paged_response(users, total, &pagination),
        "server.user.list_retrieved",
    ))
}

/// POST /api/users：创建用户（账户管理员 admin/sysadmin/secadmin 可用，否则
/// 403；用户名或邮箱重复转 409，并发撞唯一约束同样 409；仅超管可授予 admin
/// 角色，否则 403；密码过等保复杂度校验，用户写入与密码历史同事务）。
pub async fn create_user<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    account_admin: crate::extractor::AccountAdminUser,
    AppJson(mut req): AppJson<UserCreate>,
) -> Result<Response, AppError> {
    // 先规范化再校验和查重，避免首尾空格帮助短标识绕过长度检查。
    req.username = normalize_username(&req.username);
    req.email = normalize_email(&req.email);
    req.validate()?;
    let username = req.username.clone();
    let email = req.email.clone();

    let conn = state.pool()?.get_conn();

    let existing_user =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE lower(username) = $1")
            .bind(&username)
            .fetch_optional(&conn)
            .await?;

    if existing_user.is_some() {
        return Err(AppError::Conflict(msg("server.user.username_exists")));
    }

    let existing_email =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE lower(email) = $1")
            .bind(&email)
            .fetch_optional(&conn)
            .await?;

    if existing_email.is_some() {
        return Err(AppError::Conflict(msg("server.user.email_exists")));
    }

    // 手机号：空串规范化为 NULL，非空时校验字符白名单
    let phone = normalize_phone(req.phone.clone());
    validate_phone(&phone)?;

    // 提权防护：仅超管可授予 admin 角色（sysadmin/secadmin 共管其余账户）
    if req.role == "admin" && account_admin.role != "admin" {
        return Err(AppError::Forbidden(msg(
            "server.user.admin_role_admin_only",
        )));
    }

    // 用户写入、策略读取与密码历史同事务：避免「用户已建但历史缺失」，
    // 也保证建户复杂度决策不会读取事务外的策略。
    let mut tx = conn.begin().await?;
    crate::password_policy::validate_complexity(&mut tx, &req.password).await?;

    let hashed_password = hash_password(&req.password).await?;

    let id = Uuid::new_v4();
    let now = Utc::now();
    let enabled = req.is_enabled();

    let insert_result = sqlx::query(
        "INSERT INTO users (id, username, password_hash, email, phone, role, enabled, password_expiry_days, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(&username)
    .bind(&hashed_password)
    .bind(&email)
    .bind(&phone)
    .bind(&req.role)
    .bind(enabled)
    .bind(req.password_expiry_days.unwrap_or(0))
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await;

    if let Err(e) = insert_result {
        // 并发同名/同邮箱的 TOCTOU 兜底：预检通过后仍可能撞唯一约束
        //（23505），映射为 409 Conflict 而非 500
        if let Some(db_err) = e.as_database_error()
            && db_err.is_unique_violation()
        {
            let conflict_msg = if db_err
                .constraint()
                .map(|name| name.contains("email"))
                .unwrap_or(false)
            {
                msg("server.user.email_exists")
            } else {
                msg("server.user.username_exists")
            };
            return Err(AppError::Conflict(conflict_msg));
        }
        return Err(e.into());
    }

    // 等保密码策略：记录密码历史（供后续改密时的重复使用检查）
    crate::password_policy::record_history(&mut tx, id, &hashed_password).await?;

    tx.commit().await?;

    let details = json!({"username": username, "email": email, "phone": phone, "role": req.role, "enabled": enabled});
    log_op_best_effort(&conn, &meta, "create_user", "user", Some(&id), &details).await;
    log_info!("log.user.created", username = username, id = id);

    let user = User {
        id,
        username,
        email,
        phone,
        role: req.role.clone(),
        enabled,
        password_expiry_days: req.password_expiry_days.unwrap_or(0),
        two_factor_enabled: false,
        two_factor_verified: false,
        created_at: now,
        updated_at: now,
    };

    Ok(foims_common::ok_json(user, "server.user.created"))
}

/// GET /api/users/{id}：用户详情（登录即可读；不存在转 404）。
pub async fn get_user<P: AuthProvider>(
    _user: crate::extractor::AuthUser,
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, email, phone, role, enabled, password_expiry_days, two_factor_enabled, two_factor_verified, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM users WHERE id = $1"
    )
    .bind(id)
    .fetch_optional(&conn)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.user.not_found")))?;

    Ok(foims_common::ok_json(user, "server.user.retrieved"))
}

/// PUT /api/users/{id}：更新用户（账户管理员；目标不存在 404；目标为超管
/// 而操作者非超管、或非超管授予 admin 角色转 403；自改角色、重新启用已过期
/// 账户转 409；邮箱撞唯一约束转 409；角色、禁用或重置密码会吊销历史令牌）。
pub async fn update_user<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    account_admin: crate::extractor::AccountAdminUser,
    Path(id): Path<Uuid>,
    AppJson(mut req): AppJson<UserUpdate>,
) -> Result<Response, AppError> {
    if let Some(email) = req.email.as_mut() {
        *email = normalize_email(email);
    }
    req.validate()?;

    // 手机号三态：字段缺失不修改 / null 清空 / 有值更新；空串规范化为 NULL
    let phone = normalize_phone(req.phone.clone().flatten());
    validate_phone(&phone)?;

    let conn = state.pool()?.get_conn();
    let mut tx = conn.begin().await?;

    // 与删除路径共用同一把事务级咨询锁，并锁定目标行后重查角色/状态。
    // 仅锁目标行无法覆盖“两个不同管理员同时被降权/禁用”的 COUNT 竞态；
    // 咨询锁将所有末位管理员变更串行化，避免并发使启用管理员归零。
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMIN_MUTATION_ADVISORY_LOCK_KEY)
        .execute(&mut *tx)
        .await?;

    // 邮箱更新与创建使用同一 lower(email) 查重口径，排除目标自身。
    if let Some(new_email) = req.email.as_deref() {
        let duplicate = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM users WHERE lower(email) = $1 AND id <> $2",
        )
        .bind(new_email)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if duplicate.is_some() {
            return Err(AppError::Conflict(msg("server.user.email_exists")));
        }
    }

    // 提权防护、启用防护与末位保护均以事务内锁定的当前值为准。
    let (
        current_email,
        current_role,
        current_enabled,
        current_expiry_days,
        password_changed_at,
    ): (
        String,
        String,
        bool,
        i32,
        chrono::DateTime<Utc>,
    ) = sqlx::query_as(
        "SELECT email, role, enabled, password_expiry_days, password_changed_at FROM users WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.user.not_found")))?;

    // 重新启用防护：仅把到期被禁用户翻回启用而不重置密码或调整有效期时，
    // password_changed_at 仍早于到期点，下轮定时扫描或下次登录会立即再次
    // 禁用（静默回滚）。此处显式 409 引导管理员先重置密码或调整有效期；
    // 同请求重置密码视为已处理过期问题，不再拦截
    let effective_expiry_days = req.password_expiry_days.unwrap_or(current_expiry_days);
    if req.password.is_none()
        && req.enabled == Some(true)
        && !current_enabled
        && effective_expiry_days > 0
        && Utc::now() > password_changed_at + chrono::Duration::days(effective_expiry_days as i64)
    {
        return Err(AppError::Conflict(msg(
            "server.user.reenable_password_expired",
        )));
    }

    // 禁止自改角色：编辑表单总是提交 role，仅在实际变更时拒绝
    if account_admin.sub == id.to_string() && req.role.as_deref().is_some_and(|r| r != current_role)
    {
        return Err(AppError::Conflict(msg(
            "server.user.self_role_change_forbidden",
        )));
    }

    // 超管账户仅超管可管理（改邮箱/禁用/降权等一律拒绝）
    if current_role == "admin" && account_admin.role != "admin" {
        return Err(AppError::Forbidden(msg(
            "server.user.admin_account_admin_only",
        )));
    }

    // 仅超管可授予 admin 角色（防 sysadmin/secadmin 自我或他人提权）
    if req.role.as_deref() == Some("admin") && account_admin.role != "admin" {
        return Err(AppError::Forbidden(msg(
            "server.user.admin_role_admin_only",
        )));
    }

    let role_changed = req.role.as_deref().is_some_and(|r| r != current_role);
    let email_changed = req
        .email
        .as_deref()
        .is_some_and(|new_email| new_email != current_email);
    let enabled_changed = req
        .enabled
        .is_some_and(|enabled| enabled != current_enabled);
    let disabling = req.enabled == Some(false) && current_enabled;
    let removing_admin = current_enabled
        && role_changed
        && matches!(current_role.as_str(), "admin" | "secadmin")
        && req
            .role
            .as_deref()
            .is_some_and(|role| !matches!(role, "admin" | "secadmin"));
    let disabling_admin = disabling && matches!(current_role.as_str(), "admin" | "secadmin");
    if (removing_admin || disabling_admin)
        && !has_other_admin(&mut tx, id, AdminPopulation::EnabledAccounts).await?
    {
        return Err(AppError::Conflict(msg("server.user.last_admin_protected")));
    }

    // 管理员重置密码：在已锁定用户行的同一事务连接上加载策略、读取当前
    // 密码与历史，避免事务外旧读取及两个并发改密同时通过历史检查。
    let new_password_hash = match req.password.as_deref() {
        Some(pw) => {
            crate::password_policy::validate_password(&mut tx, id, pw).await?;
            Some(hash_password(pw).await?)
        }
        None => None,
    };

    // 仅在实际降权/提权、实际禁用或重置密码时吊销历史令牌（强制重新登录）。
    // 吊销条件必须对比现值：编辑表单总是提交 role，若以"参数是否提供"
    // 判定会每次编辑都吊销——管理员编辑自己的邮箱/密码有效期时会把
    // 自己踢下线，后续请求 401 且 refresh 同样被拒，表现为强制跳登录页
    let password_reset = new_password_hash.is_some();
    // 邮箱是找回/重置入口，实际变更同样使现有会话失效；相同邮箱重复提交不递增。
    let invalidate_sessions = role_changed || enabled_changed || password_reset || email_changed;

    // 权限/启用状态/邮箱/密码单语句完成：安全变更时在同一 UPDATE 中递增
    // security_version，避免拆成两条语句导致状态已生效但旧令牌仍可用（D-2）。
    // 用户信息更新与密码历史记录同事务：保证「新密码生效 ⇔ 历史已记录」，
    // 失败时整体回滚，避免出现未入历史的密码变更弱化重复使用检查
    update_user_row(
        &mut tx,
        id,
        &req,
        &phone,
        &new_password_hash,
        password_reset,
        invalidate_sessions,
    )
    .await?;

    if let Some(hashed) = &new_password_hash {
        crate::password_policy::record_history(&mut tx, id, hashed).await?;
    }

    tx.commit().await?;

    let details = json!({"email": req.email, "phone": phone, "role": req.role, "enabled": req.enabled, "password_expiry_days": req.password_expiry_days, "password_reset": req.password.is_some()});
    log_op_best_effort(&conn, &meta, "update_user", "user", Some(&id), &details).await;
    log_info!("log.user.updated", id = id);

    let user = sqlx::query_as::<_, User>(
        "SELECT id, username, email, phone, role, enabled, password_expiry_days, two_factor_enabled, two_factor_verified, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM users WHERE id = $1"
    )
    .bind(id)
    .fetch_one(&conn)
    .await?;

    Ok(foims_common::ok_json(user, "server.user.updated"))
}

/// 管理员更新的唯一 users UPDATE；安全版本与字段变更在同一语句完成。
async fn update_user_row(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    update: &UserUpdate,
    phone: &Option<String>,
    password_hash: &Option<String>,
    password_reset: bool,
    invalidate_sessions: bool,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE users SET
         email = COALESCE($1, email),
         role = COALESCE($2, role),
         enabled = COALESCE($3, enabled),
         password_expiry_days = COALESCE($4, password_expiry_days),
         phone = CASE WHEN $5::BOOLEAN THEN $6 ELSE phone END,
         password_hash = COALESCE($7, password_hash),
         password_changed_at = CASE WHEN $8::BOOLEAN THEN clock_timestamp() ELSE password_changed_at END,
         tokens_invalidated_at = CASE WHEN $9::BOOLEAN THEN clock_timestamp() ELSE tokens_invalidated_at END,
         security_version = CASE WHEN $9::BOOLEAN THEN security_version + 1 ELSE security_version END,
         updated_at = clock_timestamp()
         WHERE id = $10",
    )
    .bind(&update.email)
    .bind(&update.role)
    .bind(update.enabled)
    .bind(update.password_expiry_days)
    .bind(update.phone.is_some())
    .bind(phone)
    .bind(password_hash)
    .bind(password_reset)
    .bind(invalidate_sessions)
    .bind(id)
    .execute(&mut **tx)
    .await
    .map(|_| ())
    .map_err(|e| {
        // 并发同邮箱的 TOCTOU 兜底：预检（create_user 同款）不可覆盖编辑路径
        // 撞 users.email 唯一约束（23505），映射为 409 而非 500
        if let Some(db_err) = e.as_database_error()
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.user.email_exists"));
        }
        AppError::from(e)
    })
}

/// 末位管理员保护的统计范围：禁用/降权只看启用账户，删除看全部账户。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdminPopulation {
    EnabledAccounts,
    AllAccounts,
}

/// 末位 admin/secadmin 判定。调用方持有共享咨询锁与目标行锁。
async fn has_other_admin(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    target_id: Uuid,
    population: AdminPopulation,
) -> Result<bool, AppError> {
    let sql = match population {
        AdminPopulation::EnabledAccounts => {
            "SELECT COUNT(*) FROM users \
             WHERE role IN ('admin', 'secadmin') AND enabled = TRUE AND id <> $1"
        }
        AdminPopulation::AllAccounts => {
            "SELECT COUNT(*) FROM users \
             WHERE role IN ('admin', 'secadmin') AND id <> $1"
        }
    };
    let other_admins: i64 = sqlx::query_scalar(sql)
        .bind(target_id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(other_admins > 0)
}

/// DELETE /api/users/{id}：删除用户（账户管理员可用；自删转 409；目标不存在
/// 404；超管账户仅超管可删，否则 403；admin/secadmin 末位保护，删除后管理员
/// 归零转 409；咨询锁串行化「检查+删除」防并发双删）。
pub async fn delete_user<P: AuthProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    account_admin: crate::extractor::AccountAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    // 禁止删除当前登录账户：误操作自删会立即把自己登出且无法恢复
    if account_admin.sub == id.to_string() {
        return Err(AppError::Conflict(msg("server.user.cannot_delete_self")));
    }

    let existing_user = sqlx::query_scalar::<_, Uuid>("SELECT id FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&conn)
        .await?;

    if existing_user.is_none() {
        return Err(AppError::NotFound(msg("server.user.not_found")));
    }

    let mut tx = conn.begin().await?;

    // 管理员删除路径串行化：先取固定键的事务级咨询锁。仅靠目标行的
    // FOR UPDATE 无法保护 COUNT——普通 MVCC 快照读看不到并发事务未提交
    // 的删除，两个 secadmin 并发各删一个 admin 时双方计数均为 1，最终
    // 管理员归零。咨询锁使并发的「检查+删除」整体串行执行
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMIN_MUTATION_ADVISORY_LOCK_KEY)
        .execute(&mut *tx)
        .await?;

    // 末位管理员保护：目标为 admin/secadmin 且删除后管理员数量归零时拒绝。
    // 统计与删除置于同一事务（统计行加锁语义由删除目标的 FOR UPDATE 保证），
    // 防止并发删除两个管理员时双双通过检查
    let (target_role,): (String,) =
        sqlx::query_as("SELECT role FROM users WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if target_role == "admin" || target_role == "secadmin" {
        // 超管账户仅超管可删除
        if target_role == "admin" && account_admin.role != "admin" {
            return Err(AppError::Forbidden(msg(
                "server.user.admin_account_admin_only",
            )));
        }

        if !has_other_admin(&mut tx, id, AdminPopulation::AllAccounts).await? {
            return Err(AppError::Conflict(msg("server.user.last_admin_protected")));
        }
    }

    // operation_logs.user_id ON DELETE SET NULL — 保留日志，user_id 置 NULL
    // notifications/user_tokens ON DELETE CASCADE — 自动级联删除
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let details = json!({});
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete_user",
        "user",
        Some(&id),
        &details,
    )
    .await;
    log_info!("log.user.deleted", id = id);

    Ok(foims_common::ok_json((), "server.user.deleted"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn security_version(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT security_version FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await
            .expect("读取事务内 security_version")
    }

    fn user_update() -> UserUpdate {
        UserUpdate {
            email: None,
            phone: None,
            role: None,
            enabled: None,
            password_expiry_days: None,
            password: None,
        }
    }

    #[tokio::test]
    async fn 数据库用户安全更新递增版本而普通资料更新不递增() {
        let Some(db) = crate::test_db::TestDb::connect("user_security_version").await else {
            return;
        };
        db.create_user_tables().await;
        let user_id = Uuid::new_v4();
        db.insert_user(user_id).await;

        let mut tx = db.pool().begin().await.expect("开启更新事务");
        let mut req = user_update();
        req.password_expiry_days = Some(30);
        update_user_row(&mut tx, user_id, &req, &None, &None, false, false)
            .await
            .expect("普通资料更新");
        assert_eq!(security_version(&mut tx, user_id).await, 0);

        req.role = Some("auditor".to_string());
        update_user_row(&mut tx, user_id, &req, &None, &None, false, true)
            .await
            .expect("角色更新");
        assert_eq!(security_version(&mut tx, user_id).await, 1);

        req.enabled = Some(false);
        update_user_row(&mut tx, user_id, &req, &None, &None, false, true)
            .await
            .expect("禁用更新");
        assert_eq!(security_version(&mut tx, user_id).await, 2);

        let password_hash = Some("new-password-hash".to_string());
        update_user_row(&mut tx, user_id, &req, &None, &password_hash, true, true)
            .await
            .expect("密码重置");
        assert_eq!(security_version(&mut tx, user_id).await, 3);

        req.email = Some("changed@example.invalid".to_string());
        update_user_row(&mut tx, user_id, &req, &None, &None, false, true)
            .await
            .expect("邮箱变更");
        assert_eq!(security_version(&mut tx, user_id).await, 4);

        tx.commit().await.expect("提交更新事务");
        db.cleanup().await;
    }
}
