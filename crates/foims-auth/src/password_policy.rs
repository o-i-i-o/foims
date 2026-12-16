//! 等保三级密码策略：复杂度与历史重复检查。
//!
//! 策略存于 `system_configs`（config_type='password_policy'），
//! 未配置时按等保三级默认值执行：长度 ≥8、含大小写字母与数字、
//! 不得与最近 5 次历史密码重复。
//!
//! 密码有效期不再属于全局策略：`users.password_expiry_days` 按用户
//! 单独设置，到期后由 `is_expired`（认证路径即时触发）与
//! `disable_expired`（定时任务批量扫描）自动禁用账户。

use chrono::Utc;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use foims_common::{AppError, msg};

/// 密码策略配置
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct PasswordPolicy {
    pub min_length: i32,
    pub require_upper: bool,
    pub require_lower: bool,
    pub require_digit: bool,
    pub require_special: bool,
    /// 历史密码重复检查条数，0 表示不检查
    pub history_count: i32,
}

impl Default for PasswordPolicy {
    fn default() -> Self {
        Self {
            min_length: 8,
            require_upper: true,
            require_lower: true,
            require_digit: true,
            require_special: false,
            history_count: 5,
        }
    }
}

/// 配置页读取：数据库不可用时展示默认策略。改密安全决策必须用
/// [`load_strict`]，不能把读取失败当成默认历史条数继续执行。
pub async fn load(pool: &PgPool) -> PasswordPolicy {
    load_strict(pool).await.unwrap_or_default()
}

/// 严格读取策略：未配置的键使用默认值，数据库错误原样向上传播。
pub async fn load_strict<'e, E>(executor: E) -> Result<PasswordPolicy, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let rows =
        sqlx::query("SELECT key, value FROM system_configs WHERE config_type = 'password_policy'")
            .fetch_all(executor)
            .await?;
    Ok(parse_policy_rows(rows))
}

fn parse_policy_rows(rows: Vec<sqlx::postgres::PgRow>) -> PasswordPolicy {
    let mut policy = PasswordPolicy::default();

    for row in rows {
        let key: String = row.get("key");
        let value: Option<String> = row.get("value");
        let Some(value) = value else { continue };
        let apply_bool = |target: &mut bool, v: &str| {
            if let Ok(parsed) = v.parse::<bool>() {
                *target = parsed;
            }
        };
        let apply_i32 = |target: &mut i32, v: &str| {
            if let Ok(parsed) = v.parse::<i32>() {
                *target = parsed.clamp(0, 36500);
            }
        };
        match key.as_str() {
            "min_length" => apply_i32(&mut policy.min_length, &value),
            "history_count" => apply_i32(&mut policy.history_count, &value),
            "require_upper" => apply_bool(&mut policy.require_upper, &value),
            "require_lower" => apply_bool(&mut policy.require_lower, &value),
            "require_digit" => apply_bool(&mut policy.require_digit, &value),
            "require_special" => apply_bool(&mut policy.require_special, &value),
            _ => {}
        }
    }
    // 下限保护：无论配置如何，长度不得低于 8（等保三级底线）
    policy.min_length = policy.min_length.max(8);
    policy
}

