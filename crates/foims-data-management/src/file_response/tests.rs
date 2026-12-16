//! 下载流内容与响应结束后的清理测试。

use super::*;

#[tokio::test]
async fn 文件响应从头流式读取并在结束后清理() {
    let path = std::env::temp_dir().join(format!(
        "foims_file_response_test_{}.tmp",
        uuid::Uuid::new_v4()
    ));
    tokio::fs::write(&path, b"export-content").await.unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let response = file_response(file, path.clone(), "application/octet-stream", "test.bin")
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"export-content");
    assert!(!path.exists(), "响应结束后临时文件应删除");
}

#[tokio::test]
async fn 响应体提前丢弃时停止读取并删除临时文件() {
    let path = std::env::temp_dir().join(format!(
        "foims_file_response_cancel_test_{}.tmp",
        uuid::Uuid::new_v4()
    ));
    // 大于有界通道可容纳的块数，确保读取任务仍可能在背压等待时被取消。
    tokio::fs::write(&path, vec![b'x'; 1024 * 1024])
        .await
        .unwrap();
    let file = tokio::fs::File::open(&path).await.unwrap();
    let response = file_response(file, path.clone(), "application/octet-stream", "test.bin")
        .await
        .unwrap();

    drop(response);

    let cleanup = async {
        while tokio::fs::try_exists(&path).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), cleanup)
        .await
        .expect("响应体丢弃后读取任务应退出并清理临时文件");
}
