//! 用户（users）与密码历史（password_history）表结构创建。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS users (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            username VARCHAR(50) NOT NULL,
            password_hash VARCHAR(255) NOT NULL,
            email VARCHAR(100) UNIQUE NOT NULL,
            phone VARCHAR(20),
            role VARCHAR(20) NOT NULL
                CONSTRAINT chk_users_role
                CHECK (role IN ('admin', 'sysadmin', 'secadmin', 'auditor', 'user')),
            enabled BOOLEAN NOT NULL DEFAULT TRUE,
            security_version BIGINT NOT NULL DEFAULT 0,
            auth_provider VARCHAR(20) NOT NULL DEFAULT 'local',
            oidc_issuer TEXT,
            oidc_subject TEXT,
            reset_token VARCHAR(255),
            reset_token_expiry TIMESTAMP WITH TIME ZONE,
            two_factor_secret VARCHAR(255),
            two_factor_enabled BOOLEAN NOT NULL DEFAULT FALSE,
            two_factor_verified BOOLEAN NOT NULL DEFAULT FALSE,
            two_factor_email_code VARCHAR(10),
            two_factor_email_code_expiry TIMESTAMP WITH TIME ZONE,
            tokens_invalidated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            password_changed_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            password_expiry_days INTEGER NOT NULL DEFAULT 0,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await?;

    // 用户名大小写不敏感唯一。新库直接创建；存量混合大小写由升级脚本清洗。
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_users_lower_username ON users(lower(username))",
    )
    .execute(pool)
    .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS uq_users_lower_email ON users(lower(email))")
        .execute(pool)
        .await?;
    // 仅已绑定的 OIDC 身份参与唯一约束；本地/LDAP 账户的双 NULL 不互相冲突。
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS uq_users_oidc_identity \
         ON users (oidc_issuer, oidc_subject) NULLS NOT DISTINCT \
         WHERE oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL",
    )
    .execute(pool)
    .await?;

    // 等保密码策略：历史密码哈希（改密时校验不得重复使用）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS password_history (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            password_hash VARCHAR(255) NOT NULL,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_password_history_user_id ON password_history(user_id, created_at DESC)",
    )
    .execute(pool)
    .await?;

    Ok(())
}
