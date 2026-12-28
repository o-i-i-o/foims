//! 模块化 CSV 数据导入。
//!
//! 导入流程：读取上传文件（ZIP 内多个 `表名.csv` 或单个 CSV）→
//! 校验真实类型（magic bytes + 扩展名 + UTF-8）→ 严格解析并逐字段清洗 →
//! 按固定链路顺序（top→root，父表在前：组织→网络区域与网段→房间→机柜
//! →设备→线路→可视化）在同一事务内逐表处理，支持任意跨模块表子集：
//! 上级 UUID 引用解析（批内导出 UUID 自动映射到新生成主键，否则校验目标
//! 存在）、业务键匹配（存在则更新、不存在则插入且 UUID 由数据库生成）、
//! 专项校验（IP 归属房间网段等）。
//! 任一步失败则整批回滚，避免半成品数据。

pub mod resolve;
pub mod rows;

mod locks;
mod organization;
mod power;
mod row_resolve;
mod support;
mod upload;
mod validation;

#[cfg(test)]
mod tests;

use support::*;

use crate::modules::import_order;
use axum::extract::Multipart;
use axum::response::Response;
use foims_common::ok_json;
use serde_json::json;
use sqlx::Connection;

use locks::{
    lock_imported_cable_link_endpoints, lock_imported_device_parents, lock_imported_devices,
    lock_imported_rooms,
};
use organization::{validate_org_type_path, validate_template_levels};
use power::{validate_cabinet_power_batch, validate_devices_power, validate_room_power_batch};
use row_resolve::resolve_row;
use upload::{parse_bundles, read_upload};
use validation::{validate_device_location, validate_import_business_row, validate_ip_in_room};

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
    let mut resolver = Resolver::new();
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
    // 固定链路顺序（top→root，父表在前）：ZIP 内文件顺序不影响导入结果，
    // 任意跨模块表子集均按同一依赖链处理。
    for table in import_order() {
        let Some(spec) = spec::find_spec(table) else {
            continue;
        };
        let Some(bundle) = bundles.iter().find(|b| b.spec.table == table) else {
            continue;
        };
        if bundle.rows.is_empty() {
            continue;
        }

        let meta = fetch_table_meta(&mut tx, table).await?;
        // 组织模板 levels 与父节点上下文按 id 缓存；仅组织表使用。
        let mut org_templates: HashMap<String, serde_json::Value> = HashMap::new();
        let mut org_parents: HashMap<String, (Option<String>, String, Option<String>)> =
            HashMap::new();
        let mut inserted = 0u64;
        let mut updated = 0u64;
        // 组织树按批内导出 UUID → 父 UUID 链深度排序，保证父节点先入库：
        // 根节点或引用存量父节点深度为 0，子节点逐级递增；同深度保持 CSV
        // 原顺序（稳定排序）。否则导出顺序随 UUID 随机漂移，子节点先入库
        // 会因父引用未登记映射而解析失败。
        let mut ordered = bundle.rows.clone();
        if table == "organizations" {
            let mut parent_of: HashMap<String, String> = HashMap::new();
            for row in &bundle.rows {
                let own = row
                    .cells
                    .get(OWN_UUID_COL)
                    .map(String::as_str)
                    .unwrap_or_default();
                let parent = row
                    .cells
                    .get("parent_uuid")
                    .map(String::as_str)
                    .unwrap_or_default();
                if own.is_empty() || parent.is_empty() {
                    continue;
                }
                if let (Ok(own), Ok(parent)) =
                    (uuid::Uuid::parse_str(own), uuid::Uuid::parse_str(parent))
                {
                    parent_of.insert(own.to_string(), parent.to_string());
                }
            }
            ordered.sort_by_key(|row| {
                let own = row.cells.get(OWN_UUID_COL).cloned().unwrap_or_default();
                let mut current = uuid::Uuid::parse_str(&own)
                    .map(|id| id.to_string())
                    .unwrap_or_default();
                let mut depth = 0usize;
                while depth < 1000 {
                    let Some(parent) = parent_of.get(&current) else {
                        break;
                    };
                    depth += 1;
                    current = parent.clone();
                }
                depth
            });
        } else if table == "rooms" {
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
        if table == "devices" {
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
        // 线路先解析完整批端点，再统一排序加锁；主循环直接复用结果。
        let mut resolved_cable_links: HashMap<usize, ResolvedValues> = HashMap::new();
        if table == "cable_links" {
            for row in &ordered {
                let mut values =
                    resolve_row(&mut tx, &mut resolver, &provider, spec, &meta, row).await?;
                normalize_row_key(table, &mut values);
                if !seen_keys.insert(key_tuple(spec, &values)) {
                    return Err(DataError::Validation(
                        msg("server.import_export.duplicate_key")
                            .with("table", table)
                            .with("row", row.row_no),
                    ));
                }
                resolved_cable_links.insert(row.row_no, values);
            }
            lock_imported_cable_link_endpoints(&mut tx, resolved_cable_links.values()).await?;
        }

        let mut imported_device_ids: Vec<String> = Vec::new();
        let mut power_limit_ids: Vec<(String, i32)> = Vec::new();
        let mut location_room_cache: HashMap<String, Option<bool>> = HashMap::new();
        for row in &ordered {
            let mut values = if table == "devices" {
                resolved_devices.remove(&row.row_no).ok_or_else(|| {
                    DataError::Internal(
                        msg("server.import_export.spec_missing")
                            .with("table", table)
                            .with("row", row.row_no),
                    )
                })?
            } else if table == "cable_links" {
                resolved_cable_links.remove(&row.row_no).ok_or_else(|| {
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
            match table {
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
            if table != "cable_links" && !seen_keys.insert(key_tuple(spec, &values)) {
                return Err(DataError::Validation(
                    msg("server.import_export.duplicate_key")
                        .with("table", table)
                        .with("row", row.row_no),
                ));
            }
            if table == "interface_ips" {
                validate_ip_in_room(&mut tx, &values, row).await?;
            }
            let (row_id, is_update) = upsert_row(&mut tx, spec, &meta, &values).await?;
            if let Some(exported_uuid) = parse_own_uuid(&row.cells, table, row.row_no)? {
                resolver.register_alias(&exported_uuid, &row_id);
            }
            if let Ok(id) = uuid::Uuid::parse_str(&row_id) {
                match table {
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
                        if table == "cabinets" {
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
            match table {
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
        match table {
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
