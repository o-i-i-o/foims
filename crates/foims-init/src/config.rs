//! 初始化功能配置（备份目录、启用开关与数据库连接信息写盘）。

mod error;
mod sync;

pub use error::ConfigUpdateError;

use crate::context::InitMode;
use crate::types::DatabaseConfig;

/// 数据库备份目录（全仓唯一备份落点：初始化向导的 pg_dump 与定时备份任务共用）。
///
/// 由安装包 postinst 创建为 `foims:foims 0750`，并在 systemd 单元的
/// `ReadWritePaths` 中放行（`ProtectSystem=strict` 下 /usr 默认为只读）。
pub const BACKUP_DIR: &str = "/usr/share/foims/backups";

pub fn get_backup_dir() -> String {
    BACKUP_DIR.to_string()
}

/// 更新初始化开关，并在写盘结果不确定时回读确认目标值是否已提交。
pub async fn update_config_enabled(
    config_path: &str,
    mode: InitMode,
) -> Result<(), ConfigUpdateError> {
    let path = config_path.to_string();
    let path_for_write = path.clone();
    let write_error =
        match tokio::task::spawn_blocking(move || sync::write_enabled(&path_for_write, mode)).await
        {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error,
            Err(error) => ConfigUpdateError::Join(error),
        };

    // rename 已成功但父目录 fsync 失败时，write_atomic 仍会返回 Err；
    // 原实现对写入任务 join 失败也执行同一回读。重新读盘确认目标值是否
    // 已提交，避免调用方把“已落盘的错误返回”当成普通写失败，进而删除
    // 刚创建的管理员。
    let check_path = path.clone();
    let persisted = tokio::task::spawn_blocking(move || sync::read_enabled(&check_path)).await;
    match persisted {
        Ok(Ok(Some(actual))) if actual == mode.is_enabled() => Ok(()),
        Ok(Ok(_)) | Ok(Err(_)) | Err(_) => Err(write_error),
    }
}

/// 将连接测试通过的数据库连接五要素写入配置文件 [database] 表。
///
/// 只更新 host/port/database/username/password；max_connections 等池参数
/// 与文件内其余键原样保留。失败参数不落盘：调用方仅在测试通过后调用。
pub async fn update_config_database(
    config_path: &str,
    db: &DatabaseConfig,
) -> Result<(), ConfigUpdateError> {
    // 一次解析、连续更新五个键，避免每个字段各自读盘和 rename。
    let path = config_path.to_string();
    let db = db.clone();
    let db_for_verify = db.clone();
    let path_for_write = path.clone();
    match tokio::task::spawn_blocking(move || sync::write_database(&path_for_write, &db)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(write_error)) => {
            let path_for_verify = path.clone();
            let verified = tokio::task::spawn_blocking(move || {
                sync::read_database_matches(&path_for_verify, &db_for_verify)
            })
            .await;
            match verified {
                Ok(Ok(true)) => Ok(()),
                _ => Err(write_error),
            }
        }
        Err(join_error) => Err(ConfigUpdateError::Join(join_error)),
    }
}

#[cfg(test)]
mod tests;
