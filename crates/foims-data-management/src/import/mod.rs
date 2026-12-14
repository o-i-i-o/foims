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
use crate::spec::{self, COMPOSITE_NAME_TABLES, Col, DEVICE_SECRET_COLUMNS, TableSpec, Target};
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
    ("devices", "ipmi_auth_algo", false, &["sha1", "sha256"]),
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
) -> DataResult<(Vec<serde_json::Value>, Response)> {
    let (filename, file_data) = read_upload(&mut payload).await?;
    let bundles = parse_bundles(&filename, &file_data)?;

    let pool = provider.pool()?;
    let mut conn = pool.acquire().await.map_err(DataError::from)?;
    let device_write_locks = lock_imported_devices(&mut conn, &bundles).await?;
    let mut tx = conn.begin().await.map_err(DataError::from)?;
    let touches_templates = bundles
        .iter()
        .any(|bundle| matches!(bundle.spec.table, "org_templates" | "organizations"));
    // 房间组织归属与员工挂靠也使用组织行锁；导入提前取同一把组织路径
    // 咨询锁，保持与房间更新 API 相同的“组织路径→房间→组织行”顺序。
    let touches_organization_paths = bundles.iter().any(|bundle| {
        matches!(
            bundle.spec.table,
            "org_templates" | "organizations" | "rooms" | "employees"
        )
    });
    // 固定先组织路径、后网段的全局锁顺序；两类锁均为事务级可重入。
    if touches_organization_paths {
        foims_common::db::acquire_organization_path_write_lock(&mut tx)
            .await
            .map_err(DataError::from)?;
    }
    // 与区域/网段 API 保持相同的“先取全局网络写锁、再写入”顺序。
    // 该锁是事务级可重入咨询锁，后面的最终状态复核可再次获取。
    if bundles.iter().any(|bundle| {
        matches!(
            bundle.spec.table,
            "network_regions" | "network_cidrs" | "interface_ips"
        )
    }) {
        foims_resource::network::acquire_network_cidr_write_lock(&mut tx)
            .await
            .map_err(DataError::from)?;
    }

    let mut summary: Vec<serde_json::Value> = Vec::new();
    let mut original_template_levels: HashMap<uuid::Uuid, serde_json::Value> = HashMap::new();
    if touches_templates {
        // 即使本批只有 organizations，也可能通过父子继承引用模板。
        // 在任何模板/组织写入前锁定并保存全部现有模板，阻止并发更新
        // 在最终兼容复核前提交新 levels。
        let rows: Vec<(uuid::Uuid, serde_json::Value)> =
            sqlx::query_as("SELECT id, levels FROM org_templates ORDER BY id FOR UPDATE")
                .fetch_all(&mut *tx)
                .await
                .map_err(DataError::from)?;
        original_template_levels.extend(rows);
    }
    lock_imported_rooms(&mut tx, &bundles).await?;
    let mut imported_region_ids: Vec<uuid::Uuid> = Vec::new();
    let mut imported_room_ids: Vec<uuid::Uuid> = Vec::new();
    let mut imported_subnet_ids: Vec<uuid::Uuid> = Vec::new();
    let mut imported_employee_ids: Vec<uuid::Uuid> = Vec::new();
    let mut imported_position_ids: Vec<uuid::Uuid> = Vec::new();
    let mut imported_cabinet_ids: Vec<uuid::Uuid> = Vec::new();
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
            } else if *table == "rooms" {
                // 已存在房间在事务开始时按 UUID 排序预锁；尚不存在的新房间
                // 无法预锁，统一按名称 INSERT/UPSERT，避免并发批次交叉等待
                // 唯一索引记录。
                ordered.sort_by(|left, right| {
                    left.cells
                        .get("name")
                        .cmp(&right.cells.get("name"))
                        .then_with(|| left.row_no.cmp(&right.row_no))
                });
            }

            // 设备行先完成引用解析，并在任何设备 UPSERT 前统一锁住新旧
            // 空间父级。主循环复用结果，避免重复加密凭据。
            let mut resolved_devices: HashMap<usize, ResolvedValues> = HashMap::new();
            if *table == "devices" {
                for row in &ordered {
                    let mut values =
                        resolve_row(&mut tx, &mut resolver, &provider, spec, &meta, row).await?;
                    normalize_row_key(table, &mut values);
                    resolved_devices.insert(row.row_no, values);
                }
                lock_imported_device_parents(&mut tx, resolved_devices.values()).await?;
                // 与模板删除共用行锁，避免 COUNT 后被 ON DELETE SET NULL。
                let template_ids = resolved_devices
                    .values()
                    .filter_map(|values| {
                        values
                            .get("template_id")
                            .and_then(|value| value.as_deref())
                            .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    })
                    .collect::<Vec<_>>();
                foims_resource::device::lock_device_template_rows(&mut tx, &template_ids)
                    .await
                    .map_err(DataError::from)?;
            }

            let mut seen_keys: HashSet<Vec<Option<String>>> = HashSet::new();
            let mut imported_device_ids: Vec<String> = Vec::new();
            let mut power_limit_ids: Vec<(String, i32)> = Vec::new();
            let mut location_room_cache: HashMap<String, Option<bool>> = HashMap::new();
            for row in &ordered {
                let mut values = if *table == "devices" {
                    resolved_devices.remove(&row.row_no).ok_or_else(|| {
                        DataError::Internal(
                            msg("server.import_export.spec_missing")
                                .with("table", table)
                                .with("row", row.row_no),
                        )
                    })?
                } else {
                    let mut values =
                        resolve_row(&mut tx, &mut resolver, &provider, spec, &meta, row).await?;
                    normalize_row_key(table, &mut values);
                    values
                };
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
                    validate_ip_in_room(&mut tx, &values, row).await?;
                }
                let (row_id, is_update) = upsert_row(&mut tx, spec, &meta, &values).await?;
                if let Ok(id) = uuid::Uuid::parse_str(&row_id) {
                    match *table {
                        "network_regions" => imported_region_ids.push(id),
                        "rooms" => imported_room_ids.push(id),
                        "room_networks" => {
                            if let Some(room_id) = values
                                .get("room_id")
                                .and_then(|value| value.as_deref())
                                .and_then(|value| uuid::Uuid::parse_str(value).ok())
                            {
                                imported_room_ids.push(room_id);
                            }
                        }
                        "network_cidrs" => imported_subnet_ids.push(id),
                        "employees" => imported_employee_ids.push(id),
                        "positions" => imported_position_ids.push(id),
                        // 只导入子表、不带 rooms 时，也必须复核目标房间的
                        // 房型和管理人组织；room_id 已由引用解析为 UUID。
                        "workstations" | "cabinets" => {
                            if *table == "cabinets" {
                                imported_cabinet_ids.push(id);
                            }
                            if let Some(room_id) = values
                                .get("room_id")
                                .and_then(|value| value.as_deref())
                                .and_then(|value| uuid::Uuid::parse_str(value).ok())
                            {
                                imported_room_ids.push(room_id);
                            }
                        }
                        _ => {}
                    }
                }
                validate_import_business_row(&mut tx, spec, &values, &row_id, row).await?;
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
            // 模板可能在本轮稍后的组织行中继续修正路径，因此存量节点的
            // 兼容性在所有表写入完成后统一复核。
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

    if !imported_employee_ids.is_empty() {
        let managed_room_ids: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT room_id FROM workstations \
             WHERE manager_employee_id = ANY($1::uuid[])",
        )
        .bind(&imported_employee_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(DataError::from)?;
        imported_room_ids.extend(managed_room_ids);
    }
    imported_room_ids.sort();
    imported_room_ids.dedup();
    imported_subnet_ids.sort();
    imported_subnet_ids.dedup();
    imported_region_ids.sort();
    imported_region_ids.dedup();
    // 容量在全部机柜/机位写入后按最终状态复核：先收集被导入机位当前
    // 所属机柜，再与本批显式更新的机柜合并，覆盖“只改机位”和“只缩容”。
    if !imported_position_ids.is_empty() {
        let position_cabinet_ids: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT cabinet_id FROM positions \
             WHERE id = ANY($1::uuid[]) AND cabinet_id IS NOT NULL",
        )
        .bind(&imported_position_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(DataError::from)?;
        imported_cabinet_ids.extend(position_cabinet_ids);
    }
    imported_cabinet_ids.sort();
    imported_cabinet_ids.dedup();
    foims_resource::position::validate_cabinets_positions_capacity(&mut tx, &imported_cabinet_ids)
        .await
        .map_err(DataError::from)?;
    for room_id in imported_room_ids {
        foims_resource::room::validate_room_final_state(&mut tx, room_id)
            .await
            .map_err(DataError::from)?;
    }
    for subnet_id in imported_subnet_ids {
        foims_resource::network::validate_network_cidr_state(&mut tx, subnet_id)
            .await
            .map_err(DataError::from)?;
    }
    for region_id in imported_region_ids {
        foims_resource::network_region::validate_region_networks_state(&mut tx, region_id)
            .await
            .map_err(DataError::from)?;
    }

    foims_organization::org_template::validate_imported_template_paths(
        &mut tx,
        &original_template_levels,
    )
    .await
    .map_err(DataError::from)?;

    tx.commit().await.map_err(DataError::from)?;
    for lock in &device_write_locks {
        lock.mark_applied();
    }

    let response = ok_json(
        json!({"results": summary.clone()}),
        "server.import_export.import_success",
    );
    Ok((summary, response))
}

