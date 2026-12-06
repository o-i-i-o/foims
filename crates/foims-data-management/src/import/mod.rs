//! 模块化 CSV 数据导入。
//!
//! 导入流程：读取上传文件（ZIP 内多个 `表名.csv` 或单个 CSV）→
//! 校验真实类型（magic bytes + 扩展名 + UTF-8）→ 严格解析并逐字段清洗 →
//! 按固定模块顺序（组织→房间→网络区域→机柜→设备→线路→可视化）在
//! 同一事务内逐表处理：名称引用解析为 UUID、业务键匹配（存在则更新、
//! 不存在则插入且 UUID 由数据库生成）、专项校验（IP 归属房间网段等）。
//! 任一步失败则整批回滚，避免半成品数据。

pub mod resolve;
pub mod rows;

use crate::modules::MODULES;
use crate::spec::{self, COMPOSITE_NAME_TABLES, Col, DEVICE_SECRET_COLUMNS, TableSpec};
use crate::types::{DataError, DataProvider, DataResult};
use axum::extract::Multipart;
use axum::response::Response;
use foims_common::msg;
use foims_common::ok_json;
use resolve::{ResolvedValues, Resolver, key_tuple, normalize_row_key, upsert_row};
use rows::{
    CsvRow, TableBundle, TableMeta, detect_by_header, ensure_header_matches, fetch_table_meta,
    parse_csv, validate_value,
};
use serde_json::json;
use sqlx::{Connection, PgConnection};
use std::collections::{HashMap, HashSet};
use std::io::Read;

/// 枚举列白名单：`(表, 列, 大小写不敏感, 允许值)`。与建表 CHECK 约束及
/// API 白名单同步维护——CHECK 违反整批回滚且只有通用文案，导入在入库前
/// 按列拦截；大小写不敏感列（room_type，约束值为大写）先规范化再入库，
/// 与 API 的 to_uppercase 同口径。
const ENUM_WHITELISTS: &[(&str, &str, bool, &[&str])] = &[
    (
        "devices",
        "device_type",
        false,
        &[
            "desktop",
            "laptop",
            "printer",
            "server",
            "network_device",
            "switch",
            "camera",
            "phone",
            "other",
        ],
    ),
    ("devices", "snmp_version", false, &["v1", "v2c", "v3"]),
    (
        "device_templates",
        "device_type",
        false,
        &[
            "desktop",
            "laptop",
            "printer",
            "server",
            "network_device",
            "switch",
            "camera",
            "phone",
            "other",
        ],
    ),
    (
        "rooms",
        "room_type",
        true,
        &[
            "OFFICE",
            "LOBBY",
            "RECEPTION",
            "DATA_CENTER",
            "TELECOM_CLOSET",
            "OTHER",
        ],
    ),
    ("employees", "gender", false, &["male", "female", "unknown"]),
    (
        "device_nics",
        "card_type",
        false,
        &["pcie", "onboard", "usb", "virtual", "wwan", "wifi", "other"],
    ),
    (
        "device_interfaces",
        "physical_type",
        false,
        &[
            "rj45",
            "sfp",
            "sfp_plus",
            "sfp28",
            "qsfp_plus",
            "qsfp28",
            "wifi",
            "virtual",
            "other",
        ],
    ),
    (
        "device_interfaces",
        "interface_role",
        false,
        &["management", "business", "loopback", "uplink", "other"],
    ),
    (
        "device_interfaces",
        "port_type",
        false,
        &["access", "trunk", "hybrid", "uplink", "stack", "console"],
    ),
    (
        "device_interfaces",
        "status",
        false,
        &["up", "down", "admin-down"],
    ),
    (
        "cable_links",
        "a_endpoint_type",
        false,
        &["net_outlet", "device_interface", "patch_panel"],
    ),
    (
        "cable_links",
        "b_endpoint_type",
        false,
        &["net_outlet", "device_interface", "patch_panel"],
    ),
    (
        "cable_links",
        "link_type",
        false,
        &["ethernet", "fiber", "console"],
    ),
    ("interface_ips", "status", false, &["active", "inactive"]),
    (
        "topology_connections",
        "connection_type",
        false,
        &["physical", "logical"],
    ),
    (
        "topology_connection_members",
        "side",
        false,
        &["source", "target"],
    ),
];

