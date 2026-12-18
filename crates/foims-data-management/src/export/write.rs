//! CSV 编码、ZIP 写入与临时文件清理。
//!
//! 本模块没有 async 入口，只能在 `spawn_blocking` 或同步测试中调用。
//! 命令通道每项最多携带一个 500 行批次，数据库生产端不会一次性收集全量。
//! 写入任务始终持有路径清理责任，直到收到响应接管确认。任务 panic、
//! 提前取消、写入失败、事务提交失败、handler 硬取消和响应构造失败，
//! 都会经守卫在 blocking 线程删除半成品；响应成功后才改为由文件流接管。

use super::names::{NameContext, info_to_csv, ref_to_csv};
use crate::import::rows::TableMeta;
use crate::modules::ModuleDef;
use crate::spec::{DEVICE_SECRET_COLUMNS, TableSpec, headers};
use crate::temp_file::remove_temp_file;
use crate::types::{DataError, DataResult};
use foims_common::{log_warn, msg};
use serde_json::Value;
use std::fs::File;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};
use zip::{ZipWriter, write::SimpleFileOptions};

/// 导出命令通道深度；加上正在处理的一批，内存中最多保留约三个批次。
pub(super) const EXPORT_CHANNEL_DEPTH: usize = 2;

/// 导出产物格式：模块 ZIP（每表一个 `表名.csv`）或单表裸 CSV。
#[derive(Clone, Copy, Debug)]
pub(super) enum ExportFormat {
    Zip,
    Csv,
}

/// 数据库侧发给阻塞写入端的命令，顺序即 ZIP 内表与行的顺序。
pub(super) enum ExportCommand {
    BeginTable {
        spec: &'static TableSpec,
        meta: TableMeta,
    },
    Batch(Vec<(String, Value)>),
    EndTable,
    Finish,
}

/// 写入完成后的响应文件，以及响应接管确认端。
///
/// handler 必须先把 `path` 与 `file` 交给 [`crate::file_response::file_response`]，
/// 响应成功后调用 [`ResponseHandoff::confirm`]。任何提前返回只要丢弃该值，
/// 写入任务就会在 blocking 线程删除文件。
pub(super) struct CompletedExport {
    pub(super) file: File,
    pub(super) path: PathBuf,
    pub(super) handoff: ResponseHandoff,
}

/// 响应流接管确认；接收端断开与显式确认代表相反的清理结果。
pub(super) struct ResponseHandoff(oneshot::Sender<()>);

impl ResponseHandoff {
    pub(super) fn confirm(self) {
        if self.0.send(()).is_err() {
            // 写入任务已异常退出，不能再次删除可能已由响应流接管的路径。
        }
    }
}

/// 临时导出文件守卫：解除前删除路径，覆盖任务失败和 handler 提前返回。
struct TempOutputGuard {
    path: PathBuf,
    keep: bool,
}

impl TempOutputGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, keep: false }
    }

    fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for TempOutputGuard {
    fn drop(&mut self) {
        if !self.keep {
            remove_temp_file(&self.path);
        }
    }
}

/// 创建仅当前用户可读写的临时导出文件；调用方负责清理。
fn create_temp_file(prefix: &str) -> DataResult<(PathBuf, File)> {
    let path = std::env::temp_dir().join(format!("foims_{prefix}_{}.tmp", uuid::Uuid::new_v4()));
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    // 导出文件可能包含设备敏感配置，创建时仅允许当前用户读写。
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path).map_err(|e| {
        DataError::Internal(msg("server.import_export.zip_create_failed").with("error", e))
    })?;
    Ok((path, file))
}

fn zip_create_failed(error: impl std::fmt::Display) -> DataError {
    DataError::Internal(msg("server.import_export.zip_create_failed").with("error", error))
}

fn csv_build_failed(error: impl std::fmt::Display) -> DataError {
    DataError::Internal(msg("server.import_export.csv_build_failed").with("error", error))
}

fn zip_finish_failed(error: impl std::fmt::Display) -> DataError {
    DataError::Internal(msg("server.import_export.zip_finish_failed").with("error", error))
}

