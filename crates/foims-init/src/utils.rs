//! 初始化辅助工具。

use foims_common::AppError;
use foims_common::msg;

// URL 百分号编码：真身定义在 foims-common::db，此处再导出保持
// `foims_init::utils::url_encode_component` 调用路径稳定
pub use foims_common::db::url_encode_component;

/// 构造 PostgreSQL 连接串：复用 common 的唯一实现，
/// 统一处理 URL 编码与裸 IPv6 字面量的方括号。
pub fn build_pg_url(config: &crate::types::DatabaseConfig, database: &str) -> String {
    let common_config = foims_common::config::DatabaseConfig {
        host: config.host.clone(),
        port: config.port,
        database: config.database.clone(),
        username: config.username.clone(),
        password: config.password.clone(),
        max_connections: config.max_connections,
        min_connections: config.min_connections,
        acquire_timeout_secs: config.acquire_timeout_secs,
        idle_timeout_secs: config.idle_timeout_secs,
        max_lifetime_secs: config.max_lifetime_secs,
        query_timeout_secs: config.query_timeout_secs,
        health_check_interval_secs: config.health_check_interval_secs,
    };
    foims_common::db::build_postgres_url(&common_config, database)
}

/// pgpass 临时文件：复用 foims-common 的唯一定义
pub use foims_common::pgpass::PgPassFile;

/// bcrypt 哈希委托 foims-common 唯一定义，仅保留 72 字节兜底守卫与
/// InitError 错误类型映射
pub async fn hash_password(password: &str) -> Result<String, crate::error::InitError> {
    // 防御性校验：bcrypt 仅处理前 72 字节，超长部分被静默截断；
    // 入口（InitRequest）已拦截，此处兜底防止绕过校验的调用路径
    if password.len() > crate::types::PASSWORD_MAX_BYTES {
        return Err(crate::error::InitError::Validation(msg(
            "server.init.validation.password_length",
        )));
    }
    match foims_common::crypto::hash_password(password).await {
        Ok(hash) => Ok(hash),
        Err(AppError::Internal(message)) => Err(crate::error::InitError::Internal(message)),
        // 哈希路径只产生 Internal；其余变体兜底转换为 Internal 并保留 key
        Err(other) => Err(crate::error::InitError::Internal(
            msg("server.init.password_hash_failed").with("error", other.to_string()),
        )),
    }
}

#[cfg(test)]
mod tests;
