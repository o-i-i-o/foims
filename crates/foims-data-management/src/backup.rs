//! 数据库备份与恢复。

use crate::types::{DataError, DataProvider, DataResult};
use axum::response::Response;
use foims_common::config::DatabaseConfig;
use foims_common::{log_error, log_info, log_warn, msg};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 单次 pg_dump 的最长执行时间。整库导出可能较大，但无限等待会让手动
/// 导出和定时任务永久占住执行锁；超时后终止并回收子进程。
const PG_DUMP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// 轮询间隔：只需在超时与进程退出之间及时响应，避免额外依赖。
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 失败诊断最多读取的 stderr 字节数，避免异常进程输出撑大内存。
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// 定时备份保留期（天），与产品既定口径一致。
pub const BACKUP_KEEP_DAYS: u64 = 7;

/// 构造 pg_dump 命令。调用方负责为 stdout/stderr 配置文件或管道。
fn pg_dump_command(config: &DatabaseConfig, pgpass: &Path) -> std::process::Command {
    let host = foims_common::db::normalize_postgres_host(&config.host);
    let mut command = std::process::Command::new("pg_dump");
    command
        .arg("-h")
        .arg(host)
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

/// 备份输出文件守卫：任何错误/提前返回路径都删除半成品，只有确认成功后
/// 调用 [`Self::keep`] 保留完整文件。删除失败只记录日志，不覆盖主错误。
struct TempOutputGuard {
    path: PathBuf,
    keep: bool,
}

impl TempOutputGuard {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            keep: false,
        }
    }

    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for TempOutputGuard {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log_warn!(
                "log.backup.backup_file_remove_failed",
                path = self.path.display(),
                error = error
            );
        }
    }
}

/// 持续排空 stderr，仅保留前 [`MAX_STDERR_BYTES`] 用于诊断。
/// 不能等子进程退出后再读，否则 stderr 管道写满会让 pg_dump 阻塞。
fn read_stderr_bounded<R: Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut retained = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(retained);
        }
        let remaining = MAX_STDERR_BYTES.saturating_sub(retained.len());
        retained.extend_from_slice(&buffer[..read.min(remaining)]);
    }
}

/// 等待子进程退出；超时或收到取消信号返回 `Ok(None)`，由调用方统一
/// kill/wait。轮询而不是阻塞 `wait`，使同步 API 也能落实超时与 HTTP 取消。
fn wait_for_child(
    child: &mut Child,
    timeout: Duration,
    poll_interval: Duration,
    cancel: Option<&AtomicBool>,
) -> std::io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Ok(None);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        std::thread::sleep(poll_interval.min(deadline.saturating_duration_since(now)));
    }
}

/// 在线导出 handler 的取消守卫：等待 blocking 任务的 JoinHandle 被丢弃时
/// （客户端断连、请求任务被取消）置位。成功交接给响应流后调用 [`Self::disarm`]，
/// 此时文件清理已交由流式响应负责，不能再误杀已完成的导出。
struct ExportCancelGuard {
    cancelled: Arc<AtomicBool>,
    armed: bool,
}

impl ExportCancelGuard {
    fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            armed: true,
        }
    }

    fn signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ExportCancelGuard {
    fn drop(&mut self) {
        if self.armed {
            self.cancelled.store(true, Ordering::Release);
        }
    }
}

/// 超时或等待失败后先 kill 再 wait，避免留下僵尸进程。返回清理阶段的
/// 错误供调用方并入诊断；即使 kill 报错也仍然尝试 wait 回收。
fn kill_and_wait(child: &mut Child) -> Option<std::io::Error> {
    let kill_error = child.kill().err();
    let wait_error = child.wait().err();
    kill_error.or(wait_error)
}

/// 执行 pg_dump，stdout 直接写入已创建的目标文件。
///
/// 仅收集有界 stderr 用于失败诊断，不把整库 SQL 读入内存。`target` 由
/// 调用方以 `create_new` 和 0600 打开；失败、超时或空输出均删除该文件。
pub fn pg_dump_to_file(
    config: &DatabaseConfig,
    target: &Path,
    stdout: std::fs::File,
) -> DataResult<()> {
    pg_dump_to_file_with_cancel(config, target, stdout, None)
}