/// 将多个文件打包为 ZIP 字节流；模板下载也在阻塞线程池中调用。
pub(super) fn zip_files(files: Vec<(String, Vec<u8>)>) -> DataResult<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);

    let mut zip = ZipWriter::new(&mut buf);
    for (filename, data) in files {
        zip.start_file(filename.as_str(), options)
            .map_err(zip_create_failed)?;
        zip.write_all(&data).map_err(|e| {
            DataError::Internal(msg("server.import_export.zip_write_failed").with("error", e))
        })?;
    }
    zip.finish().map_err(zip_finish_failed)?;

    Ok(buf.into_inner())
}

/// 在阻塞线程池中生成空模板 ZIP，保持原有逐表跳过与告警行为。
pub(super) fn build_template_zip(selected: Vec<&'static ModuleDef>) -> DataResult<Vec<u8>> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for module in selected {
        for table in module.tables {
            let Some(spec) = crate::spec::TABLE_SPECS.iter().find(|s| s.table == *table) else {
                // 规格缺失属模块/表清单与 TABLE_SPECS 漂移，留痕排查
                log_warn!("log.import_export.template_spec_missing", table = table);
                continue;
            };
            let mut out = Cursor::new(Vec::new());
            // BOM 写入失败按无模板处理（内存写入不会失败）
            if out.write_all(&[0xEF, 0xBB, 0xBF]).is_err() {
                continue;
            }
            let mut writer = csv::Writer::from_writer(out);
            if let Err(e) = writer.write_record(headers(spec)) {
                log_warn!(
                    "log.import_export.template_write_failed",
                    table = table,
                    error = e
                );
                continue;
            }
            match writer.into_inner() {
                Ok(inner) => files.push((format!("{table}.csv"), inner.into_inner())),
                Err(e) => {
                    log_warn!(
                        "log.import_export.template_write_failed",
                        table = table,
                        error = e
                    );
                }
            }
        }
    }

    zip_files(files)
}

/// 数据库 JSON 值 → CSV 单元格文本。
///
/// `udt` 决定数组的表示：JSONB 必须输出 JSON（如 `[1,2]`），
/// PostgreSQL 原生数组才输出 `{1,2}`；不能仅凭 `Value::Array` 猜测类型。
fn value_to_csv(value: &Value, udt: Option<&str>) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        // JSONB 字符串必须保留 JSON 引号；裸文本重新导入会被 serde_json
        // 判定为无效 JSON。数字和布尔的 JSON 文本恰好与普通表示相同。
        Value::String(s) if udt.is_some_and(|udt| matches!(udt, "json" | "jsonb")) => {
            value.to_string()
        }
        Value::String(s) => s.clone(),
        Value::Array(_) if udt.is_some_and(|udt| matches!(udt, "json" | "jsonb")) => {
            value.to_string()
        }
        Value::Array(items) => {
            // PG 数组字面量 '{e1,e2}'；本项目原生数组列为 cidr[]/inet[]，
            // 元素不含逗号、引号或反斜杠。
            let elements: Vec<String> = items
                .iter()
                .map(|v| match v {
                    Value::String(s) => s.replace('\\', "\\\\").replace('"', "\\\""),
                    other => other.to_string().replace('\\', "\\\\").replace('"', "\\\""),
                })
                .collect();
            format!("{{{}}}", elements.join(","))
        }
        Value::Object(_) => value.to_string(),
    }
}

/// CSV 公式注入防护：以 = + - @（及 Tab/CR）开头的单元格前置单引号，
/// 防止用户可控字段（名称/描述等）在 Excel/WPS 中被当作公式/DDE 执行。
fn escape_csv_formula(cell: &str) -> String {
    // 前导撇号本身也必须再转义一层：否则原始值 "'=abc" 会与本实现
    // 为公式 "=abc" 添加的防护撇号无法区分。导入侧只剥离本函数添加的
    // 这一层，连续撇号按层还原。
    let dangerous = cell.starts_with('=')
        || cell.starts_with('+')
        || cell.starts_with('-')
        || cell.starts_with('@')
        || cell.starts_with('\t')
        || cell.starts_with('\r')
        || cell.starts_with('\'');
    if dangerous {
        format!("'{cell}")
    } else {
        cell.to_string()
    }
}

