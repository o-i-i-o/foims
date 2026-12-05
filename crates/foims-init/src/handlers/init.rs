//! 初始化执行接口（建库建表、初始管理员）。

use std::sync::Arc;

use axum::extract::{Json, State};
use axum::response::Response;
use foims_common::msg;
use uuid::Uuid;
use validator::Validate;

use super::acquire_database_operation_lock;
use crate::check::{check_required_tables_exist, validate_table_columns};
use crate::config::update_config_enabled;
use crate::connection::ensure_database_and_schema;
use crate::context::InitContext;
use crate::error::InitError;
use crate::schema::create_tables;
use crate::types::InitRequest;
use crate::utils::hash_password;
use crate::verification::verify_code;
use foims_common::ok_json;

/// 初始化建户专用 advisory lock key（"FOIMS" 魔数 + 序号 1）
const INIT_ADMIN_LOCK_KEY: i64 = 0x464F_494D_5300_0001;

/// POST /api/init：完成初始化并创建首个管理员（仅 init 模式开放，关闭时
/// 403；验证码失败、入参校验失败或库中已有用户数据均 400；建库建表、
/// 建户与回写配置失败 500；成功即翻转 init 开关并武装一次性重启许可）。
pub async fn init_system(
    State(ctx): State<Arc<InitContext>>,
    Json(mut req): Json<InitRequest>,
) -> Result<Response, InitError> {
    // 与用户创建路径一致：先规范化再校验，避免首尾空格影响长度/邮箱判断，
    // 也保证写入值与后续 lower(username)/lower(email) 登录口径一致。
    req.username = req.username.trim().to_lowercase();
    req.email = req.email.trim().to_lowercase();
    req.validate()?;

    if !ctx.init_enabled() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }

    if let Err(e) = verify_code(&req.verification) {
        return Err(InitError::Validation(e));
    }

    // 建表/结构校验与后续建户均在同一破坏性操作临界区内完成。
    let _database_operation_guard = acquire_database_operation_lock().await;

    let pool = match ensure_database_and_schema(&ctx.db_config()).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    if !check_required_tables_exist(&pool).await
        && let Err(e) = create_tables(&pool).await
    {
        return Err(InitError::Internal(
            msg("server.init.db.create_tables_failed").with("error", e),
        ));
    }

    // CREATE TABLE IF NOT EXISTS 不会给旧表补列：即使表、视图和索引齐全，
    // 也必须逐列核对；缺列时返回具体表/列消息，而不是继续创建管理员。
    if let Err(e) = validate_table_columns(&pool).await {
        return Err(InitError::Validation(e));
    }

    let password_hash = hash_password(&req.password).await?;
    let user_id = Uuid::new_v4();

    foims_common::log_info!(
        "log.init.creating_admin",
        id = user_id,
        username = req.username,
        email = req.email,
        role = req.role
    );

    // 建户检查与插入放进同一事务并持有 advisory lock：
    // 否则并发调用可在 COUNT 检查后各自插入，创建出多个管理员（I-4）
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            return Err(InitError::Database(
                msg("server.init.db.query_failed").with("error", e),
            ));
        }
    };

    // pg_advisory_xact_lock 返回 VOID，须用 execute 丢弃输出；
    // 按 i64 标量解码会因类型不匹配失败（与 user.rs 的锁获取方式一致）
    if let Err(e) = sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(INIT_ADMIN_LOCK_KEY)
        .execute(&mut *tx)
        .await
    {
        return Err(InitError::Database(
            msg("server.init.db.query_failed").with("error", e),
        ));
    }

    let count: i64 = match sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *tx)
        .await
    {
        Ok(count) => count,
        Err(e) => {
            return Err(InitError::Database(
                msg("server.init.db.query_failed").with("error", e),
            ));
        }
    };

    if count > 0 {
        return Err(InitError::Validation(msg("server.init.db.has_user_data")));
    }

    let username = req.username.clone();
    let email = req.email.clone();
    if let Err(e) = sqlx::query(
        r"INSERT INTO users (id, username, password_hash, email, role, enabled)
               VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(user_id)
    .bind(&username)
    .bind(&password_hash)
    .bind(&email)
    .bind(&req.role)
    .bind(true)
    .execute(&mut *tx)
    .await
    {
        foims_common::log_error!("log.init.admin_create_failed", error = e);
        return Err(InitError::Internal(
            msg("server.init.admin_create_failed").with("error", e),
        ));
    }

    if let Err(e) = tx.commit().await {
        return Err(InitError::Database(
            msg("server.init.db.query_failed").with("error", e),
        ));
    }

    // 先落盘配置，再同步翻转内存开关：init 完成到重启之间不再存在
    // 「配置已写 init.enabled=false 但进程仍按 true 服务」的毁库窗口（I-3）
    if let Err(e) = update_config_enabled(&ctx.config_path, false).await {
        return Err(InitError::Internal(
            msg("server.init.config_update_failed").with("error", e),
        ));
    }
    ctx.disable_init();
    // 武装一次性重启许可：重启端点仅对刚完成初始化的请求放行一次
    ctx.arm_restart();

    foims_common::log_info!("log.init.system_initialized", username = req.username);

    Ok(ok_json((), "server.init.completed"))
}

/// POST /api/init/db：只建库建表、不建管理员（仅 init 模式开放，关闭时
/// 403；请求体无需验证码；建库或建表失败 500，必需表已存在时幂等跳过）。
pub async fn init_db(State(ctx): State<Arc<InitContext>>) -> Result<Response, InitError> {
    // 建表同样是危险操作：与其他 init 接口一致校验开关
    //（验证码经 init_system 消费后不可复用，此处不重复校验）
    if !ctx.init_enabled() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }

    // 此端点不消费验证码；获取锁后才允许连接并执行幂等补建。
    let _database_operation_guard = acquire_database_operation_lock().await;

    let pool = match ensure_database_and_schema(&ctx.db_config()).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    let required_tables_exist = check_required_tables_exist(&pool).await;

    if required_tables_exist {
        foims_common::log_info!("log.init.db.schema_exists");
    } else {
        if let Err(e) = create_tables(&pool).await {
            return Err(InitError::Internal(
                msg("server.init.db.create_tables_failed").with("error", e),
            ));
        }
        foims_common::log_info!("log.init.db.schema_created");
    }

    // 幂等补建只负责缺失对象；旧表缺列时由只读校验给出明确错误。
    if let Err(e) = validate_table_columns(&pool).await {
        return Err(InitError::Validation(e));
    }

    Ok(ok_json((), "server.init.db.completed"))
}
