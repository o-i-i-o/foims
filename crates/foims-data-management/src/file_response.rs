//! 临时文件的有界下载响应：每次只读取 64 KiB，避免导出文件整体进入内存。

use crate::types::{DataError, DataResult};
use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use foims_common::{log_warn, msg};
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;

/// 单块大小与渠道深度；渠道提供背压，避免客户端慢速下载时读完整文件。
const BUFFER_SIZE: usize = 64 * 1024;
const CHANNEL_DEPTH: usize = 2;

/// 将已完成写入的临时文件作为附件流返回；响应结束或中止时自动删除。
pub(crate) async fn file_response(
    mut file: tokio::fs::File,
    path: PathBuf,
    content_type: &str,
    download_name: &str,
) -> DataResult<Response> {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<std::io::Result<()>>();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(CHANNEL_DEPTH);
    tokio::spawn(async move {
        // seek 与后续读取属于同一个清理任务：即使 handler 在等待 seek
        // 期间被取消，ready 端断开后仍会走到文件删除。
        if let Err(error) = file.seek(std::io::SeekFrom::Start(0)).await {
            if ready_tx.send(Err(error)).is_err() {
                // handler 已取消；错误无人接收，清理仍在下方统一执行。
            }
            remove_response_temp_file(&path).await;
            return;
        }
        if ready_tx.send(Ok(())).is_err() {
            remove_response_temp_file(&path).await;
            return;
        }

        let mut buffer = vec![0u8; BUFFER_SIZE];
        loop {
            let read = match file.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) => {
                    // 接收端可能已随客户端中止而关闭；发送失败只表示下载
                    // 已结束，清理仍在本任务末尾统一执行。
                    if tx.send(Err(error)).await.is_err() {
                        break;
                    }
                    break;
                }
            };
            let chunk = Bytes::copy_from_slice(&buffer[..read]);
            if tx.send(Ok(chunk)).await.is_err() {
                break;
            }
        }
        remove_response_temp_file(&path).await;
    });

    match ready_rx.await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            return Err(DataError::Internal(
                msg("server.error.internal").with("error", error),
            ));
        }
        Err(_) => {
            return Err(DataError::Internal(
                msg("server.error.internal")
                    .with("operation", "file_response_seek")
                    .with("reason", "reader stopped before ready"),
            ));
        }
    }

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

/// 响应流清理与阻塞写入器采用相同的“不存在即成功”口径。
async fn remove_response_temp_file(path: &std::path::Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            log_warn!(
                "log.import_export.temp_file_remove_failed",
                path = path.display(),
                error = error
            );
        }
    }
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
mod tests;