/// 置空设备行中的 SNMP 凭据字段（导出脱敏，空值跳过）。
fn redact_device_secrets(row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    for col in DEVICE_SECRET_COLUMNS {
        if obj.contains_key(*col) {
            obj.insert((*col).to_string(), Value::String(String::new()));
        }
    }
}

/// 将一行写入 CSV writer（调用方负责 BOM 与表头）。
fn write_csv_row<W: Write>(
    writer: &mut csv::Writer<W>,
    spec: &TableSpec,
    ctx: &NameContext,
    meta: &TableMeta,
    row: &mut Value,
) -> DataResult<()> {
    if spec.table == "devices" {
        redact_device_secrets(row);
    }
    let mut record: Vec<String> = Vec::with_capacity(spec.columns.len());
    for col in spec.columns {
        let value = match col {
            crate::spec::Col::Plain(db_col) => value_to_csv(
                row.get(*db_col).unwrap_or(&Value::Null),
                meta.columns.get(*db_col).map(|column| column.udt.as_str()),
            ),
            crate::spec::Col::Ref { csv: _, db, target } => ref_to_csv(ctx, target, row, db)?,
            crate::spec::Col::Info(csv_col) => info_to_csv(ctx, spec.table, csv_col, row)?,
        };
        record.push(escape_csv_formula(&value));
    }
    writer.write_record(&record).map_err(csv_build_failed)?;
    Ok(())
}

/// 一张表是否正常收到 `EndTable`。
enum TableWriteOutcome {
    Completed,
    ProducerStopped,
}

/// 将一张表的 BOM、表头与行数据写入任意输出流（ZIP 条目或裸 CSV 文件）。
fn write_table_stream<W: Write>(
    output: &mut W,
    commands: &mut mpsc::Receiver<ExportCommand>,
    ctx: &NameContext,
    spec: &'static TableSpec,
    meta: &TableMeta,
) -> DataResult<TableWriteOutcome> {
    output
        .write_all(&[0xEF, 0xBB, 0xBF])
        .map_err(csv_build_failed)?;

    let mut csv = csv::Writer::from_writer(output);
    csv.write_record(headers(spec)).map_err(csv_build_failed)?;
    csv.flush().map_err(csv_build_failed)?;

    loop {
        match commands.blocking_recv() {
            Some(ExportCommand::Batch(rows)) => {
                for (_, mut row) in rows {
                    write_csv_row(&mut csv, spec, ctx, meta, &mut row)?;
                }
                csv.flush().map_err(csv_build_failed)?;
            }
            Some(ExportCommand::EndTable) => {
                csv.flush().map_err(csv_build_failed)?;
                return Ok(TableWriteOutcome::Completed);
            }
            Some(ExportCommand::BeginTable { .. } | ExportCommand::Finish) => {
                return Err(csv_build_failed("导出表命令顺序无效，缺少 EndTable"));
            }
            None => return Ok(TableWriteOutcome::ProducerStopped),
        }
    }
}

/// 在局部作用域内借用 ZIP writer 完成一张表，避免长期保存自引用状态。
fn write_table(
    zip: &mut ZipWriter<File>,
    commands: &mut mpsc::Receiver<ExportCommand>,
    ctx: &NameContext,
    spec: &'static TableSpec,
    meta: &TableMeta,
    options: SimpleFileOptions,
) -> DataResult<TableWriteOutcome> {
    zip.start_file(format!("{}.csv", spec.table).as_str(), options)
        .map_err(zip_create_failed)?;
    write_table_stream(zip, commands, ctx, spec, meta)
}

/// 在阻塞线程池中创建文件并执行导出，完成后等待响应接管或调用方消失。
pub(super) fn write_export(
    ctx: NameContext,
    commands: mpsc::Receiver<ExportCommand>,
    completed_tx: oneshot::Sender<CompletedExport>,
    format: ExportFormat,
) -> DataResult<()> {
    let (path, file) = create_temp_file("export")?;
    match format {
        ExportFormat::Zip => run_zip_writer(path, file, ctx, commands, completed_tx),
        ExportFormat::Csv => run_csv_writer(path, file, ctx, commands, completed_tx),
    }
}

