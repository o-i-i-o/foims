//! SQL 文件导入涉及的同步子进程与临时文件清理。
//!
//! 这些函数由独立初始化任务放入阻塞线程池执行，不在 Tokio worker 上直接
//! 调用 psql 或删除文件。

use std::path::Path;
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use foims_common::msg;

use crate::error::InitError;
use crate::types::DatabaseConfig;
use crate::utils::PgPassFile;

/// 与在线 SQL 导出及 nginx 长请求预算保持一致。
const PSQL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(100);
const STDERR_LIMIT: usize = 64 * 1024;

/// 子进程守卫：成功、失败、超时或提前返回都先 kill/wait 并回收 stderr 线程。
struct ImportChild {
    child: std::process::Child,
    stderr_reader: Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>>,
    reaped: bool,
}

impl ImportChild {
    fn shutdown(&mut self) {
        if !self.reaped {
            if let Err(error) = self.child.kill()
                && error.kind() != std::io::ErrorKind::InvalidInput
            {
                foims_common::log_warn!("log.init.db.psql_cleanup_failed", error = error);
            }
            if let Err(error) = self.child.wait() {
                foims_common::log_warn!("log.init.db.psql_cleanup_failed", error = error);
            }
            self.reaped = true;
        }
        if let Some(reader) = self.stderr_reader.take()
            && reader.join().is_err()
        {
            foims_common::log_warn!(
                "log.init.db.psql_cleanup_failed",
                error = "stderr reader panicked"
            );
        }
    }

    fn wait_output(&mut self) -> Result<Output, InitError> {
        let Some(stderr) = self.child.stderr.take() else {
            return Err(InitError::Internal(
                msg("server.init.db.psql_exec_failed").with("error", "stderr pipe unavailable"),
            ));
        };
        let reader = std::thread::Builder::new()
            .name("init-psql-stderr".to_string())
            .spawn(move || read_bounded_stderr(stderr))
            .map_err(|error| {
                InitError::Internal(msg("server.init.db.psql_exec_failed").with("error", error))
            })?;
        self.stderr_reader = Some(reader);

        let deadline = Instant::now() + PSQL_TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().map_err(|error| {
                InitError::Internal(msg("server.init.db.psql_exec_failed").with("error", error))
            })? {
                self.reaped = true;
                break status;
            }
            if Instant::now() >= deadline {
                return Err(InitError::Internal(
                    msg("server.init.db.sql_import_failed").with(
                        "error",
                        format!("psql timed out after {} seconds", PSQL_TIMEOUT.as_secs()),
                    ),
                ));
            }
            std::thread::sleep(CHILD_POLL_INTERVAL);
        };

        let stderr = match self.stderr_reader.take() {
            Some(reader) => reader
                .join()
                .map_err(|_| {
                    InitError::Internal(
                        msg("server.init.db.psql_exec_failed")
                            .with("error", "stderr reader panicked"),
                    )
                })?
                .map_err(|error| {
                    InitError::Internal(
                        msg("server.init.db.psql_exec_failed").with("error", error),
                    )
                })?,
            None => Vec::new(),
        };

        // stdout 已丢弃；调用方只使用退出状态与有界 stderr。
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    }
}

impl Drop for ImportChild {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 持续排空 stderr，最多保留 64 KiB 用于错误诊断，避免子进程写满管道阻塞。
fn read_bounded_stderr<R: std::io::Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut retained = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(retained);
        }
        let remaining = STDERR_LIMIT.saturating_sub(retained.len());
        retained.extend_from_slice(&buffer[..count.min(remaining)]);
    }
}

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

    let child = std::process::Command::new("psql")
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
        // 单个事务内，任一语句失败整体回滚，避免删库后留下残缺结构。
        .arg("-v")
        .arg("ON_ERROR_STOP=1")
        .arg("--single-transaction")
        .arg("-f")
        .arg(sql_path)
        .env("PGPASSFILE", pgpass.path())
        // 导入命令标签不需要回传；只保留有界 stderr 供失败诊断。
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            InitError::Internal(msg("server.init.db.psql_exec_failed").with("error", e))
        })?;

    ImportChild {
        child,
        stderr_reader: None,
        reaped: false,
    }
    .wait_output()
}

/// 删除上传的 SQL 临时文件；文件已不存在视为正常，其余失败记录日志。
pub(super) fn remove_temp_sql_file(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        foims_common::log_warn!("log.init.db.temp_file_remove_failed", error = e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr有界且持续排空() {
        let input = vec![b'x'; STDERR_LIMIT * 3];
        let output = read_bounded_stderr(input.as_slice()).unwrap_or_default();
        assert_eq!(output.len(), STDERR_LIMIT);
        assert!(output.iter().all(|byte| *byte == b'x'));
    }
}
