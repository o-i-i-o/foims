//! LDAP/SSO 外部账户查找、自动建户与并发唯一冲突处理。

use chrono::{DateTime, Utc};
use uuid::Uuid;

use foims_common::AppError;
use foims_common::crypto::hash_password;
use foims_common::msg;
use foims_models::{normalize_email, normalize_username};

/// 外部账户第二因素的完成状态；未启用 2FA 时不要求 Verified。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TwoFactorStatus {
    Pending,
    Verified,
}

pub(crate) struct ExternalUser {
    pub(crate) id: Uuid,
    pub(crate) username: String,
    pub(crate) email: String,
    pub(crate) phone: Option<String>,
    pub(crate) role: String,
    pub(crate) enabled: bool,
    pub(crate) two_factor_enabled: bool,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

/// 外部认证（LDAP/SSO）用户查找或自动建户：
/// - 本地账户（auth_provider='local'）不允许外部登录接管；
/// - 同 provider 已存在 → 复用并同步邮箱；
/// - 不存在 → 以随机不可用密码哈希建户（仅能通过对应外部方式登录）。
pub(crate) async fn find_or_create_external_user(
    conn: &sqlx::PgPool,
    provider: &str,
    username: &str,
    email: Option<&str>,
    default_role: &str,
) -> Result<ExternalUser, AppError> {
    let username = normalize_username(username);
    if username.len() < 3 || username.len() > 50 {
        return Err(AppError::Validation(msg(
            "server.auth.external_username_invalid",
        )));
    }

    if let Some(row) = sqlx::query_as::<
        sqlx::Postgres,
        (
            Uuid,
            String,
            String,
            Option<String>,
            String,
            bool,
            bool,
            String,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, email, phone, role, enabled, two_factor_enabled, auth_provider, created_at, updated_at
           FROM users WHERE lower(username) = $1",
    )
    .bind(&username)
    .fetch_optional(conn)
    .await?
    {
        let (id, db_username, mut db_email, phone, role, enabled, two_factor_enabled, auth_provider, created_at, updated_at) = row;
        if auth_provider != provider {
            return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
        }
        // 同步外部侧邮箱变化（统一 trim+lower；唯一冲突或同步失败保留原值
        // 并告警，外部账户仍可正常登录，不让邮箱属性阻断认证）
        if let Some(new_email) = email.map(normalize_email)
            && new_email != db_email
        {
            match sqlx::query("UPDATE users SET email = $2, updated_at = NOW() WHERE id = $1")
                .bind(id)
                .bind(&new_email)
                .execute(conn)
                .await
            {
                Ok(_) => db_email = new_email,
                Err(e) => {
                    foims_common::log_warn!("log.auth.external_email_sync_failed", error = e);
                }
            }
        }
        return Ok(ExternalUser {
            id,
            username: db_username,
            email: db_email,
            phone,
            role,
            enabled,
            two_factor_enabled,
            created_at,
            updated_at,
        });
    }

    // 角色合法性兜底（配置更新时已校验，此处防御性重验）
    let role = if foims_models::validate_role(default_role).is_ok() {
        default_role.to_string()
    } else {
        "user".to_string()
    };

    // 随机 32 字节口令的哈希：外部账户无本地密码，该哈希永不匹配任何用户输入
    let random_secret = {
        use rand::Rng;
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        hex::encode(bytes)
    };
    let password_hash = hash_password(&random_secret).await?;

    let email_value = email
        .filter(|e| e.contains('@'))
        .map(normalize_email)
        .unwrap_or_else(|| normalize_email(&format!("{username}@{provider}.invalid")));

    let inserted = sqlx::query_as::<
        sqlx::Postgres,
        (
            Uuid,
            String,
            String,
            String,
            bool,
            bool,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "INSERT INTO users (username, password_hash, email, role, enabled, auth_provider)
         VALUES ($1, $2, $3, $4, TRUE, $5)
         RETURNING id, username, email, role, enabled, two_factor_enabled, created_at, updated_at",
    )
    .bind(&username)
    .bind(&password_hash)
    .bind(&email_value)
    .bind(&role)
    .bind(provider)
    .fetch_one(conn)
    .await;

    match inserted {
        Ok((id, username, email, role, enabled, two_factor_enabled, created_at, updated_at)) => {
            foims_common::log_info!(
                "log.auth.external_user_created",
                username = username,
                provider = provider
            );
            Ok(ExternalUser {
                id,
                username,
                email,
                // 新建外部账户无手机号
                phone: None,
                role,
                enabled,
                two_factor_enabled,
                created_at,
                updated_at,
            })
        }
        Err(e) => {
            let Some(db_error) = e.as_database_error() else {
                return Err(e.into());
            };
            if !db_error.is_unique_violation() {
                return Err(e.into());
            }

            // 约束名由 PostgreSQL 唯一索引/约束提供，禁止用错误文案猜测。
            // username 冲突说明并发首登的另一事务已建号，必须重查并复用；
            // 不能拿相同用户名再次 INSERT。
            let conflict = classify_external_unique_constraint(db_error.constraint());
            if conflict == ExternalUniqueConflict::Username {
                let existing = find_external_user_by_username(conn, &username).await?;
                if let Some((user, existing_provider)) = existing {
                    if existing_provider != provider {
                        return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
                    }
                    return Ok(user);
                }
                // 唯一冲突后按相同键仍查不到：可能是并发事务回滚或约束名
                // 非预期，返回明确冲突而不是盲目重试。
                return Err(AppError::Conflict(msg("server.user.username_exists")));
            }

            // 仅 email 冲突才允许使用占位邮箱重试一次；第二次若仍冲突，
            // 不再假定冲突类型，直接向上返回明确错误。
            if conflict != ExternalUniqueConflict::Email {
                return Err(AppError::Conflict(msg("server.db.conflict")));
            }
            let placeholder = normalize_email(&format!("{username}@{provider}.invalid"));
            let second_insert = sqlx::query_as::<
                sqlx::Postgres,
                (
                    Uuid,
                    String,
                    String,
                    String,
                    bool,
                    bool,
                    DateTime<Utc>,
                    DateTime<Utc>,
                ),
            >(
                "INSERT INTO users (username, password_hash, email, role, enabled, auth_provider)
                 VALUES ($1, $2, $3, $4, TRUE, $5)
                 RETURNING id, username, email, role, enabled, two_factor_enabled, created_at, updated_at",
            )
            .bind(&username)
            .bind(&password_hash)
            .bind(&placeholder)
            .bind(&role)
            .bind(provider)
            .fetch_one(conn)
            .await;

            match second_insert {
                Ok((
                    id,
                    username,
                    email,
                    role,
                    enabled,
                    two_factor_enabled,
                    created_at,
                    updated_at,
                )) => {
                    foims_common::log_warn!(
                        "log.auth.external_email_conflict",
                        username = username,
                        email = placeholder
                    );
                    Ok(ExternalUser {
                        id,
                        username,
                        email,
                        phone: None,
                        role,
                        enabled,
                        two_factor_enabled,
                        created_at,
                        updated_at,
                    })
                }
                Err(second_error) => {
                    if second_error
                        .as_database_error()
                        .is_some_and(|err| err.is_unique_violation())
                    {
                        foims_common::log_warn!(
                            "log.auth.external_placeholder_conflict",
                            username = username,
                            constraint = second_error
                                .as_database_error()
                                .and_then(|err| err.constraint())
                                .unwrap_or("unknown")
                        );
                        let conflict = classify_external_unique_constraint(
                            second_error
                                .as_database_error()
                                .and_then(|err| err.constraint()),
                        );
                        let message = match conflict {
                            ExternalUniqueConflict::Username => msg("server.user.username_exists"),
                            ExternalUniqueConflict::Email => msg("server.user.email_exists"),
                            ExternalUniqueConflict::Other => msg("server.db.conflict"),
                        };
                        return Err(AppError::Conflict(message));
                    }
                    Err(second_error.into())
                }
            }
        }
    }
}

/// 唯一约束竞争后重查外部账户；返回账户与其认证方式供调用方校验归属。
async fn find_external_user_by_username(
    conn: &sqlx::PgPool,
    username: &str,
) -> Result<Option<(ExternalUser, String)>, AppError> {
    let row = sqlx::query_as::<
        sqlx::Postgres,
        (
            Uuid,
            String,
            String,
            Option<String>,
            String,
            bool,
            bool,
            String,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "SELECT id, username, email, phone, role, enabled, two_factor_enabled, auth_provider, created_at, updated_at \
         FROM users WHERE lower(username) = $1",
    )
    .bind(username)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(
        |(
            id,
            username,
            email,
            phone,
            role,
            enabled,
            two_factor_enabled,
            auth_provider,
            created_at,
            updated_at,
        )| {
            (
                ExternalUser {
                    id,
                    username,
                    email,
                    phone,
                    role,
                    enabled,
                    two_factor_enabled,
                    created_at,
                    updated_at,
                },
                auth_provider,
            )
        },
    ))
}

/// 将 23505 的约束名归类为外部首登冲突；未知约束不得默认按邮箱处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalUniqueConflict {
    Username,
    Email,
    Other,
}

pub(crate) fn classify_external_unique_constraint(
    constraint: Option<&str>,
) -> ExternalUniqueConflict {
    match constraint {
        Some(name) if name.contains("username") => ExternalUniqueConflict::Username,
        Some(name) if name.contains("email") => ExternalUniqueConflict::Email,
        _ => ExternalUniqueConflict::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 外部首登唯一冲突按约束名分类() {
        assert_eq!(
            classify_external_unique_constraint(Some("users_username_key")),
            ExternalUniqueConflict::Username
        );
        assert_eq!(
            classify_external_unique_constraint(Some("users_email_key")),
            ExternalUniqueConflict::Email
        );
        assert_eq!(
            classify_external_unique_constraint(Some("some_other_key")),
            ExternalUniqueConflict::Other
        );
        assert_eq!(
            classify_external_unique_constraint(None),
            ExternalUniqueConflict::Other
        );
    }
}