/// 导入涉及设备表或设备子资源时，锁住对应设备的人工写代次。
/// 新设备尚不存在，无需等待旧采集批次；已存在设备按路径解析后排序去重，
/// 避免不同导入请求之间形成锁顺序反转。
async fn lock_imported_devices(
    conn: &mut PgConnection,
    bundles: &[TableBundle],
) -> DataResult<Vec<foims_resource::device::ManualInterfaceWrite>> {
    let touches_devices = bundles.iter().any(|bundle| {
        matches!(
            bundle.spec.table,
            "devices"
                | "device_nics"
                | "device_interfaces"
                | "interface_ips"
                | "topology_connections"
                | "topology_connection_members"
        )
    });
    if !touches_devices {
        return Ok(Vec::new());
    }
    let paths = collect_imported_device_paths(bundles);
    let mut ids = Vec::new();
    for path in paths {
        let Some((room, name)) = crate::names::split_room_scoped(&path) else {
            continue;
        };
        let id: Option<uuid::Uuid> = sqlx::query_scalar(
            "SELECT d.id FROM devices d JOIN rooms r ON r.id = d.room_id \
             WHERE r.name = $1 AND d.name = $2",
        )
        .bind(room)
        .bind(name)
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)?;
        if let Some(id) = id {
            ids.push(id);
        }
    }
    ids.sort();
    ids.dedup();
    let mut locks = Vec::with_capacity(ids.len());
    for id in ids {
        locks.push(
            foims_resource::device::lock_manual_interface_write(id)
                .await
                .map_err(|error| DataError::Validation(error_message(error)))?,
        );
    }
    Ok(locks)
}

