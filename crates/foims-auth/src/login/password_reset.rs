//! 密码找回 / 重置 / 修改。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use bcrypt::verify;
use chrono::Utc;
use uuid::Uuid;
use validator::Validate;

use crate::meta::{RequestMeta, log_op_best_effort};
use crate::provider::AuthProvider;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::crypto::hash_password;
use foims_common::msg;
use foims_models::{ForgotPasswordRequest, ResetPasswordRequest, normalize_email};

use super::email_code::enforce_email_send_limit;

/// POST /api/auth/forgot-password：发起密码找回（公开端点；每 IP 与目标邮箱
/// 每小时限 3 次，超限转 400；无论邮箱是否存在均返回统一成功响应防枚举；
/// 重置令牌 SHA-256 哈希落库，邮件链接 1 小时有效）。
pub async fn forgot_password<P: AuthProvider + foims_common::ConfigProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<ForgotPasswordRequest>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    req.email = normalize_email(&req.email);
    req.validate()?;
    let email = req.email;

    // 邮件轰炸防护：每 IP 与每目标邮箱滑动窗口限频
    enforce_email_send_limit(&meta.ip_address, &email)?;

    let user_result = sqlx::query_as::<_, (Uuid, String, bool)>(
        "SELECT id, username, two_factor_enabled FROM users WHERE lower(email) = $1",
    )
    .bind(&email)
    .fetch_optional(&conn)
    .await;

    match user_result {
        Ok(Some((user_id, _username, _two_factor_enabled))) => {
            let reset_token = Uuid::new_v4().to_string();
            let expiry = Utc::now() + chrono::Duration::hours(1);

            // 令牌按 SHA-256 哈希落库（与 JWT/refresh 吊销口径一致）：
            // users.reset_token 可被任何能读表的主体直接构造重置链接接管账户，
            // 明文落库把备份/注入泄漏升级为账户接管；邮件中仍携带原始令牌
            if let Err(e) = sqlx::query(
                "UPDATE users SET reset_token = $1, reset_token_expiry = $2 WHERE id = $3",
            )
            .bind(foims_common::net::generate_token_hash(&reset_token))
            .bind(expiry)
            .bind(user_id)
            .execute(&conn)
            .await
            {
                foims_common::log_error!("log.auth.save_reset_token_failed", error = e);
            } else {
                let smtp_config = foims_notify::smtp::get_default_smtp_server(&conn).await;
                if let Some(ref _config) = smtp_config {
                    // ConfigProvider 返回共享槽的 Arc 快照；仅在构造链接期间持有，
                    // 不返回临时引用，也不使用 AuthProvider 的启动快照。
                    let public_url = foims_common::ConfigProvider::config(state.as_ref())
                        .server
                        .public_url
                        .clone();
                    let base_url = public_url.trim_end_matches('/');
                    let reset_link = format!("{base_url}/reset-password?token={reset_token}");
                    let email_body = format!("请点击以下链接重置密码：{reset_link}");
                    if let Err(e) =
                        foims_notify::smtp::send_email_async(&conn, &email, "密码重置", &email_body)
                            .await
                    {
                        foims_common::log_error!("log.auth.send_reset_email_failed", error = e);
                    }
                }
            }
        }
        Ok(None) => {}
        // 对外仍返回统一成功响应（防用户枚举），但 DB 错误必须记录：
        // 否则用户"收不到重置邮件"时无任何排查线索
        Err(e) => {
            foims_common::log_error!("log.auth.forgot_password_query_failed", error = e);
        }
    }

    Ok(foims_common::ok_json(
        (),
        "server.auth.forgot_password_sent",
    ))
}