/// POST /api/system/import-export/import/csv：上传 ZIP（多个 `表名.csv`）
/// 或单个 CSV 导入（≤50MB，按真实类型与表头识别；整批单事务，任一行
/// 字段/引用/业务键校验失败即全部回滚并返回 400）。
pub async fn import_csv<P: DataProvider>(
    provider: P,
    mut payload: Multipart,
) -> DataResult<Response> {
    let (filename, file_data) = read_upload(&mut payload).await?;
    let bundles = parse_bundles(&filename, &file_data)?;

    let pool = provider.pool()?;
    let mut conn = pool.acquire().await.map_err(DataError::from)?;
    let mut tx = conn.begin().await.map_err(DataError::from)?;

    let mut summary: Vec<serde_json::Value> = Vec::new();
    // 固定模块顺序：ZIP 内文件顺序不影响导入结果
    for module in MODULES {
        for table in module.tables {
            let Some(spec) = spec::find_spec(table) else {
                continue;
            };
            let Some(bundle) = bundles.iter().find(|b| b.spec.table == *table) else {
                continue;
            };
            if bundle.rows.is_empty() {
                continue;
            }

            let meta = fetch_table_meta(&mut tx, table).await?;
            let mut resolver = Resolver::new();
            resolver.preload(&mut tx, spec).await?;
            // 组织模板 levels 与父节点上下文按 id 缓存；仅组织表使用。
            let mut org_templates: HashMap<String, serde_json::Value> = HashMap::new();
            let mut org_parents: HashMap<String, (Option<String>, String, Option<String>)> =
                HashMap::new();
            let mut inserted = 0u64;
            let mut updated = 0u64;
            // 组织树按父路径深度排序，保证父节点先入库：
            // 根节点 parent_path 为空串（split 计数恒为 1，须特判为 0），
            // 一级子节点为 1、孙节点为 2，依此类推；同深度保持 CSV 原顺序
            //（稳定排序）。否则根节点与一级子节点深度相同、顺序随导出
            // ORDER BY id（UUID 随机）漂移，子节点先入库会因父缺失整批回滚
            let mut ordered = bundle.rows.clone();
            if *table == "organizations" {
                ordered.sort_by_key(|r| {
                    r.cells
                        .get("parent_path")
                        .map(|p| {
                            if p.is_empty() {
                                0
                            } else {
                                p.split('/').count()
                            }
                        })
                        .unwrap_or(0)
                });
            }

            let mut seen_keys: HashSet<Vec<Option<String>>> = HashSet::new();
            let mut room_cidr_cache: HashMap<String, Vec<Option<String>>> = HashMap::new();
            let mut subnet_cidr_cache: HashMap<String, (Option<String>, Option<String>)> =
                HashMap::new();
            let mut interface_room_cache: HashMap<String, String> = HashMap::new();
            let mut imported_device_ids: Vec<String> = Vec::new();
            let mut power_limit_ids: Vec<(String, i32)> = Vec::new();
            let mut location_room_cache: HashMap<String, Option<bool>> = HashMap::new();
            for row in &ordered {
                let mut values =
                    resolve_row(&mut tx, &mut resolver, &provider, spec, &meta, row).await?;
                normalize_row_key(table, &mut values);
                // 组织结构校验（与 API 端口径对齐，防止导入病态数据使
                // 组织相关接口持续报错）：模板 levels 结构、组织 type_path 可解析性
                match *table {
                    "org_templates" => validate_template_levels(&values, row)?,
                    "organizations" => {
                        validate_org_type_path(
                            &mut tx,
                            &mut org_templates,
                            &mut org_parents,
                            &mut values,
                            row,
                        )
                        .await?
                    }
                    "devices" => {
                        validate_device_location(&mut tx, &mut location_room_cache, &values, row)
                            .await?
                    }
                    _ => {}
                }
                if !seen_keys.insert(key_tuple(spec, &values)) {
                    return Err(DataError::Validation(
                        msg("server.import_export.duplicate_key")
                            .with("table", table)
                            .with("row", row.row_no),
                    ));
                }
                if *table == "interface_ips" {
                    validate_ip_in_room(
                        &mut tx,
                        &mut room_cidr_cache,
                        &mut subnet_cidr_cache,
                        &mut interface_room_cache,
                        &values,
                        row,
                    )
                    .await?;
                }
                let (row_id, is_update) = upsert_row(&mut tx, spec, &meta, &values).await?;
                if is_update {
                    updated += 1;
                } else {
                    inserted += 1;
                }
                // 功率容量校验（upsert 落库后按 DB 最终状态校验，超限整批
                // 回滚）：rooms/cabinets 行校验"上限 ≥ 已分配"，devices 行
                // 校验"含本行后不超上限"。双向覆盖使模块导入顺序不影响
                // 最终不变量；错误消息沿用 API 端 power_exceeded 系列
                match *table {
                    "rooms" | "cabinets" => {
                        if let Some(total) = values
                            .get("total_power_watts")
                            .cloned()
                            .flatten()
                            .and_then(|total| total.parse::<i32>().ok())
                        {
                            power_limit_ids.push((row_id, total));
                        }
                    }
                    "devices" => imported_device_ids.push(row_id),
                    _ => {}
                }
            }
            match *table {
                "rooms" => validate_room_power_batch(&mut tx, &power_limit_ids).await?,
                "cabinets" => validate_cabinet_power_batch(&mut tx, &power_limit_ids).await?,
                "devices" if !imported_device_ids.is_empty() => {
                    validate_devices_power(&mut tx, &imported_device_ids).await?;
                }
                _ => {}
            }
            summary.push(json!({
                "table": table,
                "inserted": inserted,
                "updated": updated,
            }));
        }
    }

    tx.commit().await.map_err(DataError::from)?;

    Ok(ok_json(
        json!({"results": summary}),
        "server.import_export.import_success",
    ))
}

