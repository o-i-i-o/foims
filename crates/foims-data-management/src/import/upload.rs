//! multipart 上传、CSV/ZIP 识别与解压边界。

use super::support::*;
use axum::extract::Multipart;
use std::io::Read;

/// 读取上传文件字段：返回（原始文件名, 内容），限制 50MB。
pub(super) async fn read_upload(payload: &mut Multipart) -> DataResult<(String, Vec<u8>)> {
    const MAX_UPLOAD_SIZE: usize = 50 * 1024 * 1024;
    while let Some(mut field) = payload.next_field().await.map_err(|e| {
        DataError::Internal(msg("server.import_export.file_read_failed").with("error", e))
    })? {
        if field.name() == Some("file") {
            let filename = field.file_name().unwrap_or_default().to_string();
            let mut data = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(|e| {
                DataError::Internal(msg("server.import_export.chunk_read_failed").with("error", e))
            })? {
                data.extend_from_slice(&chunk);
                if data.len() > MAX_UPLOAD_SIZE {
                    return Err(DataError::Validation(
                        msg("server.import_export.file_too_large")
                            .with("limit", MAX_UPLOAD_SIZE / 1024 / 1024),
                    ));
                }
            }
            if filename.is_empty() || data.is_empty() {
                return Err(DataError::Validation(msg(
                    "server.import_export.no_file_selected",
                )));
            }
            return Ok((filename, data));
        }
    }
    Err(DataError::Validation(msg(
        "server.import_export.no_file_selected",
    )))
}

/// 解析上传内容：ZIP（多个 `表名.csv`，按文件名匹配表）或单个 CSV
/// （只校验后缀，不比对文件名，按表头识别表）。两处均做真实类型校验，
/// 防止伪装扩展名的文件上传漏洞。
pub(super) fn parse_bundles(filename: &str, data: &[u8]) -> DataResult<Vec<TableBundle>> {
    let is_zip = data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06");
    if is_zip {
        if !filename.to_lowercase().ends_with(".zip") {
            return Err(DataError::Validation(msg(
                "server.import_export.invalid_file_type",
            )));
        }
        let entries = read_zip_entries(data)?;
        let mut bundles: Vec<TableBundle> = Vec::new();
        let mut seen: HashSet<&'static str> = HashSet::new();
        for (name, content) in entries {
            let stem = name
                .strip_suffix(".csv")
                .ok_or_else(|| {
                    DataError::Validation(
                        msg("server.import_export.invalid_zip_entry").with("name", &name),
                    )
                })?
                .to_string();
            let spec = spec::find_spec(&stem).ok_or_else(|| {
                DataError::Validation(
                    msg("server.import_export.invalid_zip_entry").with("name", &name),
                )
            })?;
            if !seen.insert(spec.table) {
                return Err(DataError::Validation(
                    msg("server.import_export.duplicate_table").with("table", spec.table),
                ));
            }
            // 解压后同样校验 CSV 格式与表头
            if std::str::from_utf8(&content).is_err() || content.contains(&0) {
                return Err(DataError::Validation(
                    msg("server.import_export.invalid_zip_entry").with("name", &name),
                ));
            }
            let (headers, csv_rows) = parse_csv(&content)?;
            ensure_header_matches(&headers, spec)?;
            bundles.push(TableBundle {
                spec,
                rows: csv_rows,
            });
        }
        Ok(bundles)
    } else {
        if !filename.to_lowercase().ends_with(".csv") {
            return Err(DataError::Validation(msg(
                "server.import_export.invalid_file_type",
            )));
        }
        // CSV 必须是纯 UTF-8 文本且不含 NUL（防伪装成文本的其他内容）
        if std::str::from_utf8(data).is_err() || data.contains(&0) {
            return Err(DataError::Validation(msg(
                "server.import_export.invalid_file_type",
            )));
        }
        let (headers, csv_rows) = parse_csv(data)?;
        let spec = detect_by_header(&headers)?;
        if csv_rows.is_empty() {
            return Err(DataError::Validation(msg(
                "server.import_export.no_data_rows",
            )));
        }
        Ok(vec![TableBundle {
            spec,
            rows: csv_rows,
        }])
    }
}

/// 读取 ZIP 内全部条目（仅接受扁平的 `.csv` 文件，含 zip bomb 防护）。
pub(super) fn read_zip_entries(file_data: &[u8]) -> DataResult<Vec<(String, Vec<u8>)>> {
    const MAX_DECOMPRESSED_SIZE: u64 = 100 * 1024 * 1024;
    const MAX_TOTAL_DECOMPRESSED: u64 = 500 * 1024 * 1024;
    let mut total: u64 = 0;
    let mut entries = Vec::new();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(file_data.to_vec())).map_err(|e| {
        DataError::Validation(msg("server.import_export.zip_entry_read_failed").with("error", e))
    })?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| {
            DataError::Internal(msg("server.import_export.zip_entry_read_failed").with("error", e))
        })?;
        // zip 9 起 name() 返回 Result：条目名可能非 UTF-8 或编码损坏，
        // 按条目读取失败处理（沿用既有错误键，不新增 i18n 文案）
        let name = file
            .name()
            .map_err(|e| {
                DataError::Internal(
                    msg("server.import_export.zip_entry_read_failed").with("error", e),
                )
            })?
            .to_string();
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return Err(DataError::Validation(
                msg("server.import_export.invalid_zip_entry").with("name", &name),
            ));
        }
        if !name.ends_with(".csv") {
            return Err(DataError::Validation(
                msg("server.import_export.invalid_zip_entry").with("name", &name),
            ));
        }
        let mut limited = (&mut file).take(MAX_DECOMPRESSED_SIZE);
        let mut content = Vec::new();
        Read::read_to_end(&mut limited, &mut content).map_err(|e| {
            DataError::Internal(msg("server.import_export.zip_entry_read_failed").with("error", e))
        })?;
        // 读取长度达到单条目上限即视为超限：take(MAX) 会静默截断超限内容，
        // 截断点落在记录/UTF-8 边界时数据无声丢失，必须显式拒绝
        if content.len() as u64 >= MAX_DECOMPRESSED_SIZE {
            return Err(DataError::Validation(msg(
                "server.import_export.file_too_large",
            )));
        }
        total += content.len() as u64;
        if total > MAX_TOTAL_DECOMPRESSED {
            return Err(DataError::Validation(msg(
                "server.import_export.file_too_large",
            )));
        }
        entries.push((name, content));
    }
    if entries.is_empty() {
        return Err(DataError::Validation(msg(
            "server.import_export.no_csv_files",
        )));
    }
    Ok(entries)
}