/// 同 [`pg_dump_to_file`]，额外接受在线 HTTP 导出的取消信号。
fn pg_dump_to_file_with_cancel(
    config: &DatabaseConfig,
    target: &Path,
    stdout: std::fs::File,
    cancel: Option<Arc<AtomicBool>>,
) -> DataResult<()> {
    let mut output_guard = TempOutputGuard::new(target);
    let pgpass =
        foims_common::pgpass::PgPassFile::create_for_database(config).map_err(|error| {
            DataError::Internal(msg("server.backup.pg_dump_exec_failed").with("error", error))
        })?;
    let mut child = pg_dump_command(config, pgpass.path())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            DataError::Internal(msg("server.backup.pg_dump_exec_failed").with("error", e))
        })?;

    let Some(stderr) = child.stderr.take() else {
        let cleanup_error = kill_and_wait(&mut child);
        return Err(DataError::Internal(
            msg("server.backup.pg_dump_failed")
                .with("error", "stderr pipe unavailable")
                .with(
                    "cleanup_error",
                    cleanup_error.map(|e| e.to_string()).unwrap_or_default(),
                ),
        ));
    };
    let stderr_reader = std::thread::Builder::new()
        .name("pg-dump-stderr".to_string())
        .spawn(move || read_stderr_bounded(stderr));
    let stderr_reader = match stderr_reader {
        Ok(handle) => handle,
        Err(error) => {
            let cleanup_error = kill_and_wait(&mut child);
            return Err(DataError::Internal(
                msg("server.backup.pg_dump_failed")
                    .with("error", error)
                    .with(
                        "cleanup_error",
                        cleanup_error.map(|e| e.to_string()).unwrap_or_default(),
                    ),
            ));
        }
    };

    let status = match wait_for_child(
        &mut child,
        PG_DUMP_TIMEOUT,
        CHILD_POLL_INTERVAL,
        cancel.as_deref(),
    ) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let reason = if cancel
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                "pg_dump cancelled"
            } else {
                "pg_dump timed out"
            };
            let cleanup_error = kill_and_wait(&mut child);
            let _ = stderr_reader.join();
            return Err(DataError::Internal(
                msg("server.backup.pg_dump_failed")
                    .with("error", reason)
                    .with("timeout_secs", PG_DUMP_TIMEOUT.as_secs())
                    .with(
                        "cleanup_error",
                        cleanup_error.map(|e| e.to_string()).unwrap_or_default(),
                    ),
            ));
        }
        Err(error) => {
            let cleanup_error = kill_and_wait(&mut child);
            let _ = stderr_reader.join();
            return Err(DataError::Internal(
                msg("server.backup.pg_dump_failed")
                    .with("error", error)
                    .with(
                        "cleanup_error",
                        cleanup_error.map(|e| e.to_string()).unwrap_or_default(),
                    ),
            ));
        }
    };

    let stderr = match stderr_reader.join() {
        Ok(Ok(stderr)) => stderr,
        Ok(Err(error)) => {
            return Err(DataError::Internal(
                msg("server.backup.pg_dump_failed").with("error", error),
            ));
        }
        Err(_) => {
            return Err(DataError::Internal(
                msg("server.backup.pg_dump_failed").with("error", "stderr reader panicked"),
            ));
        }
    };

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        return Err(DataError::Internal(
            msg("server.backup.pg_dump_failed").with("error", stderr),
        ));
    }
    let metadata = std::fs::metadata(target).map_err(|e| {
        DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
    })?;
    if metadata.len() == 0 {
        return Err(DataError::Internal(msg("server.backup.dump_empty")));
    }
    output_guard.keep();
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
        // pg_dump_to_file 的守卫已负责删除半成品。
        pg_dump_to_file(config, Path::new(&backup_file), file)?;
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

