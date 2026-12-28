//! 阻塞导出写入器使用的临时文件清理。
//!
//! 本模块没有 async 入口，只在 `spawn_blocking` 工作线程或同步代码中调用；
//! async 响应流的清理由 `file_response` 通过 Tokio 文件 API 完成。

use foims_common::log_warn;
use std::path::Path;

/// 删除临时文件；文件不存在属于正常清理结果。
pub(crate) fn remove_temp_file(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log_warn!(
            "log.import_export.temp_file_remove_failed",
            path = path.display(),
            error = error
        );
    }
}