/// 收集会改变接口、IP、拓扑或设备 SNMP 配置的设备路径。
/// devices 行本身只有分开的 room_name/name，其余设备子表和拓扑行使用
/// 已编码的 `房间/设备` 引用；成员行的 source/target 仅为导出信息列，
/// 真正的设备路径在 device 列，需一并覆盖。
fn device_business_key(row: &CsvRow) -> Option<(String, String)> {
    let room = row.cells.get("room_name")?;
    let name = row.cells.get("name")?;
    (!room.is_empty() && !name.is_empty()).then(|| (room.clone(), name.clone()))
}

fn imported_device_business_keys(bundles: &[TableBundle]) -> Vec<(String, String)> {
    bundles
        .iter()
        .filter(|bundle| bundle.spec.table == "devices")
        .flat_map(|bundle| bundle.rows.iter())
        .filter_map(device_business_key)
        .collect()
}

fn collect_imported_device_paths(bundles: &[TableBundle]) -> HashSet<String> {
    let mut paths = HashSet::new();
    for bundle in bundles {
        for row in &bundle.rows {
            if bundle.spec.table == "devices"
                && let Some((room, name)) = device_business_key(row)
            {
                paths.insert(format!("{room}/{name}"));
            }
            for column in ["device", "source_device", "target_device"] {
                if let Some(value) = row.cells.get(column)
                    && !value.is_empty()
                {
                    paths.insert(value.clone());
                }
            }
        }
    }
    paths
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
                let slash_forbidden =
                    COMPOSITE_NAME_TABLES.contains(&(spec.table, *db_col)) && raw.contains('/');
                let colon_forbidden = crate::spec::COLON_FORBIDDEN_TABLES
                    .contains(&(spec.table, *db_col))
                    && raw.contains(':');
                if slash_forbidden || colon_forbidden {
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
                if *col == "ipmi_password" && plain.chars().count() > 20 {
                    return Err(DataError::Validation(
                        msg("server.device.validation.ipmi_password_length")
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", *col),
                    ));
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
/// UPSERT 后的逐行业务校验入口。数据库中的最终行已经包含未在 CSV 中
/// 提供的旧列，因此范围、SNMP 等规则不能只看本次 `values`。
async fn validate_import_business_row(
    conn: &mut PgConnection,
    spec: &crate::spec::TableSpec,
    values: &ResolvedValues,
    row_id: &str,
    row: &CsvRow,
) -> DataResult<()> {
    let context = |error: foims_common::AppMessage| {
        DataError::Validation(error.with("table", spec.table).with("row", row.row_no))
    };
    let uuid = uuid::Uuid::parse_str(row_id).map_err(|_| {
        DataError::Internal(msg("server.import_export.spec_missing").with("column", "id"))
    })?;
    let required_i32 = |column: &str| -> Option<i32> {
        values
            .get(column)
            .and_then(|value| value.as_deref())
            .and_then(|value| value.parse::<i32>().ok())
    };
    // 布局坐标在数据库中为 NOT NULL；空 CSV 值表示沿用默认值或旧行。
    // 校验必须读取最终行，否则只更新 x 的行会把未提供的 width/height
    // 错当成 0 而拒绝。
    let final_layout: Option<(i32, i32, i32, i32, i32)> = if matches!(
        spec.table,
        "workstation_layouts" | "cabinet_layouts" | "element_layouts"
    ) {
        Some(
            sqlx::query_as(
                "SELECT x, y, width, height, rotation FROM (
                        SELECT id, x, y, width, height, rotation FROM workstation_layouts
                        UNION ALL SELECT id, x, y, width, height, rotation FROM cabinet_layouts
                        UNION ALL SELECT id, x, y, width, height, rotation FROM element_layouts
                    ) layout WHERE id = $1",
            )
            .bind(uuid)
            .fetch_one(&mut *conn)
            .await
            .map_err(DataError::from)?,
        )
    } else {
        None
    };
    let check_i32 = |column: &str,
                     value: i32,
                     validator: fn(i32) -> Result<(), validator::ValidationError>|
     -> DataResult<()> {
        validator(value).map_err(|_| {
            context(
                msg("server.common.invalid_param")
                    .with("param", column)
                    .with("value", value),
            )
        })
    };

    match spec.table {
        "cabinets" => {
            if let Some(capacity) = required_i32("capacity") {
                check_i32("capacity", capacity, |value| {
                    if (1..=48).contains(&value) {
                        Ok(())
                    } else {
                        Err(validator::ValidationError::new("capacity"))
                    }
                })?;
            }
            if let Some(power) = required_i32("total_power_watts") {
                check_i32(
                    "total_power_watts",
                    power,
                    foims_models::validate_power_watts,
                )?;
            }
        }
        "rooms" => {
            if let Some(power) = required_i32("total_power_watts") {
                check_i32(
                    "total_power_watts",
                    power,
                    foims_models::validate_power_watts,
                )?;
            }
            // 组织/房型与现存子项的兼容在全部工位、机柜行写入后统一复核，
            // 允许同一批 CSV 先换组织、再修正管理人或调整子项。
        }
        "positions" => {
            let current: Option<(i32, i32)> =
                sqlx::query_as("SELECT start_u, end_u FROM positions WHERE id = $1")
                    .bind(uuid)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(DataError::from)?;
            if let Some((start_u, end_u)) = current {
                // 范围只检查本次显式提供的列，避免历史旧值阻断无关字段更新。
                for (column, value) in [("start_u", start_u), ("end_u", end_u)] {
                    if required_i32(column).is_some() {
                        check_i32(column, value, |range| {
                            if (1..=48).contains(&range) {
                                Ok(())
                            } else {
                                Err(validator::ValidationError::new("u_range"))
                            }
                        })?;
                    }
                }
                if start_u > end_u {
                    return Err(context(msg("server.position.validation.u_order_invalid")));
                }
            }
        }
        "devices" => {
            for (column, port) in [
                ("snmp_port", required_i32("snmp_port")),
                ("ipmi_port", required_i32("ipmi_port")),
            ] {
                if let Some(port) = port
                    && !(1..=65535).contains(&port)
                {
                    return Err(context(
                        msg("server.common.invalid_param")
                            .with("param", column)
                            .with("value", port),
                    ));
                }
            }
            if let Some(power) = required_i32("power_watts") {
                check_i32("power_watts", power, foims_models::validate_power_watts)?;
            }
            validate_imported_device_snmp(conn, uuid, values, row).await?;
        }
        "device_interfaces" => {
            for column in ["vlan_id", "native_vlan_id"] {
                if let Some(vlan) = required_i32(column) {
                    check_i32(column, vlan, foims_models::validate_vlan_id_option)?;
                }
            }
        }
        "employees" => {
            if let Some(Some(email)) = values.get("email")
                && !email.is_empty()
                && !email.contains('@')
            {
                return Err(context(msg("server.common.validation.email_format")));
            }
            if let Some(Some(phone)) = values.get("phone")
                && !phone.is_empty()
                && !foims_models::is_valid_phone(phone)
            {
                return Err(context(msg("server.employee.validation.phone_invalid")));
            }
        }
        "network_cidrs" => {
            // 原始文本必须先满足严格 CIDR 规则；PostgreSQL 会规范化主机位，
            // 仅读回最终行无法发现 "10.0.0.1/24" 这类非法请求。
            foims_models::validate_cidr_fields(
                values.get("ipv4_cidr").and_then(|v| v.as_deref()),
                values.get("ipv6_cidr").and_then(|v| v.as_deref()),
                values.get("ipv4_gateway").and_then(|v| v.as_deref()),
                values.get("ipv6_gateway").and_then(|v| v.as_deref()),
            )
            .map_err(|error| {
                let key = match error.code.as_ref() {
                    "server.network.validation.gateway_format" => {
                        "server.network.validation.gateway_format"
                    }
                    _ => "server.network.validation.cidr_format",
                };
                context(msg(key))
            })?;
            // 重叠、区域包含和存量 IP 越界在所有网段/IP 行写入后按最终状态复核。
        }
        "network_regions" => {
            // 区域包含校验延后到 network_cidrs 全部写入后执行，避免同批
            // 先收缩区域、后修正下辖网段时被中间状态误拒。
        }
        "workstation_layouts" | "cabinet_layouts" | "element_layouts" => {
            let Some((x, y, width, height, rotation)) = final_layout else {
                return Err(DataError::Internal(
                    msg("server.import_export.spec_missing").with("column", "layout"),
                ));
            };
            let position = foims_models::Position {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(width),
                height: f64::from(height),
                rotation: f64::from(rotation),
            };
            foims_models::validate_position_coords(&position)
                .map_err(|_| context(msg("server.visualization.position_invalid")))?;
            if spec.table == "workstation_layouts" {
                let layout: Option<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
                    "SELECT workstation_id, room_id FROM workstation_layouts WHERE id = $1",
                )
                .bind(uuid)
                .fetch_optional(&mut *conn)
                .await
                .map_err(DataError::from)?;
                if let Some((workstation_id, room_id)) = layout {
                    foims_resource::room::validate_workstation_layout_room(
                        conn,
                        workstation_id,
                        room_id,
                    )
                    .await
                    .map_err(|error| contextual_data_error(error, spec.table, row.row_no))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// 资源域错误转换：用户输入/冲突保留原分类并补充定位；数据库和内部故障
/// 原样传播，不能伪装成某一行的 400 校验失败。
fn contextual_data_error(error: foims_common::AppError, table: &str, row_no: usize) -> DataError {
    let context =
        |message: foims_common::AppMessage| message.with("table", table).with("row", row_no);
    match error {
        foims_common::AppError::Validation(message)
        | foims_common::AppError::Unauthorized(message)
        | foims_common::AppError::Forbidden(message)
        | foims_common::AppError::Snmp(message)
        | foims_common::AppError::Ipmi(message) => DataError::Validation(context(message)),
        foims_common::AppError::Conflict(message) => DataError::Conflict(context(message)),
        foims_common::AppError::NotFound(message) => DataError::NotFound(context(message)),
        foims_common::AppError::Database(message) => DataError::Database(message),
        foims_common::AppError::Internal(message) => DataError::Internal(message),
    }
}

/// AppError 消息提取，仅供设备锁等已有明确校验语义的路径使用。
fn error_message(error: foims_common::AppError) -> foims_common::AppMessage {
    match error {
        foims_common::AppError::Validation(message)
        | foims_common::AppError::Conflict(message)
        | foims_common::AppError::NotFound(message)
        | foims_common::AppError::Database(message)
        | foims_common::AppError::Internal(message) => message,
        foims_common::AppError::Unauthorized(message)
        | foims_common::AppError::Forbidden(message)
        | foims_common::AppError::Snmp(message)
        | foims_common::AppError::Ipmi(message) => message,
    }
}

#[derive(sqlx::FromRow)]
struct CurrentSnmpConfig {
    snmp_version: Option<String>,
    snmp_username: Option<String>,
    snmp_auth_protocol: Option<String>,
    snmp_auth_password: Option<String>,
    snmp_priv_protocol: Option<String>,
    snmp_priv_password: Option<String>,
}

/// 读取设备最终 SNMP 行并复用资源 API 的 USM 校验。
async fn validate_imported_device_snmp(
    conn: &mut PgConnection,
    device_id: uuid::Uuid,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let current: Option<CurrentSnmpConfig> = sqlx::query_as(
        "SELECT snmp_version, snmp_username, snmp_auth_protocol, \
                snmp_auth_password, snmp_priv_protocol, snmp_priv_password \
         FROM devices WHERE id = $1",
    )
    .bind(device_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let Some(current) = current else {
        return Ok(());
    };
    let new_auth = values
        .get("snmp_auth_password")
        .and_then(|value| value.as_deref());
    let new_priv = values
        .get("snmp_priv_password")
        .and_then(|value| value.as_deref());
    foims_resource::device::validate_imported_snmp_config(
        current.snmp_version.as_deref(),
        current.snmp_username.as_deref(),
        current.snmp_auth_protocol.as_deref(),
        current.snmp_priv_protocol.as_deref(),
        foims_resource::device::ImportedSnmpSecrets {
            auth_password: new_auth,
            priv_password: new_priv,
            existing_auth_password: current.snmp_auth_password.as_deref(),
            existing_priv_password: current.snmp_priv_password.as_deref(),
        },
    )
    .await
    .map_err(|error| contextual_data_error(error, "devices", row.row_no))
}

/// 专项校验：IP 必须属于设备房间已绑定的所选子网，且地址落在该子网 CIDR 内。
async fn validate_ip_in_room(
    conn: &mut PgConnection,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let read_uuid = |column: &str| -> DataResult<uuid::Uuid> {
        let text = values.get(column).cloned().flatten().unwrap_or_default();
        uuid::Uuid::parse_str(&text).map_err(|_| {
            DataError::Validation(
                msg("server.import_export.required_field_missing")
                    .with("table", "interface_ips")
                    .with("row", row.row_no)
                    .with("column", column),
            )
        })
    };
    let interface_id = read_uuid("device_interface_id")?;
    let subnet_id = read_uuid("subnet_id")?;
    let ip_address = values
        .get("ip_address")
        .cloned()
        .flatten()
        .unwrap_or_default();
    foims_resource::room::validate_ip_room_binding(conn, interface_id, subnet_id, &ip_address)
        .await
        .map_err(
            |error| match contextual_data_error(error, "interface_ips", row.row_no) {
                DataError::Validation(message) => {
                    DataError::Validation(message.with("ip", &ip_address))
                }
                other => other,
            },
        )
}

/// 在任何空间子行、设备或 IP 写入前，按名称收集并锁定本批涉及的房间。
///
/// 房间/工位/机柜/机位 API 的固定顺序是“房间→子行”。若先 UPSERT 子行
/// 再补锁房间，会形成子行→房间的反向等待。此处只依据 CSV 原始引用做
/// 预锁；解析不到的名称仍交给正式引用解析返回原有校验错误。
fn collect_imported_room_names(bundles: &[TableBundle]) -> HashSet<String> {
    let mut names = HashSet::new();
    for bundle in bundles {
        for row in &bundle.rows {
            // rooms 自身的业务键列是 name；其余房间外键在下方按 Target
            // 统一识别，避免手写 CSV 列清单随规格演进漏项。
            if bundle.spec.table == "rooms"
                && let Some(name) = row.cells.get("name")
                && !name.is_empty()
            {
                names.insert(name.clone());
            }
            for column in bundle.spec.columns {
                let Col::Ref { csv, target, .. } = column else {
                    continue;
                };
                let Some(value) = row.cells.get(*csv) else {
                    continue;
                };
                let room = match target {
                    Target::ByName { table: "rooms", .. } => Some(value.as_str()),
                    // device_nics/device_interfaces/interface_ips 的网卡或
                    // 接口列是同设备内名称，房间必须取同行 device 路径。
                    Target::DeviceNic | Target::DeviceInterface => row
                        .cells
                        .get("device")
                        .and_then(|path| path.split_once('/'))
                        .map(|(room, _)| room),
                    // 这些引用自身以房间名作为第一段，后续可以是设备、端口、
                    // 机柜、机位或配线架；此处只取第一段用于房间预锁。
                    Target::Device
                    | Target::DevicePort
                    | Target::RoomScoped { .. }
                    | Target::Position
                    | Target::Endpoint { .. } => value.split_once('/').map(|(room, _)| room),
                    // 组织路径使用 "/" 分隔组织层级，Cidr 是区域/网段，
                    // 员工由同行 room_name 引用解析，均不能当作房间名。
                    Target::ByName { .. }
                    | Target::Cidr
                    | Target::EmployeeInRoomOrg
                    | Target::OrgPath
                    | Target::TopologyConnection => None,
                };
                if let Some(room) = room.filter(|room| !room.is_empty()) {
                    names.insert(room.to_string());
                }
            }
        }
    }
    names
}

async fn lock_imported_rooms(conn: &mut PgConnection, bundles: &[TableBundle]) -> DataResult<()> {
    let names = collect_imported_room_names(bundles)
        .into_iter()
        .collect::<Vec<_>>();
    let mut room_ids: Vec<uuid::Uuid> = if names.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar("SELECT id FROM rooms WHERE name = ANY($1)")
            .bind(&names)
            .fetch_all(&mut *conn)
            .await
            .map_err(DataError::from)?
    };

    let device_keys = imported_device_business_keys(bundles);
    if !device_keys.is_empty() {
        let old_rooms: Vec<uuid::Uuid> = sqlx::query_scalar(
            "SELECT d.room_id FROM devices d \
             JOIN rooms r ON r.id = d.room_id \
             JOIN unnest($1::text[], $2::text[]) AS k(room_name, name) \
               ON r.name = k.room_name AND d.name = k.name",
        )
        .bind(
            device_keys
                .iter()
                .map(|(room, _)| room.clone())
                .collect::<Vec<_>>(),
        )
        .bind(
            device_keys
                .iter()
                .map(|(_, name)| name.clone())
                .collect::<Vec<_>>(),
        )
        .fetch_all(&mut *conn)
        .await
        .map_err(DataError::from)?;
        room_ids.extend(old_rooms);
    }

    room_ids.sort();
    room_ids.dedup();
    // 统一按 UUID 排序，避免多房间批次之间互相等待；空机位/工位列表
    // 使该入口只执行房间锁。
    foims_resource::position::lock_device_space_parents(conn, &room_ids, &[], &[])
        .await
        .map_err(DataError::from)
}

/// 导入设备的旧空间挂载点；用于加锁后确认快照未被并发设备更新改变。
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, sqlx::FromRow)]
struct OldDeviceParent {
    device_id: uuid::Uuid,
    room_id: Option<uuid::Uuid>,
    position_id: Option<uuid::Uuid>,
    workstation_id: Option<uuid::Uuid>,
}

/// 在任何设备 UPSERT 前统一锁定新旧空间父级。
///
/// 不能先锁目标房间再收集其他房间的机位，否则两个跨房间批次可能形成
/// 反向等待。这里先做无锁快照，把所有房间交给 resource 统一入口按
/// UUID 排序加锁，再锁机柜、机位和工位；最后重读旧设备挂载点，若等待
/// 锁期间发生变化则返回冲突，由整批回滚，而不是持设备后反向补锁。
async fn lock_imported_device_parents<'a>(
    conn: &mut PgConnection,
    values: impl IntoIterator<Item = &'a ResolvedValues>,
) -> DataResult<()> {
    let parse_id = |value: &Option<String>| -> DataResult<Option<uuid::Uuid>> {
        value
            .as_deref()
            .map(uuid::Uuid::parse_str)
            .transpose()
            .map_err(|error| {
                DataError::Internal(
                    msg("server.import_export.spec_missing").with("error", error.to_string()),
                )
            })
    };
    let mut rooms = HashSet::new();
    let mut positions = HashSet::new();
    let mut workstations = HashSet::new();
    let mut keys = Vec::new();
    for values in values {
        if let Some(room_id) = parse_id(values.get("room_id").unwrap_or(&None))? {
            rooms.insert(room_id);
        }
        if let Some(position_id) = parse_id(values.get("position_id").unwrap_or(&None))? {
            positions.insert(position_id);
        }
        if let Some(workstation_id) = parse_id(values.get("workstation_id").unwrap_or(&None))? {
            workstations.insert(workstation_id);
        }
        if let (Some(room_id), Some(name)) = (
            values.get("room_id").and_then(|value| value.as_deref()),
            values.get("name").and_then(|value| value.as_deref()),
        ) {
            keys.push((room_id.to_string(), name.to_string()));
        }
    }

    let old_parents = load_old_device_parents(conn, &keys).await?;
    for parent in &old_parents {
        if let Some(room_id) = parent.room_id {
            rooms.insert(room_id);
        }
        if let Some(position_id) = parent.position_id {
            positions.insert(position_id);
        }
        if let Some(workstation_id) = parent.workstation_id {
            workstations.insert(workstation_id);
        }
    }

    let rooms = rooms.into_iter().collect::<Vec<_>>();
    let positions = positions.into_iter().collect::<Vec<_>>();
    let workstations = workstations.into_iter().collect::<Vec<_>>();
    foims_resource::position::lock_device_space_parents(conn, &rooms, &positions, &workstations)
        .await
        .map_err(DataError::from)?;

    let mut locked_parents = load_old_device_parents(conn, &keys).await?;
    let mut old_parents = old_parents;
    locked_parents.sort();
    old_parents.sort();
    if locked_parents != old_parents {
        return Err(DataError::Conflict(msg("server.db.conflict")));
    }
    Ok(())
}

/// 按 devices 业务键 `(room_id, name)` 读取当前旧挂载点。
async fn load_old_device_parents(
    conn: &mut PgConnection,
    keys: &[(String, String)],
) -> DataResult<Vec<OldDeviceParent>> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, OldDeviceParent>(
        "SELECT d.id AS device_id, d.room_id, d.position_id, d.workstation_id FROM devices d \
         JOIN rooms r ON r.id = d.room_id \
         JOIN unnest($1::text[], $2::text[]) AS k(room_name, name) \
           ON r.name = k.room_name AND d.name = k.name",
    )
    .bind(
        keys.iter()
            .map(|(room, _)| room.clone())
            .collect::<Vec<_>>(),
    )
    .bind(
        keys.iter()
            .map(|(_, name)| name.clone())
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)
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

    fn csv_bundle(table: &str, cells: &[(&str, &str)]) -> TableBundle {
        let spec = spec::find_spec(table).unwrap_or_else(|| panic!("{table} 规格应存在"));
        TableBundle {
            spec,
            rows: vec![CsvRow {
                row_no: 1,
                cells: cells
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                    .collect(),
            }],
        }
    }

    #[test]
    fn 所有房间引用目标都纳入预锁分类() {
        for spec in crate::spec::TABLE_SPECS {
            for column in spec.columns {
                let Col::Ref { db, target, .. } = column else {
                    continue;
                };
                if *db != "room_id" {
                    continue;
                }
                let covered = match target {
                    Target::ByName { table: "rooms", .. }
                    | Target::RoomScoped { .. }
                    | Target::Device
                    | Target::DeviceNic
                    | Target::DeviceInterface
                    | Target::DevicePort
                    | Target::Position
                    | Target::Endpoint { .. } => true,
                    Target::ByName { .. }
                    | Target::Cidr
                    | Target::EmployeeInRoomOrg
                    | Target::OrgPath
                    | Target::TopologyConnection => false,
                };
                assert!(covered, "{} 的 room_id 引用未纳入房间预锁", spec.table);
            }
        }
    }

    #[test]
    fn 房间预锁路径覆盖空间设备线路与布局引用() {
        let bundles = vec![
            csv_bundle("rooms", &[("name", "机房A"), ("room_type", "OFFICE")]),
            csv_bundle("workstations", &[("room_name", "机房A"), ("name", "工位1")]),
            csv_bundle("positions", &[("position", "机房A/机柜1/U1")]),
            csv_bundle("device_interfaces", &[("device", "机房A/交换机1")]),
            csv_bundle(
                "interface_ips",
                &[
                    ("device", "机房D/交换机3"),
                    ("interface_name", "eth0"),
                    ("network_name", "区域/网段"),
                    ("ip_address", "192.0.2.10"),
                ],
            ),
            csv_bundle(
                "topology_connections",
                &[
                    ("source_device", "机房A/交换机1"),
                    ("target_device", "机房B/交换机2"),
                    ("source_port", "机房A/交换机1:Gi1/0/1"),
                ],
            ),
            csv_bundle(
                "cable_links",
                &[
                    ("a_endpoint", "机房A/交换机1:Gi1/0/1"),
                    ("b_endpoint", "机房B/机柜1/配线架/1"),
                ],
            ),
            csv_bundle(
                "workstation_layouts",
                &[("workstation", "机房C/工位1"), ("room_name", "机房C")],
            ),
        ];
        let names = collect_imported_room_names(&bundles);
        assert_eq!(
            names,
            HashSet::from([
                "机房A".to_string(),
                "机房B".to_string(),
                "机房C".to_string(),
                "机房D".to_string(),
            ])
        );
    }

    #[test]
    fn 设备预锁覆盖devices行和所有设备引用列() {
        let bundles = vec![
            csv_bundle("devices", &[("room_name", "机房A"), ("name", "交换机1")]),
            csv_bundle(
                "device_interfaces",
                &[("device", "机房A/交换机1"), ("name", "Gi1/0/1")],
            ),
            csv_bundle(
                "topology_connections",
                &[
                    ("source_device", "机房A/交换机1"),
                    ("target_device", "机房B/交换机2"),
                ],
            ),
            csv_bundle(
                "topology_connection_members",
                &[
                    ("device", "机房B/交换机2"),
                    ("source_device", "机房A/交换机1"),
                    ("target_device", "机房B/交换机2"),
                ],
            ),
        ];
        let paths = collect_imported_device_paths(&bundles);
        assert_eq!(paths.len(), 2);
        assert!(paths.contains("机房A/交换机1"));
        assert!(paths.contains("机房B/交换机2"));
    }
}
