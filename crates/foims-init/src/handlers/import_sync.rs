//! SQL 文件导入涉及的同步子进程与临时文件清理。
//!
//! 这些函数由 HTTP 层放入阻塞线程池执行，不在 Tokio worker 上直接
//! 调用 psql 或删除文件。

use std::path::Path;
use std::process::Output;

use foims_common::msg;

use crate::error::InitError;
use crate::types::DatabaseConfig;
use crate::utils::PgPassFile;

/// 执行单事务 psql 导入；参数、错误 key 与 ON_ERROR_STOP 语义保持不变。
pub(super) fn run_psql_import(
    config: &DatabaseConfig,
    sql_path: &Path,
) -> Result<Output, InitError> {
    let pgpass = PgPassFile::create(
        &config.host,
        config.port,
        &config.database,
        &config.username,
        &config.password,
    )
    .map_err(InitError::Internal)?;

    std::process::Command::new("psql")
        .arg("-h")
        .arg(foims_common::db::normalize_postgres_host(&config.host))
        .arg("-p")
        .arg(config.port.to_string())
        .arg("-U")
        .arg(&config.username)
        .arg("-d")
        .arg(&config.database)
        // 语句级失败立即中止并以非零码退出（psql 默认遇错继续且退出码为 0，
        // 半成品恢复会被误报成功）；--single-transaction 将整个脚本包在
        // 单个事务内，任一语句失败整体回滚，避免删库后留下残缺结构
        .arg("-v")
        .arg("ON_ERROR_STOP=1")
        .arg("--single-transaction")
        .arg("-f")
        .arg(sql_path)
        .env("PGPASSFILE", pgpass.path())
        .output()
        .map_err(|e| {
            InitError::Internal(msg("server.init.db.psql_exec_failed").with("error", e))
        })
}

/// 删除上传的 SQL 临时文件；文件已不存在视为正常，其余失败记录日志。
pub(super) fn remove_temp_sql_file(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        foims_common::log_warn!("log.init.db.temp_file_remove_failed", error = e);
    }
}
