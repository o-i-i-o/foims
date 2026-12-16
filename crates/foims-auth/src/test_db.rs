//! 可选 PostgreSQL 集成测试环境：仅在 FOIMS_TEST_DATABASE_URL 显式提供时运行。
//! 每个用例使用独立 schema，结束后删除；普通 cargo test 不依赖数据库。

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::str::FromStr;
use uuid::Uuid;

pub(crate) struct TestDb {
    pool: PgPool,
    schema: String,
}

impl TestDb {
    pub(crate) async fn connect(test_name: &str) -> Option<Self> {
        let url = std::env::var("FOIMS_TEST_DATABASE_URL").ok()?;
        let options = PgConnectOptions::from_str(&url)
            .unwrap_or_else(|error| panic!("解析 FOIMS_TEST_DATABASE_URL 失败: {error}"));
        let admin_pool = PgPool::connect_with(options.clone())
            .await
            .unwrap_or_else(|error| panic!("无法连接 FOIMS_TEST_DATABASE_URL: {error}"));
        let schema = format!("foims_test_{test_name}_{}", Uuid::new_v4().simple());
        // schema 仅由固定测试名与 UUID 组成，不含外部输入。
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin_pool)
            .await
            .unwrap_or_else(|error| panic!("创建测试 schema 失败: {error}"));
        admin_pool.close().await;

        let schema_for_connection = schema.clone();
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .after_connect(move |conn, _meta| {
                let schema = schema_for_connection.clone();
                Box::pin(async move {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "SET search_path TO {schema}, public"
                    )))
                    .execute(&mut *conn)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await
            .unwrap_or_else(|error| panic!("连接独立测试 schema 失败: {error}"));
        Some(Self { pool, schema })
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub(crate) async fn cleanup(&self) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {} CASCADE",
            self.schema
        )))
            .execute(&self.pool)
            .await
            .expect("清理测试 schema");
        self.pool.close().await;
    }

    pub(crate) async fn create_user_tables(&self) {
        sqlx::query(
            "CREATE TABLE users (
                id UUID PRIMARY KEY,
                username TEXT NOT NULL,
                password_hash TEXT,
                email TEXT NOT NULL,
                phone TEXT,
                role TEXT NOT NULL DEFAULT 'user',
                enabled BOOLEAN NOT NULL DEFAULT TRUE,
                security_version BIGINT NOT NULL DEFAULT 0,
                password_changed_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                password_expiry_days INTEGER NOT NULL DEFAULT 0,
                tokens_invalidated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )",
        )
        .execute(self.pool())
        .await
        .expect("创建 users 测试表");
        sqlx::query(
            "CREATE TABLE password_history (
                id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
                user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                password_hash TEXT NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )",
        )
        .execute(self.pool())
        .await
        .expect("创建 password_history 测试表");
        sqlx::query(
            "CREATE TABLE system_configs (
                config_type TEXT NOT NULL,
                key TEXT NOT NULL,
                value TEXT,
                UNIQUE(config_type, key)
            )",
        )
        .execute(self.pool())
        .await
        .expect("创建 system_configs 测试表");
    }

    pub(crate) async fn insert_user(&self, id: Uuid) {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, email)
             VALUES ($1, $2, 'test-password-hash', $3)",
        )
        .bind(id)
        .bind(format!("user_{}", id.simple()))
        .bind(format!("{}@example.invalid", id.simple()))
        .execute(self.pool())
        .await
        .expect("插入测试用户");
    }

    pub(crate) async fn set_history_count(&self, count: i32) {
        sqlx::query(
            "INSERT INTO system_configs (config_type, key, value)
             VALUES ('password_policy', 'history_count', $1)
             ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(count.to_string())
        .execute(self.pool())
        .await
        .expect("写入 history_count");
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        // 测试正常路径显式 cleanup；panic 时尽力异步清理隔离 schema。
        let pool = self.pool.clone();
        let schema = self.schema.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP SCHEMA IF EXISTS {schema} CASCADE"
                )))
                .execute(&pool)
                    .await;
                pool.close().await;
            });
        }
    }
}
