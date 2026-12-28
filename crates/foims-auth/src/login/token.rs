//! 令牌签发与会话：登出、刷新、当前用户、外部认证建户与 Cookie 封装。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use jsonwebtoken::errors::ErrorKind;
use uuid::Uuid;

use super::cookies::{append_cookie_to_response, create_auth_cookie, create_clear_cookie};
use super::external_user::{ExternalUser, TwoFactorStatus};
use super::log_login;
use crate::extractor::{AccessToken, RefreshToken, SecureFlag};
use crate::jwt::{JwtUtils, RememberMe};
use crate::meta::{AuditOutcome, CookieSecurity, RequestMeta};
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::msg;
use foims_models::User;

/// POST /api/auth/logout：登出（撤销 access/refresh 令牌并清除 Cookie；
/// 重复登出幂等；任一令牌撤销或 Cookie 写入失败时登出失败，确保客户端
/// 感知会话未收尾）。
pub async fn logout<P: AuthProvider>(
    State(state): State<Arc<P>>,
    AccessToken(access_token): AccessToken,
    RefreshToken(refresh_token): RefreshToken,
    secure_flag: SecureFlag,
) -> Result<Response, AppError> {
    let mut conn = state.pool()?.get_conn().acquire().await?;
    if let Some(access_token) = access_token
        && let Ok(claims) = state.jwt_utils().validate_token(&access_token)
    {
        let user_id = Uuid::parse_str(&claims.sub).ok();
        let expiry = chrono::DateTime::from_timestamp(claims.exp as i64, 0)
            .unwrap_or(chrono::Utc::now() + chrono::Duration::hours(1));
        if let Err(e) = crate::jwt::revoke_token(&mut conn, &access_token, user_id, expiry).await {
            // 唯一冲突 = 令牌已撤销（重复登出），幂等处理不计失败
            let already_revoked = e
                .as_database_error()
                .is_some_and(sqlx::error::DatabaseError::is_unique_violation);
            if !already_revoked {
                // 与 refresh 撤销同口径：撤销失败必须让客户端感知登出未完成，
                // 否则响应成功而 access 令牌在有效期内仍可用的半登出状态
                foims_common::log_error!("log.auth.revoke_access_token_failed", error = e);
                return Err(AppError::Database(
                    msg("server.db.operation_failed").with("error", e),
                ));
            }
        }
    }

    // 撤销 refresh_token（长期凭证，撤销失败必须让客户端感知登出未完成）
    if let Some(refresh_token) = refresh_token
        && let Ok(claims) = state.jwt_utils().validate_token(&refresh_token)
    {
        let user_id = Uuid::parse_str(&claims.sub).ok();
        let expiry = chrono::DateTime::from_timestamp(claims.exp as i64, 0)
            .unwrap_or(chrono::Utc::now() + chrono::Duration::days(7));
        if let Err(e) = crate::jwt::revoke_token(&mut conn, &refresh_token, user_id, expiry).await {
            // 唯一冲突 = 令牌已撤销（重复登出/并发登出），幂等放行
            let already_revoked = e
                .as_database_error()
                .is_some_and(sqlx::error::DatabaseError::is_unique_violation);
            if !already_revoked {
                foims_common::log_error!("log.auth.revoke_refresh_token_failed", error = e);
                return Err(AppError::Database(
                    msg("server.db.operation_failed").with("error", e),
                ));
            }
        }
    }

    let security = secure_flag.cookie_security();
    let access_cookie = create_clear_cookie("access_token", security);
    let refresh_cookie = create_clear_cookie("refresh_token", security);

    let mut response = foims_common::ok_json((), "server.common.success");
    append_cookie_to_response(&mut response, &access_cookie)?;
    append_cookie_to_response(&mut response, &refresh_cookie)?;
    Ok(response)
}