/// POST /api/auth/reset-password：凭邮件令牌重置密码（令牌按哈希比对并校验
/// 1 小时有效期，无效或过期转 400；新密码过等保复杂度与历史重复检查；
/// 密码写入与历史记录同事务，成功后吊销全部令牌）。
pub async fn reset_password<P: AuthProvider>(
    State(state): State<Arc<P>>,
    AppJson(req): AppJson<ResetPasswordRequest>,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.begin().await?;

    req.validate()?;

    let user_result = sqlx::query_as::<_, (Uuid,)>(
        "SELECT id FROM users WHERE reset_token = $1 AND reset_token_expiry > NOW() FOR UPDATE",
    )
    .bind(foims_common::net::generate_token_hash(&req.token))
    .fetch_optional(&mut *tx)
    .await?;

    match user_result {
        Some((user_id,)) => {
            // 等保密码策略：复杂度 + 历史重复检查
            crate::password_policy::validate_password(&mut tx, user_id, &req.new_password).await?;

            let hashed_password = hash_password(&req.new_password).await?;

            sqlx::query(
                "UPDATE users SET password_hash = $1, reset_token = NULL, reset_token_expiry = NULL, tokens_invalidated_at = NOW(), password_changed_at = NOW() WHERE id = $2",
            )
            .bind(&hashed_password)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

            // 密码写入与历史记录同事务提交，避免「密码已生效但历史缺失」
            crate::password_policy::record_history(
                &state.pool()?.get_conn(),
                &mut tx,
                user_id,
                &hashed_password,
            )
            .await
            .map_err(AppError::from)?;

            tx.commit().await?;

            Ok(foims_common::ok_json(
                (),
                "server.auth.reset_password_success",
            ))
        }
        None => Err(AppError::Validation(msg("server.auth.reset_link_invalid"))),
    }
}

/// 自助修改密码（已登录用户；修改成功后吊销全部令牌强制重新登录）。
#[derive(Debug, serde::Deserialize, validator::Validate, ts_rs::TS)]
#[ts(export)]
pub struct ChangePasswordRequest {
    #[validate(length(min = 1, message = "server.auth.validation.password_required"))]
    pub old_password: String,
    #[validate(length(min = 8, message = "server.user.validation.password_length"))]
    #[validate(custom(
        function = "foims_models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub new_password: String,
}

/// POST /api/auth/change-password：自助修改密码（需登录，未认证 401；旧密码
/// 错误转 400 并按登录失败计入 fail2ban；用户不存在转 404；新密码过复杂度与
/// 历史检查，成功后吊销全部令牌强制重新登录）。
pub async fn change_password<P: AuthProvider>(
    State(state): State<Arc<P>>,
    auth: crate::extractor::AuthUser,
    meta: RequestMeta,
    AppJson(req): AppJson<ChangePasswordRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    let conn = state.pool()?.get_conn();
    let user_id = Uuid::parse_str(&auth.sub)
        .map_err(|e| AppError::Validation(msg("server.common.user_id_invalid").with("error", e)))?;

    let (password_hash,): (String,) =
        sqlx::query_as("SELECT password_hash FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&conn)
            .await?
            .ok_or_else(|| AppError::NotFound(msg("server.user.not_found")))?;

    let old_for_verify = req.old_password.clone();
    let hash_for_verify = password_hash;
    let valid = tokio::task::spawn_blocking(move || verify(&old_for_verify, &hash_for_verify))
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.auth.password_verify_task_failed").with("error", e))
        })?
        .map_err(|e| {
            AppError::Internal(msg("server.auth.password_verify_failed").with("error", e))
        })?;
    if !valid {
        // 旧密码错误按登录失败口径计入 fail2ban（IP + 用户维度）：
        // 否则被劫持的会话可对该端点不限速在线爆破受害者旧密码
        crate::app_fail2ban::record_login_failure(
            &meta.ip_address,
            &auth.username,
            "server.auth.old_password_incorrect",
        );
        return Err(AppError::Validation(msg(
            "server.auth.old_password_incorrect",
        )));
    }

    let hashed_password = hash_password(&req.new_password).await?;

    // 密码写入与历史记录同事务提交；先锁用户行再校验当前密码与历史，
    // 避免两个并发自助改密同时基于旧密码通过复用检查。
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    crate::password_policy::validate_password(&mut tx, user_id, &req.new_password).await?;

    sqlx::query(
        "UPDATE users SET password_hash = $1, tokens_invalidated_at = NOW(), password_changed_at = NOW(), updated_at = NOW() WHERE id = $2",
    )
    .bind(&hashed_password)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    crate::password_policy::record_history(&conn, &mut tx, user_id, &hashed_password)
        .await
        .map_err(AppError::from)?;

    tx.commit().await?;

    let details = serde_json::json!({ "username": auth.username });
    log_op_best_effort(
        &conn,
        &meta,
        "change_password",
        "user",
        Some(&user_id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.auth.password_changed"))
}