/// 保存策略到 system_configs
pub async fn save(pool: &PgPool, policy: &PasswordPolicy) -> Result<(), AppError> {
    let mut policy = policy.clone();
    policy.min_length = policy.min_length.max(8);
    policy.history_count = policy.history_count.clamp(0, 24);

    let items = [
        ("min_length", policy.min_length.to_string()),
        ("require_upper", policy.require_upper.to_string()),
        ("require_lower", policy.require_lower.to_string()),
        ("require_digit", policy.require_digit.to_string()),
        ("require_special", policy.require_special.to_string()),
        ("history_count", policy.history_count.to_string()),
    ];

    let mut tx = pool.begin().await?;
    for (key, value) in items {
        sqlx::query(
            "INSERT INTO system_configs (config_type, key, value)
             VALUES ('password_policy', $1, $2)
             ON CONFLICT (config_type, key) DO UPDATE SET value = $2, updated_at = NOW()",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub fn check_complexity(policy: &PasswordPolicy, password: &str) -> Result<(), AppError> {
    if (password.len() as i32) < policy.min_length {
        return Err(AppError::Validation(
            msg("server.auth.password_too_short").with("min_length", policy.min_length),
        ));
    }

    let has_upper = password.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = password.chars().any(|c| c.is_ascii_lowercase());
    let has_digit = password.chars().any(|c| c.is_ascii_digit());
    let has_special = password
        .chars()
        .any(|c| c.is_ascii_graphic() && !c.is_alphanumeric());

    let mut missing = Vec::new();
    if policy.require_upper && !has_upper {
        missing.push("upper");
    }
    if policy.require_lower && !has_lower {
        missing.push("lower");
    }
    if policy.require_digit && !has_digit {
        missing.push("digit");
    }
    if policy.require_special && !has_special {
        missing.push("special");
    }

    if missing.is_empty() {
        Ok(())
    } else {
        Err(AppError::Validation(
            msg("server.auth.password_complexity").with("missing", missing.join(",")),
        ))
    }
}

/// 在调用方事务连接上校验密码复杂度；策略读取失败时拒绝继续改密/建户。
pub async fn validate_complexity(
    conn: &mut sqlx::PgConnection,
    password: &str,
) -> Result<(), AppError> {
    let policy = load_strict(&mut *conn).await?;
    check_complexity(&policy, password)
}

/// 校验新密码：复杂度 + 与历史密码不重复。
///
/// 在调用方事务内锁定目标用户行；策略读取、当前密码与历史查询均使用同一
/// 连接，避免事务外旧读取和并发改密同时通过检查。
pub async fn validate_password(
    executor: &mut sqlx::PgConnection,
    user_id: Uuid,
    password: &str,
) -> Result<(), AppError> {
    sqlx::query("SELECT id FROM users WHERE id = $1 FOR UPDATE")
        .bind(user_id)
        .execute(&mut *executor)
        .await?;
    let policy = load_strict(&mut *executor).await?;
    check_complexity(&policy, password)?;

    if policy.history_count > 0 {
        // 当前密码始终参与比对，另取最近 N 条历史（users.created_at 早于
        // 全部历史记录，直接 UNION 排序会把当前密码挤出 LIMIT 窗口）。
        // 调用方负责 SELECT ... FOR UPDATE，确保此处读到更新后的当前密码，
        // 并串行化同一账户的并发改密。
        let mut hashes: Vec<String> =
            sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1 FOR UPDATE")
                .bind(user_id)
                .fetch_optional(&mut *executor)
                .await?
                .flatten()
                .into_iter()
                .collect();
        let history: Vec<String> = sqlx::query_scalar(
            "SELECT password_hash FROM password_history WHERE user_id = $1
             ORDER BY created_at DESC LIMIT $2",
        )
        .bind(user_id)
        .bind(policy.history_count)
        .fetch_all(&mut *executor)
        .await?;
        hashes.extend(history);

        for hash in hashes {
            if bcrypt::verify(password, &hash).unwrap_or(false) {
                return Err(AppError::Validation(msg("server.auth.password_reused")));
            }
        }
    }
    Ok(())
}

/// 记录密码历史（保留最近 history_count*2 条，防表膨胀）。
///
/// 写入在调用方传入的事务连接上执行：与密码变更同事务提交/回滚，
/// 保证「新密码生效 ⇔ 历史已记录」，失败时整体回滚并向上传播。
pub async fn record_history(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
    password_hash: &str,
) -> Result<(), AppError> {
    let policy = load_strict(&mut *conn).await?;
    // history_count=0 表示不检查历史；仍保留一条当前密码镜像供后续启用
    // 历史检查时比对，因此裁剪下限为 1 而不是 0。
    let keep = (policy.history_count.max(1) as i64) * 2;

    sqlx::query("INSERT INTO password_history (user_id, password_hash) VALUES ($1, $2)")
        .bind(user_id)
        .bind(password_hash)
        .execute(&mut *conn)
        .await?;

    sqlx::query(
        "DELETE FROM password_history WHERE user_id = $1 AND id NOT IN (
            SELECT id FROM password_history WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2
        )",
    )
    .bind(user_id)
    .bind(keep)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// 密码是否已过该用户自身设置的有效期。
///
/// 过期时自动禁用账户（status=false 并吊销令牌），使「有效期到后自动
/// 转为禁用状态」在登录/2FA/邮箱码/刷新令牌等认证路径即时生效；
/// 未设置有效期（password_expiry_days=0）或用户无记录时返回 false。
pub async fn is_expired(pool: &PgPool, user_id: Uuid) -> Result<bool, AppError> {
    let row: Option<(i32, chrono::DateTime<Utc>)> =
        sqlx::query_as("SELECT password_expiry_days, password_changed_at FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
    let Some((expiry_days, changed_at)) = row else {
        return Ok(false);
    };
    if expiry_days <= 0 || Utc::now() <= changed_at + chrono::Duration::days(expiry_days as i64) {
        return Ok(false);
    }
    // 唯一启用的 admin/secadmin 是系统最后的管理入口：不能既禁用又拒绝
    // 登录，否则只能直接改库恢复。保留其登录能力并告警，登录后应立即改密；
    // 存在其他启用管理员时仍正常执行过期禁用与拒绝。
    let other_admins: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users \
         WHERE role IN ('admin', 'secadmin') AND enabled = TRUE AND id <> $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    let is_admin: bool =
        sqlx::query_scalar("SELECT role IN ('admin', 'secadmin') FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(pool)
            .await?;
    if is_admin && other_admins == 0 {
        foims_common::log_warn!(
            "log.login.last_admin_password_expired_allow",
            user_id = user_id
        );
        return Ok(false);
    }
    // false 表示在锁内发现自己已是最后启用管理员而跳过禁用；此分支同样
    // 必须允许登录，否则并发过期检查可能留下“唯一启用但被拒绝”的账户。
    let disabled = disable_user(pool, user_id).await?;
    Ok(disabled)
}

/// 单个账户到期禁用：仅当仍处启用态时翻转状态并吊销令牌
async fn disable_user(pool: &PgPool, user_id: Uuid) -> Result<bool, AppError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(crate::user::ADMIN_MUTATION_ADVISORY_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let role: Option<String> =
        sqlx::query_scalar("SELECT role FROM users WHERE id = $1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if matches!(role.as_deref(), Some("admin" | "secadmin")) {
        let other_admins: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM users \
             WHERE role IN ('admin', 'secadmin') AND enabled = TRUE AND id <> $1",
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        if other_admins == 0 {
            // 到期策略不能绕过末位管理员保护：保留该账户启用并告警，
            // 由其他管理员先调整有效期/密码，避免系统失去管理入口。
            foims_common::log_warn!(
                "log.login.last_admin_password_expiry_skip",
                user_id = user_id
            );
            tx.rollback().await?;
            return Ok(false);
        }
    }
    let result = sqlx::query(
        "UPDATE users SET enabled = FALSE, tokens_invalidated_at = clock_timestamp(), updated_at = clock_timestamp(), security_version = security_version + 1
         WHERE id = $1 AND enabled = TRUE",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    // 仅在实际翻转状态时留痕，便于管理员追溯账户被自动禁用的原因
    let disabled = result.rows_affected() > 0;
    if disabled {
        foims_common::log_info!("log.login.password_expiry_auto_disabled", user_id = user_id);
    }
    Ok(disabled)
}

/// 逐个走同一把管理员保护锁，避免批量 UPDATE 绕过末位管理员检查。
pub async fn disable_expired(pool: &PgPool) -> Result<u64, AppError> {
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM users
         WHERE enabled = TRUE AND password_expiry_days > 0
           AND NOW() > password_changed_at + make_interval(days => password_expiry_days)
         ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let mut disabled = 0u64;
    for user_id in expired {
        if disable_user(pool, user_id).await? {
            disabled += 1;
        }
    }
    Ok(disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_policy() -> PasswordPolicy {
        PasswordPolicy::default()
    }

    #[test]
    fn 复杂度_默认策略合法与非法() {
        assert!(check_complexity(&default_policy(), "Abcdef12").is_ok());
        assert!(check_complexity(&default_policy(), "Abcdef12345!@").is_ok());

        // 过短
        let err = check_complexity(&default_policy(), "Ab1").unwrap_err();
        let AppError::Validation(m) = err else {
            panic!("应为校验错误");
        };
        assert_eq!(m.key(), "server.auth.password_too_short");

        // 缺少大写与数字
        let err = check_complexity(&default_policy(), "onlylowercase").unwrap_err();
        let AppError::Validation(m) = err else {
            panic!("应为校验错误");
        };
        assert_eq!(m.key(), "server.auth.password_complexity");
    }

    #[test]
    fn 复杂度_特殊字符要求() {
        let mut policy = default_policy();
        policy.require_special = true;
        assert!(check_complexity(&policy, "Abcdef12!").is_ok());
        assert!(check_complexity(&policy, "Abcdef12").is_err());
    }

    #[tokio::test]
    async fn 数据库自定义历史条数控制事务内裁剪() {
        let Some(db) = crate::test_db::TestDb::connect("history_keep").await else {
            return;
        };
        db.create_user_tables().await;
        db.set_history_count(2).await;
        let user_id = Uuid::new_v4();
        db.insert_user(user_id).await;

        // 可重复读事务在外部把策略改为 20 前建立快照。record_history 必须
        // 使用该事务连接看到的 history_count=2；若另取池连接会保留 40 条。
        let mut tx = db.pool().begin().await.expect("开启事务");
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await
            .expect("设置可重复读");
        sqlx::query("SELECT 1")
            .execute(&mut *tx)
            .await
            .expect("建立事务快照");
        db.set_history_count(20).await;
        for index in 0..5 {
            // 预先放入 5 条；同一事务内时间戳相同不影响只断言保留数量。
            sqlx::query("INSERT INTO password_history (user_id, password_hash) VALUES ($1, $2)")
                .bind(user_id)
                .bind(format!("old-{index}"))
                .execute(&mut *tx)
                .await
                .expect("插入历史");
        }
        record_history(&mut tx, user_id, "new-hash")
            .await
            .expect("同事务记录并裁剪历史");
        tx.commit().await.expect("提交事务");

        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM password_history WHERE user_id = $1")
                .bind(user_id)
                .fetch_one(db.pool())
                .await
                .expect("统计历史");
        assert_eq!(count, 4, "history_count=2 时应保留最近 4 条");
        db.cleanup().await;
    }

    #[tokio::test]
    async fn 数据库策略读取错误向上传播且不写入历史() {
        let Some(db) = crate::test_db::TestDb::connect("history_error").await else {
            return;
        };
        db.create_user_tables().await;
        let user_id = Uuid::new_v4();
        db.insert_user(user_id).await;
        sqlx::query("DROP TABLE system_configs")
            .execute(db.pool())
            .await
            .expect("删除策略表制造 SQL 错误");

        let mut tx = db.pool().begin().await.expect("开启事务");
        let result = record_history(&mut tx, user_id, "must-not-persist").await;
        assert!(
            matches!(result, Err(AppError::Database(_))),
            "策略表读取失败必须返回数据库错误，实际为 {result:?}"
        );
        tx.rollback().await.expect("回滚事务");
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM password_history WHERE user_id = $1")
                .bind(user_id)
                .fetch_one(db.pool())
                .await
                .expect("统计历史");
        assert_eq!(count, 0, "读取策略失败后不得继续插入历史");
        db.cleanup().await;
    }

    #[test]
    fn 长度下限保护() {
        let mut policy = default_policy();
        policy.min_length = 4;
        assert_eq!(policy.min_length, 4);
        // 保存路径会钳制；直接调用 check 时以传入值为准
        assert!(check_complexity(&policy, "Ab12").is_ok());
    }
}