/// POST /api/auth/refresh：刷新令牌（旋转 refresh，校验设备指纹、账户状态与
/// 密码有效期；令牌缺失、过期、已撤销、重放或设备不符均转 401。疑似重放
/// 只拒绝本次请求并记录告警，避免并发正常轮换误作废全部会话。
pub async fn refresh_token<P: AuthProvider>(
    State(state): State<Arc<P>>,
    RefreshToken(token): RefreshToken,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let token = match token {
        Some(t) => t,
        None => return Err(AppError::Unauthorized(msg("server.auth.auth_failed"))),
    };

    let jwt_utils = &state.jwt_utils();

    let claims = jwt_utils.validate_token(&token).map_err(|err| {
        let key = match err.kind() {
            ErrorKind::ExpiredSignature => "server.auth.token_expired",
            _ => "server.auth.invalid_token",
        };
        AppError::Unauthorized(msg(key))
    })?;

    if claims.token_type != "refresh" {
        return Err(AppError::Unauthorized(msg(
            "server.auth.refresh_token_invalid",
        )));
    }

    if crate::jwt::is_token_revoked(&conn, &token)
        .await
        .map_err(|e| {
            foims_common::log_error!("log.auth.check_revoke_failed", error = e);
            AppError::Database(msg("server.db.operation_failed"))
        })?
    {
        return Err(AppError::Unauthorized(msg("server.auth.token_revoked")));
    }

    let ip_address = &meta.ip_address;
    let user_agent = &meta.user_agent;
    let current_fingerprint = JwtUtils::generate_device_fingerprint(user_agent, ip_address);

    if let Some(ref token_fingerprint) = claims.device_fingerprint
        && token_fingerprint != &current_fingerprint
    {
        return Err(AppError::Unauthorized(msg(
            "server.auth.device_validation_failed",
        )));
    }

    let user_id = Uuid::parse_str(&claims.sub)
        .map_err(|e| AppError::Internal(msg("server.auth.user_id_invalid").with("error", e)))?;

    // 等保密码有效期：保留即时到期禁用；下面的用户行锁内还会再查一次，
    // 覆盖检查后、锁等待期间发生的密码/有效期安全变更。
    if crate::password_policy::is_expired(&conn, user_id).await? {
        return Err(AppError::Unauthorized(msg("server.auth.password_expired")));
    }

    // 与降权、禁用、改密共用同一把 users 行锁。安全更新先取得锁时，本事务
    // 在锁等待结束后读到新版本；刷新先取得锁时，安全更新必须等令牌轮换和
    // 事务提交完成，随后递增的 security_version 会使刚签发的令牌立即失效。
    let mut tx = conn.begin().await?;
    let user_state = sqlx::query_as::<_, (String, bool, i64, i32, chrono::DateTime<chrono::Utc>)>(
        "SELECT role, enabled, security_version, password_expiry_days, password_changed_at \
         FROM users WHERE id = $1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?;

    // 锁内复查撤销表：并发轮换的胜者可能在预检后、本事务取得行锁前提交。
    if crate::jwt::is_token_revoked(&mut *tx, &token)
        .await
        .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?
    {
        return Err(AppError::Unauthorized(msg("server.auth.token_revoked")));
    }

    let (current_role, security_version) = match user_state {
        Some((role, enabled, security_version, expiry_days, password_changed_at)) => {
            if !enabled {
                return Err(AppError::Unauthorized(msg("server.auth.account_disabled")));
            }
            if !claims.security_version_matches(security_version) {
                return Err(AppError::Unauthorized(msg(
                    "server.auth.token_invalidated_relogin",
                )));
            }
            let password_expired = expiry_days > 0
                && Utc::now() > password_changed_at + chrono::Duration::days(expiry_days as i64);
            if password_expired {
                // 与登录路径一致：最后一个启用 admin/secadmin 不被过期策略锁死。
                let other_admins: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM users \
                     WHERE role IN ('admin', 'secadmin') AND enabled = TRUE AND id <> $1",
                )
                .bind(user_id)
                .fetch_one(&mut *tx)
                .await?;
                let last_privileged =
                    matches!(role.as_str(), "admin" | "secadmin") && other_admins == 0;
                if !last_privileged {
                    return Err(AppError::Unauthorized(msg("server.auth.password_expired")));
                }
            }
            (role, security_version)
        }
        None => return Err(AppError::Unauthorized(msg("server.auth.account_not_found"))),
    };

    let token_expiry =
        chrono::DateTime::from_timestamp(claims.exp as i64, 0).unwrap_or_else(Utc::now);
    // 旋转令牌必须先成功撤销旧令牌：撤销失败（如 DB 故障）仍签发新令牌的话，
    // 旧 refresh token 在其有效期内继续可用，轮换防重放失效（A-8）。
    // revoked_tokens.token_hash 唯一冲突既可能是并发正常轮换，也可能是旧令牌
    // 事后重放。此处只拒绝本次刷新并留痕，不把无法区分的竞争直接扩大为全用户
    // 会话吊销；已撤销令牌本身仍不可再次使用，审计可据日志进一步处置。
    if let Err(e) = crate::jwt::revoke_token(&mut tx, &token, Some(user_id), token_expiry).await {
        let already_revoked = e
            .as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation);
        if already_revoked {
            foims_common::log_warn!("log.auth.refresh_token_replay", user_id = user_id);
            return Err(AppError::Unauthorized(msg("server.auth.token_revoked")));
        }
        foims_common::log_error!("log.auth.revoke_token_failed", error = e);
        return Err(AppError::Database(msg("server.db.operation_failed")));
    }

    // 保持登录意图读签发时写入的显式 claim；未携带该 claim 的存量令牌
    // 缺省按非持久会话处理（刷新后回落短期会话），不再以 token 时长
    // 反推用户意图——该启发式会把普通会话升级为 7 天持久会话
    let remember_me = RememberMe::from_claim(claims.remember_me);

    let access_token = jwt_utils
        .generate_access_token(
            crate::jwt::TokenSubject {
                id: &user_id,
                username: &claims.username,
                role: &current_role,
                security_version,
            },
            Some(&current_fingerprint),
            Some(ip_address),
        )
        .map_err(|e| {
            AppError::Internal(msg("server.auth.token_generate_failed").with("error", e))
        })?;
    let new_refresh_token = jwt_utils
        .generate_refresh_token(
            crate::jwt::TokenSubject {
                id: &user_id,
                username: &claims.username,
                role: &current_role,
                security_version,
            },
            Some(&current_fingerprint),
            Some(ip_address),
            remember_me,
        )
        .map_err(|e| {
            AppError::Internal(msg("server.auth.token_generate_failed").with("error", e))
        })?;

    let access_token_expiry = jwt_utils.get_access_token_expiry();
    let refresh_token_expiry = jwt_utils.get_actual_refresh_token_expiry(remember_me);

    // 令牌在提交前生成没有外部副作用；提交失败则响应失败，不会交付未生效会话。
    tx.commit().await?;

    foims_common::log_debug!("log.login.token_refreshed", username = claims.username);

    let security = meta.cookie_security();
    let access_cookie = create_auth_cookie(
        "access_token",
        &access_token,
        access_token_expiry as i64,
        security,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &new_refresh_token,
        refresh_token_expiry as i64,
        security,
    );

    let mut response = foims_common::ok_json(
        serde_json::json!({ "expires_in": access_token_expiry, "remember_me": remember_me.as_bool() }),
        "server.common.success",
    );
    append_cookie_to_response(&mut response, &access_cookie)?;
    append_cookie_to_response(&mut response, &refresh_cookie)?;
    Ok(response)
}