/// 清理超过 keep_days 天的旧备份文件。
///
/// 单个条目读取或删除失败不会中断其余文件的清理；所有错误汇总后返回，
/// 避免定时任务表面成功却长期保留过期备份。
pub fn cleanup_old_backup_files(backup_dir: &str, keep_days: u64) -> DataResult<()> {
    let entries = std::fs::read_dir(backup_dir)
        .map_err(|e| DataError::Internal(msg("server.backup.dir_read_failed").with("error", e)))?;

    let now = std::time::SystemTime::now();
    let cutoff = std::time::Duration::from_secs(keep_days.saturating_mul(24 * 60 * 60));
    let mut failures = Vec::new();

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                failures.push(format!("read_dir entry: {error}"));
                continue;
            }
        };
        let path = entry.path();
        let Some(filename) = path.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !(filename.starts_with("foims_backup_") || filename.starts_with("foims_manual_backup_"))
            || !filename.ends_with(".sql")
        {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                failures.push(format!("{} metadata: {error}", path.display()));
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(error) => {
                failures.push(format!("{} modified: {error}", path.display()));
                continue;
            }
        };
        // 时钟回拨导致修改时间晚于当前时间时按新文件处理，不应误删。
        let Ok(age) = now.duration_since(modified) else {
            continue;
        };
        if age <= cutoff {
            continue;
        }

        match std::fs::remove_file(&path) {
            Ok(()) => log_info!("log.cleanup.old_backup_deleted", path = path.display()),
            Err(error) => {
                log_error!(
                    "log.cleanup.old_backup_delete_failed",
                    path = path.display(),
                    error = &error
                );
                failures.push(format!("{}: {error}", path.display()));
            }
        }
    }

    if failures.is_empty() {
        Ok(())
    } else {
        Err(DataError::Internal(
            // 复用已有通用内部错误 key；具体操作与原因仅进任务参数/服务端
            // 诊断，避免在未获授权修改语言文件时产生未翻译的新 key。
            msg("server.error.internal")
                .with("operation", "old_backup_cleanup")
                .with("count", failures.len())
                .with("error", failures.join("; ")),
        ))
    }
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
    // 文件守卫覆盖等待期间的提前返回；取消守卫在 handler 消失时通知
    // blocking 线程终止 pg_dump。成功构造流式响应后两者同时解除。
    let mut export_guard = TempOutputGuard::new(&path);
    let mut cancel_guard = ExportCancelGuard::new();
    let cancel = cancel_guard.signal();
    let dump_path = path.clone();
    let dump_file = file.try_clone().map_err(|e| {
        DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
    })?;

    tokio::task::spawn_blocking(move || {
        pg_dump_to_file_with_cancel(&db_config, &dump_path, dump_file, Some(cancel))
    })
    .await
    .map_err(|e| {
        DataError::Internal(msg("server.backup.pg_dump_task_failed").with("error", e))
    })??;

    let response = crate::file_response::file_response(
        file,
        path,
        "application/sql",
        &format!(
            "foims_backup_{}.sql",
            chrono::Utc::now().format("%Y%m%d_%H%M%S")
        ),
    )?;
    export_guard.keep();
    cancel_guard.disarm();
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_dir() -> (TestDir, String) {
        let path = std::env::temp_dir().join(format!("foims_backup_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap_or_else(|e| panic!("创建测试目录失败: {e}"));
        let dir = path.to_string_lossy().into_owned();
        (TestDir(path), dir)
    }

    fn test_config(host: &str) -> DatabaseConfig {
        DatabaseConfig {
            host: host.to_string(),
            port: 5432,
            database: "foims".to_string(),
            username: "foims".to_string(),
            password: "secret".to_string(),
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            query_timeout_secs: 30,
            health_check_interval_secs: 30,
        }
    }

    #[test]
    fn pg_dump参数_ipv6使用裸主机且无shell拼接() {
        let config = test_config("[::1]");
        let command = pg_dump_command(&config, Path::new("/tmp/.pgpass-test"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[0], "-h");
        assert_eq!(args[1], "::1");
        assert!(
            args.iter()
                .all(|arg| !arg.to_string_lossy().contains("[::1]"))
        );
    }

    #[test]
    fn 输出守卫_失败删除且成功保留() {
        let (dir, _) = test_dir();
        let path = dir.0.join("foims_backup_guard.sql");
        std::fs::write(&path, b"partial").unwrap_or_else(|e| panic!("写入失败: {e}"));
        let guard = TempOutputGuard::new(&path);
        drop(guard);
        assert!(!path.exists(), "未标记成功的临时文件必须删除");

        std::fs::write(&path, b"complete").unwrap_or_else(|e| panic!("写入失败: {e}"));
        let mut guard = TempOutputGuard::new(&path);
        guard.keep();
        drop(guard);
        assert!(path.exists(), "成功文件不应被守卫删除");
    }

    fn set_modified_days_ago(path: &Path, days: u64) {
        let old = std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        let times = std::fs::FileTimes::new().set_modified(old);
        let file =
            std::fs::File::open(path).unwrap_or_else(|e| panic!("打开待设置时间的文件失败: {e}"));
        file.set_times(times)
            .unwrap_or_else(|e| panic!("修改文件时间失败: {e}"));
    }

    #[test]
    fn 旧备份清理_删除失败仍继续并返回错误() {
        let (_dir, backup_dir) = test_dir();
        let deletable = Path::new(&backup_dir).join("foims_backup_deletable.sql");
        let blocked = Path::new(&backup_dir).join("foims_backup_blocked.sql");
        let unrelated = Path::new(&backup_dir).join("unrelated.txt");
        std::fs::write(&deletable, b"old").unwrap_or_else(|e| panic!("写入失败: {e}"));
        std::fs::write(&unrelated, b"keep").unwrap_or_else(|e| panic!("写入失败: {e}"));
        // 目录不能由 remove_file 删除，稳定模拟“匹配保留条件但删除失败”。
        std::fs::create_dir(&blocked).unwrap_or_else(|e| panic!("创建阻塞目录失败: {e}"));
        set_modified_days_ago(&deletable, 8);
        set_modified_days_ago(&blocked, 8);

        let result = cleanup_old_backup_files(&backup_dir, 7);
        let error = result
            .err()
            .unwrap_or_else(|| panic!("删除失败必须向上传播"));
        let message = match error {
            DataError::Internal(message) => message,
            other => panic!("应为内部错误，实际 {other:?}"),
        };
        assert_eq!(message.key(), "server.error.internal");
        assert_eq!(
            message
                .params()
                .iter()
                .find(|(key, _)| key == "operation")
                .map(|(_, value)| value.as_str()),
            Some("old_backup_cleanup")
        );
        assert!(!deletable.exists(), "单个删除失败不能中断其余过期文件清理");
        assert!(blocked.exists(), "目录仍存在");
        assert!(unrelated.exists(), "非备份命名文件不应被清理");
    }

    #[test]
    fn stderr有界读取_持续排空且限制保留量() {
        let input = vec![b'x'; MAX_STDERR_BYTES + 4096];
        let retained = read_stderr_bounded(std::io::Cursor::new(input))
            .unwrap_or_else(|e| panic!("读取 stderr 失败: {e}"));
        assert_eq!(retained.len(), MAX_STDERR_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn 子进程超时后被杀死并回收() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 30")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("启动测试子进程失败: {e}"));
        let status = wait_for_child(
            &mut child,
            Duration::from_millis(30),
            Duration::from_millis(5),
            None,
        )
        .unwrap_or_else(|e| panic!("等待子进程失败: {e}"));
        assert!(status.is_none(), "sleep 子进程应在超时后仍未退出");
        let cleanup_error = kill_and_wait(&mut child);
        assert!(cleanup_error.is_none(), "kill/wait 应成功完成");
    }

    #[cfg(unix)]
    #[test]
    fn 取消信号终止等待并回收子进程() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 30")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("启动测试子进程失败: {e}"));
        let cancelled = AtomicBool::new(true);
        let status = wait_for_child(
            &mut child,
            Duration::from_secs(30),
            Duration::from_millis(5),
            Some(&cancelled),
        )
        .unwrap_or_else(|e| panic!("等待子进程失败: {e}"));
        assert!(status.is_none(), "已置位的取消信号应中断等待");
        let cleanup_error = kill_and_wait(&mut child);
        assert!(cleanup_error.is_none(), "取消后 kill/wait 应成功完成");
    }

    #[test]
    fn 取消守卫仅在未解除时置位信号() {
        let guard = ExportCancelGuard::new();
        let signal = guard.signal();
        assert!(!signal.load(Ordering::Acquire));
        drop(guard);
        assert!(signal.load(Ordering::Acquire));

        let mut guard = ExportCancelGuard::new();
        let signal = guard.signal();
        guard.disarm();
        drop(guard);
        assert!(!signal.load(Ordering::Acquire));
    }
}
