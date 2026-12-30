//! 数据库备份与恢复的 async 入口。
//!
//! pg_dump、文件创建和旧备份清理均在 [`sync`] 中实现；本文件只负责
//! 将阻塞工作交给 Tokio 阻塞线程池，以及在线导出的响应交接。

mod sync;

use crate::types::{DataError, DataProvider, DataResult};
use axum::response::Response;
use foims_common::msg;

pub use sync::{BACKUP_KEEP_DAYS, backup_to_file, cleanup_old_backup_files, pg_dump_to_file};

use sync::{ExportCancelGuard, TempOutputGuard};

/// GET /api/system/import-export/export/database：pg_dump 导出全库 SQL
/// 附件（pg_dump 缺失、执行失败或输出为空均 500）。
pub async fn export_database<P: DataProvider>(provider: &P) -> DataResult<Response> {
    let db_config = provider.database_config();
    let mut cancel_guard = ExportCancelGuard::new();
    let cancel = cancel_guard.signal();
    // 创建、克隆和 pg_dump 在同一个阻塞任务内完成：JoinHandle 被取消时，
    // 同步函数内的 TempOutputGuard 仍负责删除，不存在两次 spawn 之间的
    // 无主文件窗口。
    let exported = tokio::task::spawn_blocking(move || {
        let (path, file) = sync::create_database_export_file()?;
        // 该守卫在任务成功后仍保持 armed 并随返回值移动。若 JoinHandle
        // 输出因 handler 取消而丢弃，它会在输出 Drop 时删除完整 SQL。
        let export_guard = TempOutputGuard::new(&path);
        let dump_file = file.try_clone().map_err(|e| {
            DataError::Internal(msg("server.backup.file_write_failed").with("error", e))
        })?;
        sync::pg_dump_to_file_with_cancel(&db_config, &path, dump_file, Some(cancel))?;
        Ok::<_, DataError>((path, file, export_guard))
    })
    .await
    .map_err(|e| {
        DataError::Internal(msg("server.backup.pg_dump_task_failed").with("error", e))
    })??;
    // 响应构造失败或 handler 提前返回时 export_guard 删除；成功移交响应
    // 流后调用 keep，由 file_response 在响应结束时清理。
    let (path, file, mut export_guard) = exported;

    let response = crate::file_response::file_response(
        tokio::fs::File::from_std(file),
        path,
        "application/sql",
        &format!(
            "foims_backup_{}.sql",
            chrono::Utc::now().format("%Y%m%d_%H%M%S")
        ),
    )
    .await?;
    export_guard.keep();
    cancel_guard.disarm();
    Ok(response)
}