/// GET /api/auth/me：当前登录用户（由鉴权中间件注入 claims；未认证转 401，
/// 仅返回 id/username/role）。
pub async fn get_current_user<P: AuthProvider>(
    auth: crate::extractor::AuthUser,
) -> Result<Response, AppError> {
    Ok(foims_common::ok_json(
        serde_json::json!({ "id": auth.sub, "username": auth.username, "role": auth.role }),
        "server.common.success",
    ))
}

pub(crate) struct LoginTokens {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) access_token_expiry: u64,
    pub(crate) refresh_token_expiry: u64,
}

pub(crate) fn build_login_response(
    user: User,
    login_tokens: LoginTokens,
    security: CookieSecurity,
) -> Result<Response, AppError> {
    let access_cookie = create_auth_cookie(
        "access_token",
        &login_tokens.access_token,
        login_tokens.access_token_expiry as i64,
        security,
    );
    let refresh_cookie = create_auth_cookie(
        "refresh_token",
        &login_tokens.refresh_token,
        login_tokens.refresh_token_expiry as i64,
        security,
    );

    let mut response = (
        StatusCode::OK,
        Json(foims_common::ApiResponse::success(
            serde_json::json!({ "user": user, "expires_in": login_tokens.access_token_expiry }),
            msg("server.common.success"),
        )),
    )
        .into_response();

    append_cookie_to_response(&mut response, &access_cookie)?;
    append_cookie_to_response(&mut response, &refresh_cookie)?;

    Ok(response)
}

