//! CSV 数据导出与导入模板下载。
//!
//! 按模块或表集合导出时，每张业务表导出为一个 CSV 文件（`表名.csv`）并
//! 打包为 ZIP；表顺序按链路从 root 到 top（子表在前）：先导出引用方、
//! 最后导出被引用的父表（如网段先于网络区域）。支持全部模块、单模块、
//! 逗号分隔的多个模块（`type`）以及跨模块任意表子集（`tables`）。按
//! `table` 参数导出单表时直接下发裸 CSV。
//! 每张表首列为记录本级 UUID，外键列写上级记录UUID（列定义见 [`crate::spec`]），不含时间戳列；
//！导入端按业务键匹配资源，新记录 UUID 由数据库生成，批内引用经导出 UUID 自动映射。
//! 设备表中的 SNMP/IPMI 口令与 SNMP community 在导出时一律置空（脱敏），
//! 不以明文或密文形式离开本实例；IPMI 用户名、端口与认证算法仍随台账导出。
//! 跨实例迁移需在新实例手工补录秘密，更新既有设备时空秘密不会清除旧值。
//! 文件带 UTF-8 BOM，便于 Excel 直接打开中文内容。

mod write;

use self::write::{EXPORT_CHANNEL_DEPTH, ExportCommand, ExportFormat, ResponseHandoff};
use crate::modules::{MODULES, ModuleDef, export_order, find_module};
use crate::spec::find_spec;
use crate::types::{DataError, DataProvider, DataResult};
use axum::extract::Query;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use foims_common::msg;
use serde_json::Value;
use sqlx::{Connection, PgConnection};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;

/// 写入任务异常退出或被运行时取消时统一转换为内部错误。
fn blocking_task_failed(operation: &'static str, error: tokio::task::JoinError) -> DataError {
    DataError::Internal(
        msg("server.error.internal")
            .with("operation", operation)
            .with("error", error),
    )
}

/// ZIP 字节下载响应（仅用于不含业务数据的空模板）。
fn zip_response(data: Vec<u8>, filename: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        data,
    )
        .into_response()
}

/// 拆分逗号分隔参数并去除空白项。
fn parse_list(raw: &str) -> Vec<&str> {
    raw.split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect()
}

/// 解析导出类型参数为模块集合：支持 `all`、单模块、逗号分隔的多模块。
fn resolve_modules(export_type: &str) -> DataResult<Vec<&'static ModuleDef>> {
    let names = parse_list(export_type);
    if names.is_empty() {
        return Err(DataError::Validation(
            msg("server.import_export.unknown_export_type").with("type", export_type),
        ));
    }
    if names.contains(&"all") {
        return Ok(MODULES.iter().collect());
    }
    names
        .into_iter()
        .map(|name| {
            find_module(name).ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.unknown_export_type").with("type", name),
                )
            })
        })
        .collect()
}

