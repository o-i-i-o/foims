//! 导出命令协议、ZIP 内容、脱敏和临时文件接管测试。

use super::*;

use crate::import::rows::strip_formula_escape;
use serde_json::json;
use tokio::task::JoinHandle;

#[test]
fn jsonb标量与数组导出为json而原生数组仍为pg字面量() {
    assert_eq!(value_to_csv(&json!([1, 2]), Some("jsonb")), "[1,2]");
    assert_eq!(value_to_csv(&json!([]), Some("jsonb")), "[]");
    assert_eq!(value_to_csv(&json!({}), Some("jsonb")), "{}");
    assert_eq!(value_to_csv(&json!("a\"b"), Some("jsonb")), "\"a\\\"b\"");
    assert_eq!(value_to_csv(&json!(42), Some("json")), "42");
    assert_eq!(value_to_csv(&json!(true), Some("jsonb")), "true");
    assert_eq!(value_to_csv(&json!("普通文本"), Some("text")), "普通文本");
    assert_eq!(
        value_to_csv(&json!(["10.0.0.0/24"]), Some("_cidr")),
        "{10.0.0.0/24}"
    );
    assert_eq!(value_to_csv(&json!(null), Some("jsonb")), "");
}

#[test]
fn 公式防护与原始前导撇号可逆往返() {
    for original in [
        "=SUM(A1)",
        "+86 138",
        "-1",
        "@cmd",
        "'=abc",
        "''=abc",
        "'普通文本",
        "普通文本",
    ] {
        let exported = escape_csv_formula(original);
        assert_eq!(
            strip_formula_escape(&exported),
            original,
            "原值 {original:?}"
        );
    }
    assert_eq!(escape_csv_formula("'=abc"), "''=abc");
}

fn spawn_writer(
    path: PathBuf,
    file: File,
    commands: mpsc::Receiver<ExportCommand>,
) -> (
    JoinHandle<DataResult<()>>,
    oneshot::Receiver<CompletedExport>,
) {
    let (completed_tx, completed_rx) = oneshot::channel();
    let writer = tokio::task::spawn_blocking(move || {
        run_zip_writer(path, file, NameContext::default(), commands, completed_tx)
    });
    (writer, completed_rx)
}

#[test]
fn 设备行仅清空秘密列并保留其他配置() {
    let mut row = json!({
        "name": "edge-1",
        "snmp_community": "public",
        "snmp_auth_password": "auth",
        "snmp_priv_password": "priv",
        "ipmi_username": "admin",
        "ipmi_password": "secret",
        "ipmi_port": 623
    });
    redact_device_secrets(&mut row);
    for secret in DEVICE_SECRET_COLUMNS {
        assert_eq!(row.get(*secret).and_then(Value::as_str), Some(""));
    }
    assert_eq!(row["name"], "edge-1");
    assert_eq!(row["ipmi_username"], "admin");
    assert_eq!(row["ipmi_port"], 623);
}

#[tokio::test]
async fn 生产端提前关闭时写入任务删除半成品() {
    let (path, file) = create_temp_file("cancel").unwrap();
    let (commands_tx, commands_rx) = mpsc::channel(1);
    let (writer, completed_rx) = spawn_writer(path.clone(), file, commands_rx);

    drop(commands_tx);
    writer.await.unwrap().unwrap();
    assert!(completed_rx.await.is_err());
    assert!(!path.exists(), "取消后不得遗留临时导出文件");
}

#[tokio::test]
async fn 写入失败经join返回且清理临时文件() {
    let (path, file) = create_temp_file("write_error").unwrap();
    let (commands_tx, commands_rx) = mpsc::channel(1);
    let (writer, _completed_rx) = spawn_writer(path.clone(), file, commands_rx);

    // 未发送 BeginTable 就发送批次，触发可注入的写入协议失败分支。
    commands_tx
        .send(ExportCommand::Batch(vec![(
            "id".to_string(),
            json!({"name": "row"}),
        )]))
        .await
        .unwrap();
    let result = writer.await.unwrap();
    assert!(result.is_err(), "写入端必须把失败传播给 async 侧");
    assert!(!path.exists(), "写入失败后不得遗留半成品");
}

#[tokio::test]
async fn 完整命令流生成含bom表头和转义行的zip() {
    use std::io::Read;

    let spec = crate::spec::find_spec("org_templates").unwrap();
    let meta = TableMeta {
        columns: ["name", "levels", "icons", "description"]
            .into_iter()
            .map(|name| {
                (
                    name.to_string(),
                    crate::import::rows::ColumnMeta {
                        udt: "text".to_string(),
                        nullable: true,
                        has_default: false,
                        char_len: None,
                    },
                )
            })
            .collect(),
    };
    let (path, file) = create_temp_file("zip_content").unwrap();
    let (commands_tx, commands_rx) = mpsc::channel(4);
    let (writer, completed_rx) = spawn_writer(path.clone(), file, commands_rx);

    commands_tx
        .send(ExportCommand::BeginTable { spec, meta })
        .await
        .unwrap();
    commands_tx
        .send(ExportCommand::Batch(vec![(
            "id-1".to_string(),
            json!({
                "name": "=cmd",
                "levels": 3,
                "icons": null,
                "description": "说明"
            }),
        )]))
        .await
        .unwrap();
    commands_tx.send(ExportCommand::EndTable).await.unwrap();
    commands_tx.send(ExportCommand::Finish).await.unwrap();

    let completed = completed_rx.await.unwrap();
    let mut archive_file = File::open(&completed.path).unwrap();
    let mut zip_bytes = Vec::new();
    archive_file.read_to_end(&mut zip_bytes).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
    assert_eq!(archive.len(), 1);
    let mut csv_bytes = Vec::new();
    archive
        .by_name("org_templates.csv")
        .unwrap()
        .read_to_end(&mut csv_bytes)
        .unwrap();

    assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    let csv_text = String::from_utf8(csv_bytes).unwrap();
    assert!(csv_text.contains("name,levels,icons,description"));
    assert!(csv_text.contains("'=cmd,3,,说明"));

    drop(completed);
    writer.await.unwrap().unwrap();
    assert!(!path.exists(), "完成结果丢弃时应删除未移交的文件");
}

#[tokio::test]
async fn 响应接管前保留清理责任且临时文件权限为0600() {
    let (path, file) = create_temp_file("handoff").unwrap();
    let (commands_tx, commands_rx) = mpsc::channel(1);
    let (writer, completed_rx) = spawn_writer(path.clone(), file, commands_rx);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = tokio::fs::metadata(&path)
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    commands_tx.send(ExportCommand::Finish).await.unwrap();
    let completed = completed_rx.await.unwrap();
    assert_eq!(completed.path, path);
    assert!(path.exists(), "响应接管前完整文件应仍然存在");

    completed.handoff.confirm();
    writer.await.unwrap().unwrap();
    assert!(path.exists(), "确认响应接管后写入任务不得删除文件");
    tokio::fs::remove_file(path).await.unwrap();
}