/// 外部认证（LDAP/SSO）通过后的通用收尾：状态检查、签发令牌、记录登录日志。
///
/// `two_factor` 表示该账户的第二因素是否已通过校验：启用了 2FA 的
/// 外部账户在未通过校验时拒绝签发（兜底拦截，防止新增外部路径遗漏校验）。
pub(crate) async fn issue_external_login_tokens<P: AuthProvider>(
    state: &Arc<P>,
    meta: &RequestMeta,
    external: &ExternalUser,
    remember_me: RememberMe,
    two_factor: TwoFactorStatus,
) -> Result<LoginTokens, AppError> {
    let conn = state.pool()?.get_conn();

    if !external.enabled {
        return Err(AppError::Unauthorized(msg("server.auth.login_failed")));
    }

    if external.two_factor_enabled && two_factor != TwoFactorStatus::Verified {
        return Err(AppError::Unauthorized(msg(
            "server.auth.two_factor_required",
        )));
    }

    let device_fingerprint =
        JwtUtils::generate_device_fingerprint(&meta.user_agent, &meta.ip_address);
    let login_tokens = generate_login_tokens(
        &conn,
        state.jwt_utils(),
        crate::jwt::TokenSubject {
            id: &external.id,
            username: &external.username,
            role: &external.role,
            security_version: external.security_version,
        },
        &device_fingerprint,
        &meta.ip_address,
        remember_me,
    )
    .await?;

    if let Err(e) = log_login(
        &conn,
        &external.username,
        &meta.ip_address,
        &meta.user_agent,
        AuditOutcome::Success,
        None,
    )
    .await
    {
        foims_common::log_warn!("log.login.record_failed", error = e);
    }
    crate::app_fail2ban::record_login_success(&meta.ip_address, &external.username);
    foims_common::log_info!("log.login.success", username = external.username);

    Ok(login_tokens)
}

pub(crate) async fn generate_login_tokens(
    conn: &sqlx::PgPool,
    jwt_utils: &JwtUtils,
    subject: crate::jwt::TokenSubject<'_>,
    device_fingerprint: &str,
    ip_address: &str,
    remember_me: RememberMe,
) -> Result<LoginTokens, AppError> {
    // 首次读取用户行与签发之间可能发生改密/禁用/角色更新；以签发前最后
    // 一次读取为准，版本已变化则要求重新认证，避免签发必然立即失效的旧票。
    let current = sqlx::query_as::<_, (bool, String, i64)>(
        "SELECT enabled, role, security_version FROM users WHERE id = $1",
    )
    .bind(subject.id)
    .fetch_optional(conn)
    .await?;
    let (enabled, current_role, current_version) =
        current.ok_or_else(|| AppError::Unauthorized(msg("server.auth.account_not_found")))?;
    if !enabled {
        return Err(AppError::Unauthorized(msg("server.auth.account_disabled")));
    }
    if current_version != subject.security_version {
        return Err(AppError::Unauthorized(msg(
            "server.auth.token_invalidated_relogin",
        )));
    }
    let role = current_role;
    let access_token = jwt_utils
        .generate_access_token(
            crate::jwt::TokenSubject {
                role: &role,
                ..subject
            },
            Some(device_fingerprint),
            Some(ip_address),
        )
        .map_err(|e| {
            AppError::Internal(msg("server.auth.token_generate_failed").with("error", e))
        })?;
    let refresh_token = jwt_utils
        .generate_refresh_token(
            crate::jwt::TokenSubject {
                role: &role,
                ..subject
            },
            Some(device_fingerprint),
            Some(ip_address),
            remember_me,
        )
        .map_err(|e| {
            AppError::Internal(msg("server.auth.token_generate_failed").with("error", e))
        })?;
    let access_token_expiry = jwt_utils.get_access_token_expiry();
    let refresh_token_expiry = jwt_utils.get_actual_refresh_token_expiry(remember_me);

    Ok(LoginTokens {
        access_token,
        refresh_token,
        access_token_expiry,
        refresh_token_expiry,
    })
}
