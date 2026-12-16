//! LDAP/SSO 外部账户查找、自动建户与并发唯一冲突处理。

use chrono::{DateTime, Utc};
use sqlx::PgPool;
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
    pub(crate) security_version: i64,
    pub(crate) two_factor_enabled: bool,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

type ExternalUserRow = (
    Uuid,
    String,
    String,
    Option<String>,
    String,
    bool,
    bool,
    String,
    Option<String>,
    Option<String>,
    i64,
    DateTime<Utc>,
    DateTime<Utc>,
);

const EXTERNAL_USER_COLUMNS: &str = "id, username, email, phone, role, enabled, \
     two_factor_enabled, auth_provider, oidc_issuer, oidc_subject, security_version, created_at, updated_at";

struct ExternalUserRecord {
    user: ExternalUser,
    auth_provider: String,
    oidc_issuer: Option<String>,
    oidc_subject: Option<String>,
}

impl From<ExternalUserRow> for ExternalUserRecord {
    fn from(row: ExternalUserRow) -> Self {
        let (
            id,
            username,
            email,
            phone,
            role,
            enabled,
            two_factor_enabled,
            auth_provider,
            oidc_issuer,
            oidc_subject,
            security_version,
            created_at,
            updated_at,
        ) = row;
        Self {
            user: ExternalUser {
                id,
                username,
                email,
                phone,
                role,
                enabled,
                security_version,
                two_factor_enabled,
                created_at,
                updated_at,
            },
            auth_provider,
            oidc_issuer,
            oidc_subject,
        }
    }
}