/// 将已完成写入的文件移交给响应流；发送失败或未确认时由守卫删除。
fn handoff_completed(
    file: File,
    path: PathBuf,
    mut cleanup: TempOutputGuard,
    completed_tx: oneshot::Sender<CompletedExport>,
) -> DataResult<()> {
    let response_file = file.try_clone().map_err(zip_create_failed)?;

    let (handoff_tx, handoff_rx) = oneshot::channel();
    let completed = CompletedExport {
        file: response_file,
        path,
        handoff: ResponseHandoff(handoff_tx),
    };
    if completed_tx.send(completed).is_err() {
        // async 侧在收到完成结果前被取消或返回，直接删除，不再等待确认。
        return Ok(());
    }

    match handoff_rx.blocking_recv() {
        Ok(()) => cleanup.keep(),
        Err(_) => {
            // 完成结果已随提交失败、响应构造失败或 handler 取消被丢弃；
            // 守卫在此返回时删除文件。
        }
    }
    Ok(())
}

/// 执行模块 ZIP 的全部同步 CSV/ZIP 工作。
///
/// 生产端在 `Finish` 前关闭通道（查询失败或 handler 被取消）时返回 `Ok(())`，
/// 守卫随返回值丢弃并删除半成品。
fn run_zip_writer(
    path: PathBuf,
    file: File,
    ctx: NameContext,
    mut commands: mpsc::Receiver<ExportCommand>,
    completed_tx: oneshot::Sender<CompletedExport>,
) -> DataResult<()> {
    let cleanup = TempOutputGuard::new(path.clone());
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    let mut zip = ZipWriter::new(file);

    loop {
        match commands.blocking_recv() {
            Some(ExportCommand::BeginTable { spec, meta }) => {
                match write_table(&mut zip, &mut commands, &ctx, spec, &meta, options)? {
                    TableWriteOutcome::Completed => {}
                    TableWriteOutcome::ProducerStopped => return Ok(()),
                }
            }
            Some(ExportCommand::Finish) => break,
            Some(ExportCommand::Batch(_) | ExportCommand::EndTable) => {
                return Err(csv_build_failed("导出表命令顺序无效，缺少 BeginTable"));
            }
            None => return Ok(()),
        }
    }

    let file = zip.finish().map_err(zip_finish_failed)?;
    handoff_completed(file, path, cleanup, completed_tx)
}

/// 执行单表裸 CSV 的全部同步写入工作。
///
/// 仅允许一张表完成 `BeginTable` → `Batch*` → `EndTable` → `Finish`；
/// 生产端提前关闭或失败时返回 `Ok(())`/错误，守卫都会删除半成品。
fn run_csv_writer(
    path: PathBuf,
    file: File,
    ctx: NameContext,
    mut commands: mpsc::Receiver<ExportCommand>,
    completed_tx: oneshot::Sender<CompletedExport>,
) -> DataResult<()> {
    let cleanup = TempOutputGuard::new(path.clone());
    let mut file = file;
    let mut table_written = false;

    loop {
        match commands.blocking_recv() {
            Some(ExportCommand::BeginTable { spec, meta }) => {
                if table_written {
                    return Err(csv_build_failed("单 CSV 导出只允许包含一张表"));
                }
                match write_table_stream(&mut file, &mut commands, &ctx, spec, &meta)? {
                    TableWriteOutcome::Completed => table_written = true,
                    TableWriteOutcome::ProducerStopped => return Ok(()),
                }
            }
            Some(ExportCommand::Finish) => {
                if !table_written {
                    return Err(csv_build_failed("单 CSV 导出缺少数据表"));
                }
                break;
            }
            Some(ExportCommand::Batch(_) | ExportCommand::EndTable) => {
                return Err(csv_build_failed("导出表命令顺序无效，缺少 BeginTable"));
            }
            None => return Ok(()),
        }
    }

    file.flush().map_err(csv_build_failed)?;
    handoff_completed(file, path, cleanup, completed_tx)
}

#[cfg(test)]
mod tests {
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

