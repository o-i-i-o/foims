//! 数据库备份的 async 编排。
//!
//! 目录准备使用 Tokio 文件 API；pg_dump 子进程、等待、stderr 排空和
//! 半成品清理全部在阻塞线程池的同步实现中完成。

use crate::config::get_backup_dir;
use crate::types::DatabaseConfig;
use foims_common::{AppMessage, msg};

use super::backup_sync::create_and_dump_database;

pub async fn backup_database(config: &DatabaseConfig) -> Result<String, AppMessage> {
    let backup_dir = get_backup_dir();
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .map_err(|e| msg("server.init.db.backup_dir_create_failed").with("error", e))?;

    // 备份内容为全库导出（含口令哈希等敏感数据）：目录仅属主可进入，
    // 文件仅属主可读写（unix），防止本机其他用户读取备份
    #[cfg(unix)]
    {
        tokio::fs::set_permissions(
            &backup_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .await
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    }

    // 时间戳精度到毫秒：同一秒内的并发备份（初始化向导与手动触发
    // 重叠）不再共用同名文件；同名冲突再按 _1.._99 递增重试
    let timestamp = chrono::Local::now().format("%Y%m%d_%H%M%S%3f").to_string();

    let config = config.clone();
    let backup_file = tokio::task::spawn_blocking(move || {
        create_and_dump_database(&backup_dir, &timestamp, &config)
    })
    .await
    .map_err(|e| msg("server.init.db.pg_dump_task_failed").with("error", e))??;

    foims_common::log_info!("log.init.db.backup_created", path = backup_file);
    Ok(backup_file)
}
