//! 临时文件的有界下载响应：每次只读取 64 KiB，避免导出文件整体进入内存。

use crate::types::{DataError, DataResult};
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use foims_common::{log_warn, msg};
use std::io::Seek;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

/// 单块大小与渠道深度；渠道提供背压，避免客户端慢速下载时读完整文件。
const BUFFER_SIZE: usize = 64 * 1024;
const CHANNEL_DEPTH: usize = 2;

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

/// 将已完成写入的临时文件作为附件流返回；响应结束或中止时自动删除。
pub(crate) fn file_response(
    mut file: std::fs::File,
    path: PathBuf,
    content_type: &str,
    download_name: &str,
) -> DataResult<Response> {
    if let Err(error) = file.seek(std::io::SeekFrom::Start(0)) {
        remove_temp_file(&path);
        return Err(DataError::Internal(
            msg("server.error.internal").with("error", error),
        ));
    }
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(CHANNEL_DEPTH);
    tokio::spawn(async move {
        let mut file = tokio::fs::File::from_std(file);
        let mut buffer = vec![0u8; BUFFER_SIZE];
        loop {
            let read = match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    // 接收端可能已随客户端中止而关闭，发送失败无需再处理。
                    let _ = tx.send(Err(error)).await;
                    break;
                }
            };
            let chunk = Bytes::copy_from_slice(&buffer[..read]);
            if tx.send(Ok(chunk)).await.is_err() {
                break;
            }
        }
        remove_temp_file(&path);
    });

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{download_name}\""),
            ),
        ],
        Body::from_stream(ReceiverStream(rx)),
    )
        .into_response())
}

/// 将 Tokio 接收端适配为 `futures_core::Stream`，避免额外依赖。
struct ReceiverStream(mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl futures_core::Stream for ReceiverStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 文件响应从头流式读取并在结束后清理() {
        let path = std::env::temp_dir().join(format!(
            "foims_file_response_test_{}.tmp",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&path, b"export-content").unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let response =
            file_response(file, path.clone(), "application/octet-stream", "test.bin").unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"export-content");
        assert!(!path.exists(), "响应结束后临时文件应删除");
    }
}