/// 将选中表按导出链路顺序（root → top，子表在前）编排并去重。
fn order_export_tables(tables: impl IntoIterator<Item = &'static str>) -> Vec<&'static str> {
    let mut pending: HashSet<&'static str> = tables.into_iter().collect();
    let mut ordered = Vec::with_capacity(pending.len());
    for table in export_order() {
        if pending.remove(table) {
            ordered.push(table);
        }
    }
    ordered
}

/// 按主键游标读取一批表行（JSON 对象），避免整表同时驻留内存。
async fn fetch_table_batch(
    conn: &mut PgConnection,
    table: &str,
    after_id: Option<&str>,
    limit: i64,
) -> DataResult<Vec<(String, Value)>> {
    // table 来自规格静态白名单；游标 id 与批量大小均为绑定参数。
    let rows: Vec<(String, sqlx::types::Json<Value>)> = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT id::text, to_jsonb(t) FROM (SELECT * FROM ",
    )
    .push(table)
    .push(" WHERE ($1::uuid IS NULL OR id > $1::uuid) ORDER BY id LIMIT $2) t")
    .build_query_as()
    .persistent(false)
    .bind(after_id)
    .bind(limit)
    .fetch_all(conn)
    .await
    .map_err(DataError::from)?;
    Ok(rows.into_iter().map(|(id, row)| (id, row.0)).collect())
}

/// 生产失败需要区分数据源错误与写入端提前退出，避免通用通道错误
/// 掩盖真正的 CSV/ZIP 写入错误或任务 panic。
enum ProduceError {
    Source(DataError),
    WriterStopped,
}

impl From<DataError> for ProduceError {
    fn from(error: DataError) -> Self {
        Self::Source(error)
    }
}

/// 解析导出请求：`table` 指定单表裸 CSV 导出，否则按模块打包 ZIP。
struct ExportPlan {
    /// 按导出顺序展开的业务表名。
    tables: Vec<&'static str>,
    target: ExportTarget,
}

enum ExportTarget {
    Zip(String),
    Table(&'static str),
}

fn resolve_export_plan(params: &HashMap<String, String>) -> DataResult<ExportPlan> {
    // 支持跨多个模块挑选任意表子集（`tables` 逗号分隔），导出为 ZIP。
    if let Some(raw) = params.get("tables").map(String::as_str) {
        let names = parse_list(raw);
        if names.is_empty() {
            return Err(DataError::Validation(
                msg("server.import_export.unknown_export_table").with("table", raw),
            ));
        }
        let mut selected = Vec::with_capacity(names.len());
        for name in names {
            let spec = find_spec(name).ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.unknown_export_table").with("table", name),
                )
            })?;
            selected.push(spec.table);
        }
        return Ok(ExportPlan {
            tables: order_export_tables(selected),
            target: ExportTarget::Zip("selected".to_string()),
        });
    }
    if let Some(table) = params.get("table").map(String::as_str) {
        let spec = find_spec(table).ok_or_else(|| {
            DataError::Validation(
                msg("server.import_export.unknown_export_table").with("table", table),
            )
        })?;
        return Ok(ExportPlan {
            tables: vec![spec.table],
            target: ExportTarget::Table(spec.table),
        });
    }
    let export_type = params.get("type").map(String::as_str).unwrap_or("all");
    let selected = resolve_modules(export_type)?;
    let label = if export_type.contains(',') {
        "selected".to_string()
    } else {
        export_type.to_string()
    };
    Ok(ExportPlan {
        tables: order_export_tables(
            selected
                .iter()
                .flat_map(|module| module.tables.iter().copied()),
        ),
        target: ExportTarget::Zip(label),
    })
}