/// 读取上传文件字段：返回（原始文件名, 内容），限制 50MB。
async fn read_upload(payload: &mut Multipart) -> DataResult<(String, Vec<u8>)> {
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
fn parse_bundles(filename: &str, data: &[u8]) -> DataResult<Vec<TableBundle>> {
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
fn read_zip_entries(file_data: &[u8]) -> DataResult<Vec<(String, Vec<u8>)>> {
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

/// 单行解析：普通列清洗校验、引用列解析为 UUID、设备凭据加密。
/// 返回 数据库列 → 值（None 显式 NULL；缺省列不在映射中）。
async fn resolve_row<P: DataProvider>(
    conn: &mut PgConnection,
    resolver: &mut Resolver,
    provider: &P,
    spec: &TableSpec,
    meta: &TableMeta,
    row: &CsvRow,
) -> DataResult<ResolvedValues> {
    let mut values: ResolvedValues = ResolvedValues::new();

    for col in spec.columns {
        match col {
            Col::Info(_) => {}
            Col::Plain(db_col) => {
                let raw = row.cells.get(*db_col).cloned().unwrap_or_default();
                let column_meta = meta.columns.get(*db_col).ok_or_else(|| {
                    DataError::Internal(
                        msg("server.import_export.spec_missing")
                            .with("table", spec.table)
                            .with("column", db_col),
                    )
                })?;
                if raw.is_empty() {
                    if column_meta.nullable {
                        values.insert(db_col.to_string(), None);
                    } else if !column_meta.has_default {
                        return Err(DataError::Validation(
                            msg("server.import_export.required_field_missing")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", db_col),
                        ));
                    }
                    // 有默认值的列缺省，交给数据库填充
                    continue;
                }
                // 参与复合引用（"/" 路径）的名称列禁止包含分隔符
                if COMPOSITE_NAME_TABLES.contains(&(spec.table, *db_col)) && raw.contains('/') {
                    return Err(DataError::Validation(
                        msg("server.import_export.name_contains_separator")
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", db_col),
                    ));
                }
                if let Err(reason) = validate_value(column_meta, &raw) {
                    return Err(DataError::Validation(
                        reason
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", db_col)
                            .with("value", &raw),
                    ));
                }
                // 枚举白名单：按列拦截非法取值（大小写不敏感列先规范化）
                if let Some((_, _, case_insensitive, allowed)) = ENUM_WHITELISTS
                    .iter()
                    .find(|(t, c, _, _)| *t == spec.table && *c == *db_col)
                {
                    let normalized = if *case_insensitive {
                        raw.to_uppercase()
                    } else {
                        raw.clone()
                    };
                    if !allowed.contains(&normalized.as_str()) {
                        return Err(DataError::Validation(
                            msg("server.import_export.field_not_allowed")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", db_col)
                                .with("value", &raw)
                                .with("allowed", allowed.join("/")),
                        ));
                    }
                    values.insert(db_col.to_string(), Some(normalized));
                } else {
                    values.insert(db_col.to_string(), Some(raw));
                }
            }
            Col::Ref { csv, db, target } => {
                let raw = row.cells.get(*csv).cloned().unwrap_or_default();
                let nullable = meta.columns.get(*db).is_some_and(|m| m.nullable);
                if raw.is_empty() {
                    if nullable {
                        values.insert(db.to_string(), None);
                    } else {
                        return Err(DataError::Validation(
                            msg("server.import_export.required_field_missing")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", csv),
                        ));
                    }
                    continue;
                }
                let id = resolver
                    .resolve(conn, target, &row.cells, csv, spec.table, row.row_no)
                    .await?;
                values.insert(db.to_string(), Some(id));
            }
        }
    }

    // ip_version 由地址自动推导（与 API 的 detect_ip_version 同一实现）：
    // CSV 提供的手工值可能与地址族不一致，落库后破坏按版本过滤的查询
    if spec.table == "interface_ips"
        && let Some(Some(addr)) = values.get("ip_address")
    {
        let version: i16 = foims_common::net::detect_ip_version(addr)
            .map_err(|e| DataError::Validation(e.message().clone()))?;
        values.insert("ip_version".to_string(), Some(version.to_string()));
    }

    // MAC 归一：CSV 里的 MAC 与 API/SNMP 同口径落规范形态，并做全局
    // 唯一预检（导入键为 device_id+name，同行自更新不算冲突）
    if spec.table == "device_interfaces"
        && let Some(Some(mac)) = values.get("mac_address").cloned()
    {
        let trimmed = mac.trim();
        if trimmed.is_empty() {
            values.insert("mac_address".to_string(), None);
        } else {
            if !foims_common::net::valid_mac(trimmed) {
                return Err(DataError::Validation(
                    msg("server.device.validation.mac_format")
                        .with("table", spec.table)
                        .with("row", row.row_no),
                ));
            }
            let canonical = foims_common::net::canonical_mac(trimmed);
            let conflict: Option<String> = sqlx::query_scalar(
                r"SELECT di.id::text FROM device_interfaces di
                   WHERE di.mac_address IS NOT NULL
                     AND translate(upper(di.mac_address), ':-. ', '') = $1
                     AND NOT (di.device_id = $2::uuid AND di.name = $3)
                   LIMIT 1",
            )
            .bind(foims_common::net::normalize_mac(&canonical))
            .bind(
                values
                    .get("device_id")
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
            )
            .bind(values.get("name").cloned().flatten().unwrap_or_default())
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            if conflict.is_some() {
                return Err(DataError::Validation(
                    msg("server.device.interface.mac_exists")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("mac", &canonical),
                ));
            }
            values.insert("mac_address".to_string(), Some(canonical));
        }
    }

    // 设备凭据列明文 → 本实例密文
    if spec.table == "devices" {
        for col in DEVICE_SECRET_COLUMNS {
            if let Some(Some(plain)) = values.get(*col) {
                if plain.is_empty() {
                    continue;
                }
                let encrypted = provider.encrypt_password(plain).await?;
                // CSV 按“明文长度 ≤ 列宽”校验，而凭据以密文落库（+28 字节
                // 再 base64 膨胀），明文贴着列宽上限时密文可能溢出；
                // 提前给出明确的校验错误，而非等到写入期 value too long
                if let Some(len) = meta.columns.get(*col).and_then(|m| m.char_len)
                    && encrypted.chars().count() > len as usize
                {
                    return Err(DataError::Validation(
                        msg("server.import_export.credential_too_long")
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", *col)
                            .with("max_len", len),
                    ));
                }
                values.insert(col.to_string(), Some(encrypted));
            }
        }
    }

    Ok(values)
}

/// 专项校验：IP 地址必须属于设备所在房间绑定的网段
/// （房间未绑定任何网段时不做归属限制；snmp_neighbor_entries 为 SNMP 发现数据，
/// 可能含外来地址，不做此校验）。
async fn validate_ip_in_room(
    conn: &mut PgConnection,
    room_cidr_cache: &mut HashMap<String, Vec<Option<String>>>,
    subnet_cidr_cache: &mut HashMap<String, (Option<String>, Option<String>)>,
    interface_room_cache: &mut HashMap<String, String>,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let ip_str = values
        .get("ip_address")
        .cloned()
        .flatten()
        .unwrap_or_default();
    let interface_id = values
        .get("device_interface_id")
        .cloned()
        .flatten()
        .unwrap_or_default();
    let Some(ip) = crate::names::parse_inet(&ip_str) else {
        return Err(DataError::Validation(
            msg("server.import_export.field_invalid_ip")
                .with("table", "interface_ips")
                .with("row", row.row_no)
                .with("column", "ip_address")
                .with("value", &ip_str),
        ));
    };

    // IP 必须落在其子网的同族 CIDR 内（不变量 I4）：CSV 可能把地址与
    // 网段配错（甚至跨族），落库后 IP 与其子网自相矛盾
    let subnet_id = values
        .get("subnet_id")
        .cloned()
        .flatten()
        .unwrap_or_default();
    if !subnet_id.is_empty() {
        let cidrs = if let Some(hit) = subnet_cidr_cache.get(&subnet_id) {
            hit.clone()
        } else {
            let hit: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT ipv4_cidr::text, ipv6_cidr::text FROM network_cidrs WHERE id = $1::uuid",
            )
            .bind(&subnet_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            let Some(cidrs) = hit else {
                return Err(DataError::Validation(
                    msg("server.import_export.ref_not_found")
                        .with("table", "interface_ips")
                        .with("row", row.row_no)
                        .with("column", "network_name")
                        .with("value", &subnet_id),
                ));
            };
            subnet_cidr_cache.insert(subnet_id.clone(), cidrs.clone());
            cidrs
        };
        let contained = [cidrs.0, cidrs.1].into_iter().flatten().any(|cidr| {
            crate::names::parse_cidr(&cidr)
                .is_some_and(|(net, prefix)| crate::names::ip_in_cidr(ip, net, prefix))
        });
        if !contained {
            return Err(DataError::Validation(
                msg("server.ip.not_in_subnet")
                    .with("table", "interface_ips")
                    .with("row", row.row_no)
                    .with("ip", &ip_str),
            ));
        }
    }

    let room_id = if let Some(room_id) = interface_room_cache.get(&interface_id) {
        room_id.clone()
    } else {
        let Some((_, room_id)) = resolve::interface_owner(conn, &interface_id).await? else {
            return Err(DataError::Validation(
                msg("server.import_export.ref_not_found")
                    .with("table", "interface_ips")
                    .with("row", row.row_no)
                    .with("column", "interface_name")
                    .with(
                        "value",
                        row.cells.get("interface_name").cloned().unwrap_or_default(),
                    ),
            ));
        };
        interface_room_cache.insert(interface_id, room_id.clone());
        room_id
    };

    let cidrs = if let Some(hit) = room_cidr_cache.get(&room_id) {
        hit.clone()
    } else {
        let loaded = resolve::room_cidrs(conn, &room_id).await?;
        room_cidr_cache.insert(room_id.clone(), loaded.clone());
        loaded
    };
    if cidrs.is_empty() {
        // 房间未绑定网段：无法做房间归属校验，跳过（IP 归属子网本身
        // 已由 interface_ips.subnet_id NOT NULL 与 CSV network_name 必填保证）
        return Ok(());
    }

    let matched = cidrs
        .iter()
        .flatten()
        .filter_map(|c| crate::names::parse_cidr(c))
        .any(|(net, prefix)| crate::names::ip_in_cidr(ip, net, prefix));
    if !matched {
        let room_name = resolve::room_name_of(conn, &room_id).await;
        return Err(DataError::Validation(
            msg("server.import_export.ip_not_in_room_subnet")
                .with("table", "interface_ips")
                .with("row", row.row_no)
                .with("ip", &ip_str)
                .with("room", room_name),
        ));
    }
    Ok(())
}

/// 专项校验：设备的空间挂载点（不变量 I1/I5）。
///
/// - `workstation_id` 与 `position_id` 互斥（同时设置则 room_id 无法
///   同时满足两个父级房间，入库必因触发器失败）；
/// - 工位/机位所属房间必须等于 `room_id`，避免导入绕过应用层联动
///   写出不一致的去规范化副本。
///
/// 缺省列（CSV 未提供）不做约束，由库侧触发器/CHECK 兜底。
async fn validate_device_location(
    conn: &mut PgConnection,
    cache: &mut HashMap<String, Option<bool>>,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let read = |key: &str| values.get(key).cloned().flatten().unwrap_or_default();
    let workstation_id = read("workstation_id");
    let position_id = read("position_id");
    let room_id = read("room_id");

    if !workstation_id.is_empty() && !position_id.is_empty() {
        return Err(DataError::Validation(
            msg("server.import_export.workstation_position_conflict")
                .with("table", "devices")
                .with("row", row.row_no)
                .with("column", "position"),
        ));
    }

    if room_id.is_empty() {
        return Ok(());
    }

    // 父级房间与 room_id 不一致视为病态数据；同一挂载点跨行复用结果。
    let location_id = if !workstation_id.is_empty() {
        format!("workstation:{workstation_id}:{room_id}")
    } else if !position_id.is_empty() {
        format!("position:{position_id}:{room_id}")
    } else {
        return Ok(());
    };
    let mismatch = if let Some(hit) = cache.get(&location_id) {
        *hit
    } else {
        let queried = if !workstation_id.is_empty() {
            sqlx::query_scalar::<_, bool>(
                "SELECT room_id IS DISTINCT FROM $2::uuid FROM workstations WHERE id = $1::uuid",
            )
            .bind(&workstation_id)
            .bind(&room_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?
        } else {
            sqlx::query_scalar::<_, bool>(
                r"SELECT c.room_id IS DISTINCT FROM $2::uuid
                   FROM positions p JOIN cabinets c ON p.cabinet_id = c.id
                   WHERE p.id = $1::uuid",
            )
            .bind(&position_id)
            .bind(&room_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?
        };
        cache.insert(location_id, queried);
        queried
    };

    match mismatch {
        // 引用不存在时留给外键报错（与其它 Ref 列的语义一致）
        None => Ok(()),
        Some(true) => Err(DataError::Validation(
            msg("server.import_export.room_mismatch")
                .with("table", "devices")
                .with("row", row.row_no)
                .with("column", "room_name"),
        )),
        Some(false) => Ok(()),
    }
}

/// 房间功率上限批量复核：一次 SUM 取出本批涉及房间的最终分配值。
async fn validate_room_power_batch(
    conn: &mut PgConnection,
    limits: &[(String, i32)],
) -> DataResult<()> {
    if limits.is_empty() {
        return Ok(());
    }
    let ids = limits
        .iter()
        .filter_map(|(id, _)| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT room_id::text, COALESCE(SUM(power_watts), 0) \
         FROM devices WHERE room_id = ANY($1::uuid[]) GROUP BY room_id",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let allocated = rows.into_iter().collect::<HashMap<_, _>>();
    for (room_id, total) in limits {
        let used = allocated.get(room_id).copied().unwrap_or_default();
        if used > i64::from(*total) {
            return Err(DataError::Validation(
                msg("server.room.power_exceeded")
                    .with("allocated", used)
                    .with("total", total),
            ));
        }
    }
    Ok(())
}

/// 机柜功率上限批量复核：一次 SUM 取出本批涉及机柜的最终分配值。
async fn validate_cabinet_power_batch(
    conn: &mut PgConnection,
    limits: &[(String, i32)],
) -> DataResult<()> {
    if limits.is_empty() {
        return Ok(());
    }
    let ids = limits
        .iter()
        .filter_map(|(id, _)| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id::text, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1::uuid[]) GROUP BY p.cabinet_id",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let allocated = rows.into_iter().collect::<HashMap<_, _>>();
    for (cabinet_id, total) in limits {
        let used = allocated.get(cabinet_id).copied().unwrap_or_default();
        if used > i64::from(*total) {
            return Err(DataError::Validation(
                msg("server.cabinet.power_exceeded")
                    .with("allocated", used)
                    .with("total", total),
            ));
        }
    }
    Ok(())
}

/// 本批设备功率的集合校验。所有 upsert 已落库，SUM 包含最终状态；
/// 房间→机柜的锁序与 API 一致，避免与并发设备写入交错。
async fn validate_devices_power(conn: &mut PgConnection, device_ids: &[String]) -> DataResult<()> {
    let ids = device_ids
        .iter()
        .map(|id| {
            uuid::Uuid::parse_str(id).map_err(|e| {
                DataError::Internal(msg("server.import_export.spec_missing").with("error", e))
            })
        })
        .collect::<DataResult<Vec<_>>>()?;
    let devices: Vec<(String, Option<String>, Option<i32>)> = sqlx::query_as(
        "SELECT room_id::text, position_id::text, power_watts \
         FROM devices WHERE id = ANY($1::uuid[])",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;

    let mut room_ids: HashSet<String> = HashSet::new();
    let mut position_ids: HashSet<String> = HashSet::new();
    let mut room_max_power: HashMap<String, i32> = HashMap::new();
    let mut position_power: HashMap<String, i32> = HashMap::new();
    for (room_id, position_id, power) in devices {
        let power = power.unwrap_or(0).max(0);
        room_ids.insert(room_id.clone());
        *room_max_power.entry(room_id).or_default() = room_max_power
            .get(&room_id)
            .copied()
            .unwrap_or_default()
            .max(power);
        if let Some(position_id) = position_id {
            position_ids.insert(position_id.clone());
            position_power.insert(position_id, power);
        }
    }

    let mut room_ids = room_ids.into_iter().collect::<Vec<_>>();
    room_ids.sort();
    let room_uuids = room_ids
        .iter()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let room_limits: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT id::text, total_power_watts FROM rooms \
         WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
    )
    .bind(&room_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let room_allocated: Vec<(String, i64)> = sqlx::query_as(
        "SELECT room_id::text, COALESCE(SUM(power_watts), 0) \
         FROM devices WHERE room_id = ANY($1::uuid[]) GROUP BY room_id",
    )
    .bind(&room_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let room_allocated = room_allocated.into_iter().collect::<HashMap<_, _>>();
    for (room_id, total) in room_limits {
        let Some(total) = total else {
            continue;
        };
        let allocated = room_allocated.get(&room_id).copied().unwrap_or_default();
        if allocated > i64::from(total) {
            return Err(DataError::Validation(
                msg("server.device.room_power_exceeded")
                    .with("allocated", allocated)
                    .with(
                        "power",
                        room_max_power.get(&room_id).copied().unwrap_or_default(),
                    )
                    .with("total", total),
            ));
        }
    }

    if position_ids.is_empty() {
        return Ok(());
    }
    let position_ids = position_ids.into_iter().collect::<Vec<_>>();
    let positions: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT id::text, cabinet_id::text FROM positions WHERE id = ANY($1::uuid[])",
    )
    .bind(
        position_ids
            .iter()
            .filter_map(|id| uuid::Uuid::parse_str(id).ok())
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let positions_map = positions.into_iter().collect::<HashMap<_, _>>();
    let cabinet_ids = positions_map
        .values()
        .flatten()
        .cloned()
        .collect::<HashSet<_>>();
    let cabinet_ids = cabinet_ids.into_iter().collect::<Vec<_>>();
    let cabinet_uuids = cabinet_ids
        .iter()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let cabinet_limits: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT id::text, total_power_watts FROM cabinets \
         WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
    )
    .bind(&cabinet_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let cabinet_allocated: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id::text, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1::uuid[]) GROUP BY p.cabinet_id",
    )
    .bind(&cabinet_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let cabinet_allocated = cabinet_allocated.into_iter().collect::<HashMap<_, _>>();
    let mut cabinet_max_power: HashMap<String, i32> = HashMap::new();
    for (position_id, power) in position_power {
        if let Some(Some(cabinet_id)) = positions_map.get(&position_id) {
            let current = cabinet_max_power.entry(cabinet_id.clone()).or_default();
            *current = (*current).max(power);
        }
    }
    for (cabinet_id, total) in cabinet_limits {
        let Some(total) = total else {
            continue;
        };
        let allocated = cabinet_allocated
            .get(&cabinet_id)
            .copied()
            .unwrap_or_default();
        if allocated > i64::from(total) {
            return Err(DataError::Validation(
                msg("server.device.cabinet_power_exceeded")
                    .with("allocated", allocated)
                    .with(
                        "power",
                        cabinet_max_power
                            .get(&cabinet_id)
                            .copied()
                            .unwrap_or_default(),
                    )
                    .with("total", total),
            ));
        }
    }
    Ok(())
}

/// 组织模板行结构校验：levels 走 `foims_common::org_levels` 的全仓库
/// 唯一校验实现（根唯一/子级类型已定义/环检测/深度上限），与 API 端
/// 天然同源，不合格整批回滚；错误消息沿用 `server.org_template.validation.*`。
fn validate_template_levels(values: &ResolvedValues, row: &CsvRow) -> DataResult<()> {
    let Some(Some(levels_text)) = values.get("levels") else {
        // 缺省交由数据库 NOT NULL 约束报告
        return Ok(());
    };
    let levels: serde_json::Value = serde_json::from_str(levels_text).map_err(|e| {
        DataError::Validation(
            msg("server.import_export.field_invalid_json_detail")
                .with("table", "org_templates")
                .with("row", row.row_no)
                .with("column", "levels")
                .with("value", levels_text)
                .with("detail", e.to_string()),
        )
    })?;
    // 返回值（根类型名）仅供 API 端消费，导入路径只判定合法性
    foims_common::org_levels::validate_levels_mapping(&levels)
        .map(|_| ())
        .map_err(DataError::Validation)
}

/// 组织行 type_path 校验：在模板表导入完成后（同一事务内可见），
/// type_path 必须能被某个模板的 levels 解析（根锚点 0 + 逐级索引导航，
/// 与组织 API 端共用 `foims_common::org_levels` 同源规则），
/// 不可解析拒绝该行，避免存量节点在组织编辑接口持续报错。
async fn validate_org_type_path(
    conn: &mut PgConnection,
    templates: &mut HashMap<String, serde_json::Value>,
    parents: &mut HashMap<String, (Option<String>, String, Option<String>)>,
    values: &mut ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let type_path = match values.get("type_path").cloned().flatten() {
        Some(path) if !path.is_empty() => path,
        None if values.get("parent_id").cloned().flatten().is_none() => {
            // 根节点 type_path 有数据库默认值 "0"，缺省时显式补齐，
            // 同时保证后续模板解析使用同一值。
            values.insert("type_path".to_string(), Some("0".to_string()));
            "0".to_string()
        }
        _ => {
            return Err(DataError::Validation(
                msg("server.import_export.required_field_missing")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path"),
            ));
        }
    };
    let parent_id = values
        .get("parent_id")
        .cloned()
        .flatten()
        .unwrap_or_default();
    let explicit_template = values.get("template_id").cloned().flatten();

    // 根节点 type_path 只能为 "0"。新建根必须显式选择模板；更新既有根
    // 省略 template_name 时沿用库内模板，避免全量导出缺列场景误伤更新。
    if parent_id.is_empty() {
        if type_path != "0" {
            return Err(DataError::Validation(
                msg("server.organization.root_type_path_invalid")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path")
                    .with("value", &type_path),
            ));
        }
        if explicit_template.is_none() {
            let name = values.get("name").cloned().flatten().unwrap_or_default();
            let existing_template: Option<Option<String>> = sqlx::query_scalar(
                "SELECT template_id::text FROM organizations \
                 WHERE parent_id IS NULL AND name = $1",
            )
            .bind(&name)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            match existing_template {
                Some(Some(template_id)) => {
                    values.insert("template_id".to_string(), Some(template_id));
                }
                Some(None) | None => {
                    validate_root_org(None, &type_path).map_err(|message| {
                        DataError::Validation(
                            message
                                .with("table", "organizations")
                                .with("row", row.row_no),
                        )
                    })?;
                }
            }
        }
    }

    // 父组织上下文只查一次；父节点可能是本事务先前导入的行。
    if !parent_id.is_empty() && !parents.contains_key(&parent_id) {
        let parent = sqlx::query_as::<_, (Option<String>, String, Option<String>)>(
            "SELECT template_id::text, type_path, description FROM organizations WHERE id = $1::uuid",
        )
        .bind(&parent_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)?;
        if let Some(parent) = parent {
            parents.insert(parent_id.clone(), parent);
        }
    }
    let parent = parents.get(&parent_id).cloned();
    if !parent_id.is_empty() {
        let Some((parent_template, parent_path, _)) = parent else {
            // 父引用不存在时由外键/引用解析给出错误，这里不重复报。
            return Ok(());
        };
        let Some(parent_template) = parent_template else {
            return Err(DataError::Validation(
                msg("server.organization.parent_template_missing")
                    .with("table", "organizations")
                    .with("row", row.row_no),
            ));
        };
        if let Err(message) = inherit_child_template(explicit_template.as_deref(), &parent_template)
        {
            return Err(DataError::Validation(
                message
                    .with("table", "organizations")
                    .with("row", row.row_no),
            ));
        }
        // API 强制子节点继承父模板；CSV 省略 template_name 时自动补齐。
        values.insert("template_id".to_string(), Some(parent_template.clone()));
        let levels = load_org_template(conn, templates, &parent_template).await?;
        let parent_type = foims_common::org_levels::resolve_type_name(&levels, &parent_path)
            .map_err(|_| {
                DataError::Validation(
                    msg("server.import_export.template_unresolved")
                        .with("table", "organizations")
                        .with("row", row.row_no)
                        .with("column", "parent_path")
                        .with("value", &parent_path),
                )
            })?;
        let expected = allowed_child_paths(&levels, &parent_type, &parent_path);
        if !expected.contains(&type_path) {
            return Err(DataError::Validation(
                msg("server.organization.type_path_mismatch")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path")
                    .with("type", parent_type)
                    .with("expected", expected.join("、"))
                    .with("actual", &type_path),
            ));
        }
    }

    // 最终按本行实际模板验证路径可解析，阻止跨模板或越界索引。
    let Some(template_id) = values.get("template_id").cloned().flatten() else {
        return Ok(());
    };
    let levels = load_org_template(conn, templates, &template_id).await?;
    if foims_common::org_levels::resolve_type_name(&levels, &type_path).is_err() {
        return Err(DataError::Validation(
            msg("server.import_export.template_unresolved")
                .with("table", "organizations")
                .with("row", row.row_no)
                .with("column", "type_path")
                .with("value", type_path),
        ));
    }
    Ok(())
}

/// 根组织必须显式指定模板且 type_path 为 "0"。
fn validate_root_org(
    template_id: Option<&str>,
    type_path: &str,
) -> Result<(), foims_common::AppMessage> {
    if template_id.is_none() {
        return Err(
            msg("server.organization.root_template_required").with("column", "template_name")
        );
    }
    if type_path != "0" {
        return Err(msg("server.organization.root_type_path_invalid")
            .with("column", "type_path")
            .with("value", type_path));
    }
    Ok(())
}

/// 子节点模板必须继承父模板；返回最终应写入的模板 id。
fn inherit_child_template(
    explicit: Option<&str>,
    parent_template: &str,
) -> Result<String, foims_common::AppMessage> {
    if let Some(explicit) = explicit
        && explicit != parent_template
    {
        return Err(msg("server.organization.type_path_mismatch")
            .with("column", "template_name")
            .with("actual", explicit));
    }
    Ok(parent_template.to_string())
}

/// 按模板中父类型的子级顺序计算 API 允许的直接子路径。
fn allowed_child_paths(
    levels: &serde_json::Value,
    parent_type: &str,
    parent_path: &str,
) -> Vec<String> {
    levels
        .as_object()
        .and_then(|map| map.get(parent_type))
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .enumerate()
                .map(|(index, _)| format!("{parent_path}.{index}"))
                .collect()
        })
        .unwrap_or_default()
}

/// 读取并缓存单个组织模板的 levels，数据库错误原样传播。
async fn load_org_template(
    conn: &mut PgConnection,
    cache: &mut HashMap<String, serde_json::Value>,
    template_id: &str,
) -> DataResult<serde_json::Value> {
    if let Some(levels) = cache.get(template_id) {
        return Ok(levels.clone());
    }
    let levels = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT levels FROM org_templates WHERE id = $1::uuid",
    )
    .bind(template_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(DataError::from)?
    .ok_or_else(|| {
        DataError::Validation(msg("server.org_template.not_found").with("id", template_id))
    })?;
    cache.insert(template_id.to_string(), levels.clone());
    Ok(levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 组织根节点必须有模板且路径为零() {
        assert!(validate_root_org(Some("template-a"), "0").is_ok());
        let missing = validate_root_org(None, "0");
        assert_eq!(
            missing.map_err(|e| e.key().to_string()).unwrap_err(),
            "server.organization.root_template_required"
        );
        let bad_path = validate_root_org(Some("template-a"), "0.1");
        assert_eq!(
            bad_path.map_err(|e| e.key().to_string()).unwrap_err(),
            "server.organization.root_type_path_invalid"
        );
    }

    #[test]
    fn 子组织模板继承或必须与父模板一致() {
        assert_eq!(
            inherit_child_template(None, "parent-template").as_deref(),
            Ok("parent-template")
        );
        assert_eq!(
            inherit_child_template(Some("parent-template"), "parent-template").as_deref(),
            Ok("parent-template")
        );
        assert_eq!(
            inherit_child_template(Some("other-template"), "parent-template")
                .map_err(|e| e.key().to_string())
                .unwrap_err(),
            "server.organization.type_path_mismatch"
        );
    }

    #[test]
    fn 子路径按父模板子级顺序计算() {
        let levels = serde_json::json!({
            "公司": ["部门", "科室"],
            "部门": [],
            "科室": []
        });
        assert_eq!(
            allowed_child_paths(&levels, "公司", "0"),
            vec!["0.0", "0.1"]
        );
        assert!(allowed_child_paths(&levels, "部门", "0.0").is_empty());
    }
}