fn validate_external_username(username: &str) -> Result<String, AppError> {
    let username = normalize_username(username);
    if username.len() < 3 || username.len() > 50 {
        return Err(AppError::Validation(msg(
            "server.auth.external_username_invalid",
        )));
    }
    Ok(username)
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
    let username = validate_external_username(username)?;

    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT ");
    query
        .push(EXTERNAL_USER_COLUMNS)
        .push(" FROM users WHERE lower(username) = ")
        .push_bind(&username);
    if let Some(row) = query
        .build_query_as::<ExternalUserRow>()
        .fetch_optional(conn)
        .await?
    {
        let record = ExternalUserRecord::from(row);
        let ExternalUserRecord {
            mut user,
            auth_provider,
            ..
        } = record;
        if auth_provider != provider {
            return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
        }
        sync_external_email(conn, &mut user, email).await;
        return Ok(user);
    }

    let role = validate_new_external_role(default_role)?;

    let password_hash = random_external_password_hash().await?;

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
            i64,
            DateTime<Utc>,
            DateTime<Utc>,
        ),
    >(
        "INSERT INTO users (username, password_hash, email, role, enabled, auth_provider)
         VALUES ($1, $2, $3, $4, TRUE, $5)
         RETURNING id, username, email, role, enabled, two_factor_enabled, security_version, created_at, updated_at",
    )
    .bind(&username)
    .bind(&password_hash)
    .bind(&email_value)
    .bind(&role)
    .bind(provider)
    .fetch_one(conn)
    .await;

    match inserted {
        Ok((
            id,
            username,
            email,
            role,
            enabled,
            two_factor_enabled,
            security_version,
            created_at,
            updated_at,
        )) => {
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
                security_version,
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
                    i64,
                    DateTime<Utc>,
                    DateTime<Utc>,
                ),
            >(
                "INSERT INTO users (username, password_hash, email, role, enabled, auth_provider)
                 VALUES ($1, $2, $3, $4, TRUE, $5)
                 RETURNING id, username, email, role, enabled, two_factor_enabled, security_version, created_at, updated_at",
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
                    security_version,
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
                        security_version,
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

/// OIDC 先按稳定主体认证，只有未绑定的存量同名 SSO 账户允许一次性认领。
pub(crate) async fn find_or_create_oidc_user(
    pool: &PgPool,
    issuer: &str,
    subject: &str,
    username: &str,
    email: Option<&str>,
    default_role: &str,
) -> Result<ExternalUser, AppError> {
    if subject.trim().is_empty() {
        return Err(AppError::Unauthorized(msg("server.sso.id_token_invalid")));
    }
    // 已绑定主体不依赖 IdP 当前用户名；先按 subject 命中，避免改名后被
    // 本系统的用户名长度/字符规则挡在门外。
    let username = normalize_username(username);
    let mut tx = pool.begin().await?;
    if let Some(row) = oidc_user_by_subject(&mut tx, issuer, subject).await? {
        let record = ExternalUserRecord::from(row);
        tx.commit().await?;
        let mut user = record.user;
        sync_external_email(pool, &mut user, email).await;
        return Ok(user);
    }

    let username = validate_external_username(&username)?;
    let named = oidc_user_by_username_for_update(&mut tx, &username).await?;

    if let Some(row) = named {
        let record = ExternalUserRecord::from(row);
        if record.auth_provider != "sso" {
            return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
        }
        if classify_oidc_binding(
            record.oidc_issuer.as_deref(),
            record.oidc_subject.as_deref(),
            issuer,
            subject,
        )? == OidcBinding::Bind
        {
            bind_oidc_subject(&mut tx, record.user.id, issuer, subject).await?;
        }
        tx.commit().await?;
        let mut user = record.user;
        sync_external_email(pool, &mut user, email).await;
        return Ok(user);
    }

    let role = validate_new_external_role(default_role)?;
    let password_hash = random_external_password_hash().await?;
    let email_value = external_email(&username, "sso", email);
    let inserted = insert_oidc_user(
        &mut tx,
        &username,
        &password_hash,
        &email_value,
        &role,
        issuer,
        subject,
    )
    .await;

    match inserted {
        Ok(row) => {
            tx.commit().await?;
            let mut user = ExternalUserRecord::from(row).user;
            sync_external_email(pool, &mut user, email).await;
            Ok(user)
        }
        Err(error) => {
            // PostgreSQL 的唯一冲突会中止事务；必须回滚后才能重查优胜事务。
            tx.rollback().await?;
            let email_conflict = oidc_email_unique_conflict(&error);
            let user = if email_conflict {
                let placeholder = normalize_email(&format!("{username}@sso.invalid"));
                let mut retry_tx = pool.begin().await?;
                match insert_oidc_user(
                    &mut retry_tx,
                    &username,
                    &password_hash,
                    &placeholder,
                    &role,
                    issuer,
                    subject,
                )
                .await
                {
                    Ok(row) => {
                        retry_tx.commit().await?;
                        ExternalUserRecord::from(row).user
                    }
                    Err(retry_error) => {
                        retry_tx.rollback().await?;
                        recover_oidc_insert_conflict(pool, issuer, subject, &username, retry_error)
                            .await?
                    }
                }
            } else {
                recover_oidc_insert_conflict(pool, issuer, subject, &username, error).await?
            };
            let mut user = user;
            sync_external_email(pool, &mut user, email).await;
            Ok(user)
        }
    }
}

async fn insert_oidc_user(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    username: &str,
    password_hash: &str,
    email: &str,
    role: &str,
    issuer: &str,
    subject: &str,
) -> Result<ExternalUserRow, sqlx::Error> {
    sqlx::query_as::<_, ExternalUserRow>(
        "INSERT INTO users (username, password_hash, email, role, enabled, auth_provider, oidc_issuer, oidc_subject) \
         VALUES ($1, $2, $3, $4, TRUE, 'sso', $5, $6) \
         RETURNING id, username, email, phone, role, enabled, two_factor_enabled, auth_provider, \
                   oidc_issuer, oidc_subject, security_version, created_at, updated_at",
    )
    .bind(username)
    .bind(password_hash)
    .bind(email)
    .bind(role)
    .bind(issuer)
    .bind(subject)
    .fetch_one(&mut **tx)
    .await
}

fn oidc_email_unique_conflict(error: &sqlx::Error) -> bool {
    error.as_database_error().is_some_and(|db_error| {
        db_error.is_unique_violation()
            && classify_external_unique_constraint(db_error.constraint())
                == ExternalUniqueConflict::Email
    })
}

async fn oidc_user_by_subject(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    issuer: &str,
    subject: &str,
) -> Result<Option<ExternalUserRow>, sqlx::Error> {
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT ");
    query
        .push(EXTERNAL_USER_COLUMNS)
        .push(" FROM users WHERE auth_provider = 'sso' AND oidc_issuer = ")
        .push_bind(issuer)
        .push(" AND oidc_subject = ")
        .push_bind(subject);
    query
        .build_query_as::<ExternalUserRow>()
        .fetch_optional(&mut **tx)
        .await
}

async fn oidc_user_by_username_for_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    username: &str,
) -> Result<Option<ExternalUserRow>, sqlx::Error> {
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT ");
    query
        .push(EXTERNAL_USER_COLUMNS)
        .push(" FROM users WHERE lower(username) = ")
        .push_bind(username)
        .push(" FOR UPDATE");
    query
        .build_query_as::<ExternalUserRow>()
        .fetch_optional(&mut **tx)
        .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OidcBinding {
    Bind,
    Matched,
}

fn classify_oidc_binding(
    bound_issuer: Option<&str>,
    bound_subject: Option<&str>,
    issuer: &str,
    subject: &str,
) -> Result<OidcBinding, AppError> {
    match (bound_issuer, bound_subject) {
        (None, None) => Ok(OidcBinding::Bind),
        (Some(bound_issuer), Some(bound_subject))
            if bound_issuer == issuer && bound_subject == subject =>
        {
            Ok(OidcBinding::Matched)
        }
        // 同名账户已属于其他主体，或历史数据只有半组标识：都不能接管/覆盖。
        _ => Err(AppError::Conflict(msg("server.auth.provider_mismatch"))),
    }
}

async fn bind_oidc_subject(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: Uuid,
    issuer: &str,
    subject: &str,
) -> Result<(), AppError> {
    let result = sqlx::query(
        "UPDATE users SET oidc_issuer = $2, oidc_subject = $3, updated_at = NOW() \
         WHERE id = $1 AND oidc_issuer IS NULL AND oidc_subject IS NULL",
    )
    .bind(user_id)
    .bind(issuer)
    .bind(subject)
    .execute(&mut **tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
    }
    Ok(())
}

/// 插入竞争后只接受“同一 subject 已建户”或“未绑定同名 SSO 首次认领”；
/// 其他唯一冲突（包括 subject 已属于别人）绝不自动改绑。
async fn recover_oidc_insert_conflict(
    pool: &PgPool,
    issuer: &str,
    subject: &str,
    username: &str,
    error: sqlx::Error,
) -> Result<ExternalUser, AppError> {
    if !error
        .as_database_error()
        .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
    {
        return Err(error.into());
    }

    let mut tx = pool.begin().await?;
    if let Some(row) = oidc_user_by_subject(&mut tx, issuer, subject).await? {
        tx.commit().await?;
        return Ok(ExternalUserRecord::from(row).user);
    }
    let named = oidc_user_by_username_for_update(&mut tx, username).await?;
    let Some(row) = named else {
        return Err(AppError::Conflict(msg("server.db.conflict")));
    };
    let record = ExternalUserRecord::from(row);
    if record.auth_provider != "sso" {
        return Err(AppError::Conflict(msg("server.auth.provider_mismatch")));
    }
    if classify_oidc_binding(
        record.oidc_issuer.as_deref(),
        record.oidc_subject.as_deref(),
        issuer,
        subject,
    )? == OidcBinding::Bind
    {
        bind_oidc_subject(&mut tx, record.user.id, issuer, subject).await?;
    }
    tx.commit().await?;
    Ok(record.user)
}

fn external_email(username: &str, provider: &str, email: Option<&str>) -> String {
    email
        .filter(|value| value.contains('@'))
        .map(normalize_email)
        .unwrap_or_else(|| normalize_email(&format!("{username}@{provider}.invalid")))
}

/// 邮箱同步失败不阻断外部认证，也不回滚已经完成的主体绑定。
async fn sync_external_email(conn: &PgPool, user: &mut ExternalUser, email: Option<&str>) {
    let Some(new_email) = email.map(normalize_email) else {
        return;
    };
    if new_email == user.email {
        return;
    }
    match sqlx::query_scalar::<_, i64>(
        "UPDATE users SET email = $2, updated_at = NOW(), security_version = security_version + 1 \
         WHERE id = $1 RETURNING security_version",
    )
    .bind(user.id)
    .bind(&new_email)
    .fetch_one(conn)
    .await
    {
        Ok(security_version) => {
            user.email = new_email;
            user.security_version = security_version;
        }
        Err(e) => foims_common::log_warn!("log.auth.external_email_sync_failed", error = e),
    }
}

/// 外部账户使用随机且不可用于本地登录的口令哈希。
async fn random_external_password_hash() -> Result<String, AppError> {
    use rand::Rng;
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    hash_password(&hex::encode(bytes)).await
}

/// 首次建户角色兜底：admin 明确拒绝，其他非法角色返回校验错误，均不静默降级。
pub(crate) fn validate_new_external_role(default_role: &str) -> Result<String, AppError> {
    if default_role == "admin" {
        return Err(AppError::Forbidden(msg(
            "server.user.admin_role_admin_only",
        )));
    }
    foims_models::validate_role(default_role)
        .map_err(|_| AppError::Validation(msg("server.user.validation.role_invalid")))?;
    Ok(default_role.to_string())
}

/// 唯一约束竞争后重查外部账户；返回账户与其认证方式供调用方校验归属。
async fn find_external_user_by_username(
    conn: &sqlx::PgPool,
    username: &str,
) -> Result<Option<(ExternalUser, String)>, AppError> {
    let mut query = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT ");
    query
        .push(EXTERNAL_USER_COLUMNS)
        .push(" FROM users WHERE lower(username) = ")
        .push_bind(username);
    let row = query
        .build_query_as::<ExternalUserRow>()
        .fetch_optional(conn)
        .await?;
    Ok(row.map(|row| {
        let record = ExternalUserRecord::from(row);
        (record.user, record.auth_provider)
    }))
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
    fn 外部建户拒绝_admin且其他合法角色不变() {
        let error =
            validate_new_external_role("admin").expect_err("admin 不得作为外部建户默认角色");
        assert_eq!(error.status_code(), axum::http::StatusCode::FORBIDDEN);
        assert_eq!(error.message().key(), "server.user.admin_role_admin_only");
        for role in ["user", "auditor", "secadmin", "sysadmin"] {
            assert_eq!(
                validate_new_external_role(role)
                    .unwrap_or_else(|error| panic!("合法角色 {role} 应通过: {error}")),
                role
            );
        }
        assert!(validate_new_external_role("guest").is_err());
    }

    #[test]
    fn oidc同名账户只允许首次绑定或同一主体() {
        assert_eq!(
            classify_oidc_binding(None, None, "https://idp.example.com", "sub-1")
                .unwrap_or_else(|error| panic!("未绑定存量账户应可首次认领: {error}")),
            OidcBinding::Bind
        );
        assert_eq!(
            classify_oidc_binding(
                Some("https://idp.example.com"),
                Some("sub-1"),
                "https://idp.example.com",
                "sub-1"
            )
            .unwrap_or_else(|error| panic!("同一主体应直接命中: {error}")),
            OidcBinding::Matched
        );

        for (issuer, subject) in [
            (Some("https://idp.example.com"), Some("sub-2")),
            (Some("https://other.example.com"), Some("sub-1")),
            (Some("https://idp.example.com"), None),
            (None, Some("sub-1")),
        ] {
            let error = classify_oidc_binding(issuer, subject, "https://idp.example.com", "sub-1")
                .expect_err("其他主体或半绑定标识必须拒绝");
            assert_eq!(error.status_code(), axum::http::StatusCode::CONFLICT);
        }
    }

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