    fn spawn_csv_writer(
        path: PathBuf,
        file: File,
        commands: mpsc::Receiver<ExportCommand>,
    ) -> (
        JoinHandle<DataResult<()>>,
        oneshot::Receiver<CompletedExport>,
    ) {
        let (completed_tx, completed_rx) = oneshot::channel();
        let writer = tokio::task::spawn_blocking(move || {
            run_csv_writer(path, file, NameContext::default(), commands, completed_tx)
        });
        (writer, completed_rx)
    }

    fn org_template_meta() -> TableMeta {
        TableMeta {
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
        }
    }

    fn org_template_commands() -> Vec<ExportCommand> {
        let spec = crate::spec::find_spec("org_templates").unwrap();
        vec![
            ExportCommand::BeginTable {
                spec,
                meta: org_template_meta(),
            },
            ExportCommand::Batch(vec![(
                "id-1".to_string(),
                json!({
                    "name": "=cmd",
                    "levels": 3,
                    "icons": null,
                    "description": "说明"
                }),
            )]),
            ExportCommand::EndTable,
            ExportCommand::Finish,
        ]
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

        let (path, file) = create_temp_file("zip_content").unwrap();
        let (commands_tx, commands_rx) = mpsc::channel(4);
        let (writer, completed_rx) = spawn_writer(path.clone(), file, commands_rx);

        for command in org_template_commands() {
            commands_tx.send(command).await.unwrap();
        }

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
    async fn 单表导出直接生成含bom表头和转义行的裸csv() {
        use std::io::Read;

        let (path, file) = create_temp_file("csv_content").unwrap();
        let (commands_tx, commands_rx) = mpsc::channel(4);
        let (writer, completed_rx) = spawn_csv_writer(path.clone(), file, commands_rx);

        for command in org_template_commands() {
            commands_tx.send(command).await.unwrap();
        }

        let completed = completed_rx.await.unwrap();
        let mut csv_bytes = Vec::new();
        File::open(&completed.path)
            .unwrap()
            .read_to_end(&mut csv_bytes)
            .unwrap();

        // 裸 CSV 不得包含 ZIP 魔数，BOM 后紧跟表头与数据行
        assert!(!csv_bytes.starts_with(b"PK"));
        assert!(csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
        let csv_text = String::from_utf8(csv_bytes).unwrap();
        assert!(csv_text.contains("name,levels,icons,description"));
        assert!(csv_text.contains("'=cmd,3,,说明"));

        drop(completed);
        writer.await.unwrap().unwrap();
        assert!(!path.exists(), "完成结果丢弃时应删除未移交的文件");
    }

    #[tokio::test]
    async fn 单表裸csv拒绝第二张表并清理临时文件() {
        let (path, file) = create_temp_file("csv_two_tables").unwrap();
        let (commands_tx, commands_rx) = mpsc::channel(8);
        let (writer, _completed_rx) = spawn_csv_writer(path.clone(), file, commands_rx);

        for command in org_template_commands() {
            // 第一条 Finish 前插入第二次 BeginTable，应触发协议错误
            if matches!(&command, ExportCommand::Finish) {
                let spec = crate::spec::find_spec("org_templates").unwrap();
                commands_tx
                    .send(ExportCommand::BeginTable {
                        spec,
                        meta: org_template_meta(),
                    })
                    .await
                    .unwrap();
            }
            commands_tx.send(command).await.unwrap();
        }

        let result = writer.await.unwrap();
        assert!(result.is_err(), "单表 CSV 不允许导出多张表");
        assert!(!path.exists(), "协议失败后不得遗留半成品");
    }

    #[tokio::test]
    async fn 响应接管前保留清理责任且临时文件权限为0600() {
        let (path, file) = create_temp_file("handoff").unwrap();
        let (commands_tx, commands_rx) = mpsc::channel(1);
        let (writer, completed_rx) = spawn_writer(path.clone(), file, commands_rx);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        commands_tx.send(ExportCommand::Finish).await.unwrap();
        let completed = completed_rx.await.unwrap();
        assert_eq!(completed.path, path);
        assert!(path.exists(), "响应接管前完整文件应仍然存在");

        completed.handoff.confirm();
        writer.await.unwrap().unwrap();
        assert!(path.exists(), "确认响应接管后写入任务不得删除文件");
        std::fs::remove_file(path).unwrap();
    }
}
