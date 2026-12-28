//! pg_dump 备份的同步实现；不得在此添加 async 入口。

use foims_common::{AppMessage, msg};

use crate::types::DatabaseConfig;
use crate::utils::PgPassFile;

/// 备份文件守卫：只有完整导出并通过非空检查后才保留文件。
struct BackupOutput {
    path: String,
    keep: bool,
}

impl BackupOutput {
    fn new(path: String) -> Self {
        Self { path, keep: false }
    }

    fn keep(mut self) -> String {
        self.keep = true;
        self.path.clone()
    }

    /// 显式失败分支把删除异常并入原始错误；Drop 不会重复删除。
    fn fail(mut self, error: impl std::fmt::Display) -> AppMessage {
        self.keep = true;
        backup_failure(&self.path, error)
    }
}

impl Drop for BackupOutput {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            foims_common::log_warn!(
                "log.backup.backup_file_remove_failed",
                path = self.path,
                error = error
            );
        }
    }
}

/// 子进程与 stderr 线程守卫：任何提前返回都先回收进程和管道。
struct ChildProcess {
    child: std::process::Child,
    stderr_reader: Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>>,
    reaped: bool,
}

impl ChildProcess {
    fn new(child: std::process::Child) -> Self {
        Self {
            child,
            stderr_reader: None,
            reaped: false,
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    fn set_stderr_reader(&mut self, reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>) {
        self.stderr_reader = Some(reader);
    }

    fn take_stderr_reader(&mut self) -> Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>> {
        self.stderr_reader.take()
    }

    fn shutdown(&mut self) {
        if !self.reaped {
            if let Err(error) = self.child.kill()
                && error.kind() != std::io::ErrorKind::InvalidInput
            {
                log_child_cleanup_error(error);
            }
            if let Err(error) = self.child.wait() {
                log_child_cleanup_error(error);
            }
            self.reaped = true;
        }
        if let Some(reader) = self.stderr_reader.take()
            && reader.join().is_err()
        {
            foims_common::log_warn!(
                "log.backup.pg_dump_cleanup_failed",
                error = "stderr reader panicked"
            );
        }
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn log_child_cleanup_error(error: std::io::Error) {
    foims_common::log_warn!("log.backup.pg_dump_cleanup_failed", error = error);
}

/// 创建 0600 备份文件并直接写入 pg_dump stdout；失败、超时或空文件均清理。
pub(super) fn create_and_dump_database(
    backup_dir: &str,
    timestamp: &str,
    config: &DatabaseConfig,
) -> Result<String, AppMessage> {
    let (backup_file, stdout) = create_backup_file(backup_dir, timestamp)?;
    let output = BackupOutput::new(backup_file);
    let pgpass = PgPassFile::create(
        &config.host,
        config.port,
        &config.database,
        &config.username,
        &config.password,
    )?;
    let child = std::process::Command::new("pg_dump")
        .arg("-h")
        .arg(foims_common::db::normalize_postgres_host(&config.host))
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
        .env("PGPASSFILE", pgpass.path())
        .stdout(stdout)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| msg("server.init.db.pg_dump_exec_failed").with("error", e))?;
    let mut process = ChildProcess::new(child);

    let Some(stderr) = process.child.stderr.take() else {
        process.shutdown();
        return Err(output.fail("stderr pipe unavailable"));
    };
    let reader = std::thread::Builder::new()
        .name("init-pg-dump-stderr".to_string())
        .spawn(move || read_bounded_stderr(stderr))
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    process.set_stderr_reader(reader);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30 * 60);
    let status = loop {
        if let Some(status) = process
            .try_wait()
            .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?
        {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            process.shutdown();
            return Err(output.fail("pg_dump timed out"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let Some(stderr_reader) = process.take_stderr_reader() else {
        process.shutdown();
        return Err(output.fail("stderr reader unavailable"));
    };
    let stderr = stderr_reader
        .join()
        .map_err(|_| msg("server.init.db.backup_failed").with("error", "stderr reader panicked"))?
        .map_err(|error| msg("server.init.db.backup_failed").with("error", error))?;

    if !status.success() {
        let error = String::from_utf8_lossy(&stderr).into_owned();
        return Err(output.fail(error));
    }
    let metadata = match std::fs::metadata(&output.path) {
        Ok(metadata) => metadata,
        Err(error) => {
            process.shutdown();
            return Err(output.fail(error));
        }
    };
    if metadata.len() == 0 {
        process.shutdown();
        return Err(output.fail("pg_dump produced no output"));
    }
    Ok(output.keep())
}

/// 构造备份失败结果并删除半成品；清理异常只追加到原有错误详情，
/// 不覆盖 pg_dump 的失败原因或改变返回的消息 key。
pub(super) fn backup_failure(backup_file: &str, error: impl std::fmt::Display) -> AppMessage {
    let error = error.to_string();
    let error = match std::fs::remove_file(backup_file) {
        Ok(()) => error,
        Err(cleanup_error) if cleanup_error.kind() == std::io::ErrorKind::NotFound => error,
        Err(cleanup_error) => {
            format!("{error}; failed to remove incomplete backup {backup_file}: {cleanup_error}")
        }
    };
    msg("server.init.db.backup_failed").with("error", error)
}

/// 独占创建备份文件，同一毫秒冲突按 _1.._99 重试。
#[cfg(unix)]
fn create_backup_file(
    backup_dir: &str,
    timestamp: &str,
) -> Result<(String, std::fs::File), AppMessage> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut last_conflict = None;
    for seq in 0..=99u32 {
        let suffix = if seq == 0 {
            String::new()
        } else {
            format!("_{seq}")
        };
        let candidate = format!("{backup_dir}/foims_backup_{timestamp}{suffix}.sql");
        match std::fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_conflict = Some(error);
            }
            Err(error) => {
                return Err(msg("server.init.db.backup_failed").with("error", error));
            }
        }
    }
    Err(msg("server.init.db.backup_failed")
        .with("error", "backup filename conflict exceeded retry limit")
        .with(
            "detail",
            last_conflict.map(|e| e.to_string()).unwrap_or_default(),
        ))
}

#[cfg(not(unix))]
fn create_backup_file(
    backup_dir: &str,
    timestamp: &str,
) -> Result<(String, std::fs::File), AppMessage> {
    let candidate = format!("{backup_dir}/foims_backup_{timestamp}.sql");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&candidate)
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    Ok((candidate, file))
}

/// 持续排空 stderr，最多保留 64 KiB 用于错误诊断。
fn read_bounded_stderr<R: std::io::Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut retained = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(retained);
        }
        let remaining = 64 * 1024usize - retained.len().min(64 * 1024);
        retained.extend_from_slice(&buffer[..count.min(remaining)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_backup_path() -> String {
        let path = std::env::temp_dir().join(format!(
            "foims-init-backup-guard-{}.sql",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&path, b"partial")
            .unwrap_or_else(|error| panic!("写入备份守卫测试文件失败: {error}"));
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn 备份守卫在未确认成功时删除半成品() {
        let path = temp_backup_path();
        let output = BackupOutput::new(path.clone());
        drop(output);
        assert!(!std::path::Path::new(&path).exists());
    }

    #[test]
    fn 备份失败结果保留原错误并删除文件() {
        let path = temp_backup_path();
        let output = BackupOutput::new(path.clone());
        let message = output.fail("spawn failed");
        assert_eq!(message.key(), "server.init.db.backup_failed");
        assert!(message.log_string().contains("spawn failed"));
        assert!(!std::path::Path::new(&path).exists());
    }

    #[test]
    fn 备份守卫确认成功后保留完整文件() {
        let path = temp_backup_path();
        let output = BackupOutput::new(path.clone());
        let kept = output.keep();
        assert_eq!(kept, path);
        assert!(std::path::Path::new(&path).exists());
        std::fs::remove_file(&path)
            .unwrap_or_else(|error| panic!("删除备份守卫测试文件失败: {error}"));
    }
}
