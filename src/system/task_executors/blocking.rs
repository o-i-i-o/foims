//! 定时备份的同步文件与数据库辅助流程。
//!
//! 本模块没有 async 入口，只由备份执行器的 `spawn_blocking` 闭包调用；
//! 不在 Tokio worker 上执行备份、清理或文件元数据操作。

use super::data_error_message;

/// 备份与清理同时失败时保留备份主消息，并附加清理诊断，避免吞掉删除错误。
fn merge_backup_cleanup_errors(
    backup_error: foims_data_management::DataError,
    cleanup_error: foims_data_management::DataError,
) -> foims_data_management::DataError {
    let backup_message = data_error_message(backup_error);
    let cleanup_message = data_error_message(cleanup_error);
    foims_data_management::DataError::Internal(
        backup_message.with("cleanup_error", cleanup_message.log_string()),
    )
}

/// 执行备份与旧文件清理，并合并两者结果。两个闭包按顺序无条件调用，
/// 因而备份失败不会短路清理；该形状也便于单元测试覆盖四种成败组合。
fn run_backup_with_cleanup<B, C>(
    backup: B,
    cleanup: C,
) -> Result<(String, String), foims_data_management::DataError>
where
    B: FnOnce() -> foims_data_management::DataResult<String>,
    C: FnOnce() -> foims_data_management::DataResult<()>,
{
    let backup_result = backup();
    let cleanup_result = cleanup();

    match (backup_result, cleanup_result) {
        (Ok(path), Ok(())) => {
            let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let size_mb = format!("{:.2}", file_size as f64 / (1024.0 * 1024.0));
            Ok((path, size_mb))
        }
        // 备份已成功但清理失败时返回清理错误，同时把新备份路径写入诊断参数。
        (Ok(path), Err(cleanup_error)) => {
            let message = data_error_message(cleanup_error).with("backup_path", path);
            Err(foims_data_management::DataError::Internal(message))
        }
        (Err(backup_error), Ok(())) => Err(backup_error),
        (Err(backup_error), Err(cleanup_error)) => {
            Err(merge_backup_cleanup_errors(backup_error, cleanup_error))
        }
    }
}

/// 定时备份的阻塞操作：备份与清理使用同一备份目录，保留期固定 7 天。
pub(super) fn run_scheduled_backup(
    config: &foims_common::config::DatabaseConfig,
    backup_dir: &str,
) -> Result<(String, String), foims_data_management::DataError> {
    run_backup_with_cleanup(
        || foims_data_management::backup_to_file(config, backup_dir, "foims_backup"),
        || {
            foims_data_management::cleanup_old_backup_files(
                backup_dir,
                foims_data_management::BACKUP_KEEP_DAYS,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use foims_common::msg;

    struct TestDir(std::path::PathBuf);

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_file() -> (TestDir, String) {
        let dir =
            std::env::temp_dir().join(format!("foims_task_backup_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
        let path = dir.join("backup.sql");
        std::fs::write(&path, b"select 1;").unwrap_or_else(|e| panic!("写入测试备份失败: {e}"));
        (TestDir(dir), path.to_string_lossy().into_owned())
    }

    fn internal_error(key: &str) -> foims_data_management::DataError {
        foims_data_management::DataError::Internal(msg(key))
    }

    #[test]
    fn 定时备份_成功且清理成功时保留路径与体积() {
        let (_dir, path) = test_file();
        let result = run_backup_with_cleanup(|| Ok(path.clone()), || Ok(()));
        let (actual_path, size_mb) =
            result.unwrap_or_else(|error| panic!("成功路径不应失败: {error}"));
        assert_eq!(actual_path, path);
        assert_eq!(size_mb, "0.00");
    }

    #[test]
    fn 定时备份_失败后仍清理并传播备份错误() {
        let cleanup_called = std::sync::atomic::AtomicBool::new(false);
        let result = run_backup_with_cleanup(
            || Err(internal_error("test.backup_failed")),
            || {
                cleanup_called.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            },
        );
        assert!(result.is_err());
        assert!(cleanup_called.into_inner(), "备份失败后必须执行清理");
    }

    #[test]
    fn 定时备份_成功但清理失败时传播删除错误() {
        let (_dir, path) = test_file();
        let result =
            run_backup_with_cleanup(|| Ok(path), || Err(internal_error("test.cleanup_failed")));
        let Err(error) = result else {
            panic!("清理失败必须让任务失败");
        };
        let message = data_error_message(error);
        assert_eq!(message.key(), "test.cleanup_failed");
        assert!(message.params().iter().any(|(key, _)| key == "backup_path"));
    }

    #[test]
    fn 定时备份_备份与清理都失败时保留两类错误() {
        let result = run_backup_with_cleanup(
            || Err(internal_error("test.backup_failed")),
            || Err(internal_error("test.cleanup_failed")),
        );
        let Err(error) = result else {
            panic!("双失败必须返回错误");
        };
        let message = data_error_message(error);
        assert_eq!(message.key(), "test.backup_failed");
        assert!(message.params().iter().any(|(key, value)| {
            key == "cleanup_error" && value.contains("test.cleanup_failed")
        }));
    }
}