/// 异步生产端：表元数据与每批 500 行仍在同一数据库事务中读取，
/// 通过有界通道把所有权交给 blocking 写入端。
async fn produce_export(
    conn: &mut PgConnection,
    tables: &[&'static str],
    commands: &mpsc::Sender<ExportCommand>,
) -> Result<(), ProduceError> {
    for table in tables {
        let spec = find_spec(table).ok_or_else(|| {
            DataError::Internal(msg("server.import_export.spec_missing").with("table", table))
        })?;
        let meta = crate::import::rows::fetch_table_meta(conn, table).await?;
        commands
            .send(ExportCommand::BeginTable { spec, meta })
            .await
            .map_err(|_| ProduceError::WriterStopped)?;

        let mut after_id: Option<String> = None;
        loop {
            let batch = fetch_table_batch(conn, table, after_id.as_deref(), 500).await?;
            let Some(last_id) = batch.last().map(|(id, _)| id.clone()) else {
                break;
            };
            commands
                .send(ExportCommand::Batch(batch))
                .await
                .map_err(|_| ProduceError::WriterStopped)?;
            after_id = Some(last_id);
        }
        commands
            .send(ExportCommand::EndTable)
            .await
            .map_err(|_| ProduceError::WriterStopped)?;
    }
    commands
        .send(ExportCommand::Finish)
        .await
        .map_err(|_| ProduceError::WriterStopped)
}

type WriterHandle = tokio::task::JoinHandle<DataResult<()>>;

/// 等待写入任务退出；主错误已经确定时，join 失败只补充诊断。
async fn wait_for_writer_cleanup(writer: WriterHandle) -> DataResult<()> {
    match writer.await {
        Ok(result) => result,
        Err(error) => Err(blocking_task_failed("csv_export_writer", error)),
    }
}

/// 写入端未能交付完成文件时，返回真实写入错误或 panic 信息。
async fn await_writer_failure(writer: WriterHandle, reason: &'static str) -> DataError {
    match writer.await {
        Ok(Err(write_error)) => write_error,
        Ok(Ok(())) => DataError::Internal(
            msg("server.error.internal")
                .with("operation", "csv_export_writer")
                .with("reason", reason),
        ),
        Err(join_error) => blocking_task_failed("csv_export_writer", join_error),
    }
}

/// 丢弃响应交接凭证，让仍在 blocking 线程等待的写入任务删除文件并退出。
async fn discard_completed_export(
    handoff: ResponseHandoff,
    writer: WriterHandle,
    primary_error: &DataError,
) {
    // 丢弃确认端，通知仍在 blocking 线程等待的写入任务删除文件并退出。
    drop(handoff);
    if let Err(error) = wait_for_writer_cleanup(writer).await {
        tracing::warn!(
            operation = "csv_export_cleanup",
            primary_error = %primary_error,
            cleanup_error = %error,
            "CSV 导出失败后的临时文件清理任务异常"
        );
    }
}

/// GET /api/system/import-export/export/csv：按模块导出业务数据为 CSV 并
/// 打包 ZIP（`type` 缺省 all，未知模块名 400）；传入 `table` 时仅导出
/// 指定单表并直接返回 CSV（未知表名 400）。REPEATABLE READ 只读快照，
/// 设备 SNMP 凭据列脱敏置空。
pub async fn export_csv<P: DataProvider>(
    provider: &P,
    type_param: Query<HashMap<String, String>>,
) -> DataResult<Response> {
    let plan = resolve_export_plan(&type_param)?;

    let pool = provider.pool()?;
    let mut conn = pool.acquire().await.map_err(DataError::from)?;
    // 全程单事务（REPEATABLE READ 只读）：名称上下文与各表行数据取自
    // 同一快照，避免导出期间并发写入造成跨表引用错位。数据库连接始终
    // 留在 async 生产端，CSV/ZIP 编码等同步 CPU/文件 I/O 不占用该连接。
    let mut tx = conn.begin().await.map_err(DataError::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(DataError::from)?;
    let (commands_tx, commands_rx) = mpsc::channel(EXPORT_CHANNEL_DEPTH);
    let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
    let format = match &plan.target {
        ExportTarget::Table(_) => ExportFormat::Csv,
        ExportTarget::Zip(_) => ExportFormat::Zip,
    };
    let writer =
        tokio::task::spawn_blocking(move || write::write_export(commands_rx, completed_tx, format));

    let produce_result = produce_export(&mut tx, &plan.tables, &commands_tx).await;
    // 显式关闭生产端：查询失败或提前返回时，写入端在处理完已入队批次后
    // 会见到通道关闭并删除半成品；handler 被硬取消时该 Sender 也随 future 丢弃。
    drop(commands_tx);

    match produce_result {
        Err(ProduceError::Source(produce_error)) => {
            // 若写入端已经完成并等待接管，丢弃完成通知会解除其等待并删除文件。
            drop(completed_rx);
            if let Err(cleanup_error) = wait_for_writer_cleanup(writer).await {
                tracing::warn!(
                    operation = "csv_export_cleanup",
                    primary_error = %produce_error,
                    cleanup_error = %cleanup_error,
                    "CSV 导出查询失败后的清理任务异常"
                );
            }
            return Err(produce_error);
        }
        Err(ProduceError::WriterStopped) => {
            return Err(await_writer_failure(writer, "writer stopped before finish").await);
        }
        Ok(()) => {}
    }

    // 只等待“导出文件已完成”通知，不等待 blocking 任务退出：它还在等待响应
    // 接管确认。写入失败或 panic 会关闭 oneshot，此时再 await JoinHandle。
    let completed = match completed_rx.await {
        Ok(completed) => completed,
        Err(_) => {
            return Err(
                await_writer_failure(writer, "writer stopped without a completed file").await,
            );
        }
    };

    if let Err(error) = tx.commit().await {
        let error = DataError::from(error);
        discard_completed_export(completed.handoff, writer, &error).await;
        return Err(error);
    }

    let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
    let (content_type, filename) = match &plan.target {
        ExportTarget::Table(table) => (
            "text/csv; charset=utf-8",
            format!("foims_export_{table}_{timestamp}.csv"),
        ),
        ExportTarget::Zip(label) => (
            "application/zip",
            format!("foims_export_{label}_{timestamp}.zip"),
        ),
    };
    let response = match crate::file_response::file_response(
        tokio::fs::File::from_std(completed.file),
        completed.path,
        content_type,
        &filename,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            discard_completed_export(completed.handoff, writer, &error).await;
            return Err(error);
        }
    };

    // 只有响应成功创建后才确认接管；此后客户端断连或响应结束由
    // file_response 的异步读取任务删除，写入任务不会再删除该路径。
    completed.handoff.confirm();
    Ok(response)
}

/// GET /api/system/import-export/template：下载所选模块或表集合的空 CSV
/// 模板 ZIP（`type` 缺省 all，支持多模块逗号分隔与 `tables` 任意表子集；
/// 不访问数据库，表头与导出一致）。
pub async fn download_template(type_param: Query<HashMap<String, String>>) -> DataResult<Response> {
    let plan = resolve_export_plan(&type_param)?;

    // 模板虽小，CSV/ZIP 编码仍是同步 CPU/内存工作，统一放到阻塞线程池。
    let zip_data = tokio::task::spawn_blocking(move || write::build_template_zip(&plan.tables))
        .await
        .map_err(|error| blocking_task_failed("csv_template_zip", error))??;

    let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
    Ok(zip_response(
        zip_data,
        format!("foims_import_template_{timestamp}.zip"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn 单表导出计划只展开目标表并选择csv() {
        let plan = resolve_export_plan(&params(&[("table", "network_cidrs")])).unwrap();
        assert_eq!(plan.tables, vec!["network_cidrs"]);
        assert!(matches!(plan.target, ExportTarget::Table("network_cidrs")));
    }

    #[test]
    fn 未知单表导出名按校验错误拒绝() {
        let result = resolve_export_plan(&params(&[("table", "not_a_table")]));
        assert!(matches!(result, Err(DataError::Validation(_))));
    }

    #[test]
    fn 模块导出按导出链路从root到top排列() {
        let plan = resolve_export_plan(&params(&[("type", "network")])).unwrap();
        assert_eq!(plan.tables, vec!["network_cidrs", "network_regions"]);
        assert!(matches!(plan.target, ExportTarget::Zip(label) if label == "network"));
    }

    #[test]
    fn 多模块表子集按导出链路排序并支持跨模块选择() {
        let plan = resolve_export_plan(&params(&[(
            "tables",
            "network_regions,rooms,network_cidrs,devices,organizations",
        )]))
        .unwrap();
        assert_eq!(
            plan.tables,
            vec![
                "devices",
                "rooms",
                "network_cidrs",
                "network_regions",
                "organizations",
            ]
        );
        assert!(matches!(plan.target, ExportTarget::Zip(label) if label == "selected"));
    }

    #[test]
    fn 多模块导出类型按逗号展开并拒绝未知模块() {
        let plan = resolve_export_plan(&params(&[("type", "network,room")])).unwrap();
        assert_eq!(
            plan.tables,
            vec![
                "net_outlets",
                "workstations",
                "room_networks",
                "rooms",
                "network_cidrs",
                "network_regions",
            ]
        );
        assert!(resolve_export_plan(&params(&[("type", "network,missing")])).is_err());
        assert!(resolve_export_plan(&params(&[("tables", "rooms,missing")])).is_err());
    }
}
