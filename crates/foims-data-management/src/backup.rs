//! 数据库备份与恢复。

use crate::types::{DataError, DataProvider, DataResult};
use axum::response::Response;
use foims_common::config::DatabaseConfig;
use foims_common::{log_error, log_info, log_warn, msg};
use std::path::Path;
use std::process::Stdio;

/// 构造 pg_dump 命令。调用方负责为 stdout/stderr 配置文件或管道。
fn pg_dump_command(config: &DatabaseConfig, pgpass: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("pg_dump");
    command
        .arg("-h")
        .arg(&config.host)
        .arg("-p")
        .arg(config.port.to_string())
        .arg("-U")
        .arg(&config.username)
        .arg("-d")
        .arg(&config.database)
        .arg("--no-owner")
        .arg("--no-acl")
        .arg("--clean")
        .arg("--if-exists")
        .env("PGPASSFILE", pgpass);
    command
}

/// 执行 pg_dump，stdout 直接写入已创建的目标文件。
///
/// 仅收集 stderr 用于失败诊断，不把整库 SQL 读入内存。`target` 由调用方
/// 以 `create_new` 和 0600 打开；失败或空输出时删除该文件。
pub fn pg_dump_to_file(
    config: &DatabaseConfig,
    target: &Path,
    stdout: std::fs::File,
) -> DataResult<()> {
    let pgpass = foims_common::pgpass::PgPassFile::create(
        &config.host,
        config.port,
        &config.database,
        &config.username,
        &config.password,
    )
    .map_err(|error| {
        let _ = std::fs::remove_file(target);
        DataError::Internal(error)
    })?;
    let child = pg_dump_command(config, pgpass.path())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_file(target);
            DataError::Internal(msg("server.backup.pg_dump_exec_failed").with("error", e))
        })?;
    let output = child.wait_with_output().map_err(|e| {
        let _ = std::fs::remove_file(target);
        DataError::Internal(msg("server.backup.pg_dump_failed").with("error", e))
    })?;
    if !output.status.success() {
        let _ = std::fs::remove_file(target);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(DataError::Internal(
            msg("server.backup.pg_dump_failed").with("error", stderr),
        ));
    }
    let metadata = std::fs::metadata(target).map_err(|e| {
        let _ = std::fs::remove_file(target);
        DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
    })?;
    if metadata.len() == 0 {
        let _ = std::fs::remove_file(target);
        return Err(DataError::Internal(msg("server.backup.dump_empty")));
    }
    Ok(())
}

/// 执行 pg_dump 并将结果写入文件，返回备份文件路径
pub fn backup_to_file(
    config: &DatabaseConfig,
    backup_dir: &str,
    file_prefix: &str,
) -> DataResult<String> {
    std::fs::create_dir_all(backup_dir).map_err(|e| {
        DataError::Internal(msg("server.backup.dir_create_failed").with("error", e))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(backup_dir, std::fs::Permissions::from_mode(0o700))
        {
            log_warn!(
                "log.backup.dir_permission_failed",
                path = backup_dir,
                error = e
            );
        }
    }

    // 时间戳精度到毫秒：手动备份与定时备份并发落在同一秒时，
    // 秒级文件名会在 create_new 上直接冲突报错
    let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S%3f").to_string();

    // 以 0600 原子创建（I-6），pg_dump 直接写该文件；同一毫秒并发冲突时
    // 递增序号 `_1`..`_99` 有界重试。
    let mut last_conflict = None;
    for seq in 0..=99u32 {
        let backup_file = if seq == 0 {
            format!("{backup_dir}/{file_prefix}_{timestamp}.sql")
        } else {
            format!("{backup_dir}/{file_prefix}_{timestamp}_{seq}.sql")
        };
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = match options.open(&backup_file) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_conflict = Some(e);
                continue;
            }
            Err(e) => {
                return Err(DataError::Internal(
                    msg("server.backup.file_write_failed").with("error", e),
                ));
            }
        };
        if let Err(error) = pg_dump_to_file(config, Path::new(&backup_file), file) {
            if let Err(remove_err) = std::fs::remove_file(&backup_file)
                && remove_err.kind() != std::io::ErrorKind::NotFound
            {
                log_warn!(
                    "log.backup.backup_file_remove_failed",
                    path = backup_file,
                    error = remove_err
                );
            }
            return Err(error);
        }
        return Ok(backup_file);
    }
    Err(DataError::Internal(
        msg("server.backup.file_write_failed")
            .with("error", "备份文件名冲突超过重试上限")
            .with(
                "detail",
                last_conflict.map(|e| e.to_string()).unwrap_or_default(),
            ),
    ))
}

/// 清理超过 keep_days 天的旧备份文件
pub fn cleanup_old_backup_files(backup_dir: &str, keep_days: u64) -> DataResult<()> {
    let entries = std::fs::read_dir(backup_dir)
        .map_err(|e| DataError::Internal(msg("server.backup.dir_read_failed").with("error", e)))?;

    let now = std::time::SystemTime::now();
    let cutoff = std::time::Duration::from_secs(keep_days * 24 * 60 * 60);

    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(filename) = path.file_name().and_then(|f| f.to_str())
            && (filename.starts_with("foims_backup_")
                || filename.starts_with("foims_manual_backup_"))
            && filename.ends_with(".sql")
            && let Ok(metadata) = entry.metadata()
            && let Ok(modified) = metadata.modified()
            && let Ok(age) = now.duration_since(modified)
            && age > cutoff
        {
            if let Err(e) = std::fs::remove_file(&path) {
                log_error!(
                    "log.cleanup.old_backup_delete_failed",
                    path = path.display(),
                    error = e
                );
            } else {
                log_info!("log.cleanup.old_backup_deleted", path = path.display());
            }
        }
    }

    Ok(())
}

/// GET /api/system/import-export/export/database：pg_dump 导出全库 SQL
/// 附件（pg_dump 缺失、执行失败或输出为空均 500）。
pub async fn export_database<P: DataProvider>(provider: P) -> DataResult<Response> {
    let db_config = provider.database_config();
    let path = std::env::temp_dir().join(format!(
        "foims_database_export_{}.sql",
        uuid::Uuid::new_v4()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).read(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path).map_err(|e| {
        DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
    })?;
    let dump_path = path.clone();
    let dump_file = file.try_clone().map_err(|e| {
        let _ = std::fs::remove_file(&path);
        DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
    })?;

    tokio::task::spawn_blocking(move || pg_dump_to_file(&db_config, &dump_path, dump_file))
        .await
        .map_err(|e| {
            let _ = std::fs::remove_file(&path);
            DataError::Internal(msg("server.backup.pg_dump_task_failed").with("error", e))
        })??;

    crate::file_response::file_response(
        file,
        path,
        "application/sql",
        &format!(
            "foims_backup_{}.sql",
            chrono::Utc::now().format("%Y%m%d_%H%M%S")
        ),
    )
}
