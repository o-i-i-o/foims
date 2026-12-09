//! 设备物理实体/传感器入库与查询（ENTITY-MIB 采集在 foims-snmp::collect::entity，
//! 本模块保留校验、handler 与 device_entities/device_sensors 落库 SQL）。
//!
//! 台账为当前态快照：同步时覆盖式 upsert + 陈旧 ent_index 清理，不发事件。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::DbProvider;
use foims_common::log_error;
use foims_common::{AppError, msg};
use foims_models::{DeviceEntity, DeviceSensor};

use super::sync::SyncCounts;
use foims_snmp::collect::topology::entity::{get_entities_via_snmp, get_sensors_via_snmp};
use foims_snmp::core::{get_device_snmp_config, truncate_opt_to_column_width};

/// device_entities 各变长列列宽（与建表契约一致；descr 为 TEXT 不限）
const ENT_CLASS_MAX_CHARS: usize = 32;
const ENT_NAME_MAX_CHARS: usize = 255;
const ENT_MODEL_MAX_CHARS: usize = 128;
const ENT_SERIAL_MAX_CHARS: usize = 128;
const ENT_MFG_MAX_CHARS: usize = 128;
const ENT_HW_REV_MAX_CHARS: usize = 32;
const ENT_FW_REV_MAX_CHARS: usize = 64;
const ENT_SW_REV_MAX_CHARS: usize = 64;
/// device_sensors.name 列宽（VARCHAR(255)）
const SENSOR_NAME_MAX_CHARS: usize = 255;
/// device_sensors.sensor_unit 列宽（VARCHAR(16)，与建表契约一致）
const SENSOR_UNIT_MAX_CHARS: usize = 16;

/// GET /api/resources/devices/{id}/entities：读库返回已落库的物理实体清单
/// （按 ent_index 排序；设备不存在 404）。
pub async fn get_device_entities<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(device_id)
        .fetch_one(&conn)
        .await?;
    if !exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let rows: Vec<DeviceEntity> = sqlx::query_as::<_, DeviceEntity>(
        "SELECT * FROM device_entities WHERE device_id = $1 ORDER BY ent_index",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    Ok(foims_common::ok_json(rows, "server.device.entity.fetched"))
}

/// GET /api/resources/devices/{id}/sensors：读库返回已落库的传感器读数
/// （按 ent_index 排序；设备不存在 404）。
pub async fn get_device_sensors<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(device_id)
        .fetch_one(&conn)
        .await?;
    if !exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let rows: Vec<DeviceSensor> = sqlx::query_as::<_, DeviceSensor>(
        "SELECT * FROM device_sensors WHERE device_id = $1 ORDER BY ent_index",
    )
    .bind(device_id)
    .fetch_all(&conn)
    .await?;

    Ok(foims_common::ok_json(rows, "server.device.sensors.fetched"))
}

/// 实体/传感器台账同步服务函数（手动路由与系统任务 `snmp_inventory_sync`
/// 共用）：SNMP 采集并覆盖式落库物理实体与传感器（两表同事务、逐行
/// SAVEPOINT 容错单行失败，清理本次未见的陈旧 ent_index），返回同步计数；
/// 设备未配 IP 或 SNMP 凭据、采集失败均返回错误。
pub async fn sync_entities_from_snmp_inner(
    pool: &sqlx::PgPool,
    device_id: Uuid,
) -> Result<SyncCounts, AppError> {
    let generation = super::sync::next_generation();
    let conn = pool.clone();

    let (switch, ip_address) = get_device_snmp_config(&conn, &device_id).await?;
    let ip_address =
        ip_address.ok_or_else(|| AppError::Validation(msg("server.device.no_ip_configured")))?;
    if switch.snmp_community.is_none() && switch.snmp_username.is_none() {
        return Err(AppError::Validation(msg(
            "server.device.snmp.not_configured",
        )));
    }

    let params = switch.to_snmp_params_async(&ip_address).await?;
    let entities = get_entities_via_snmp(&params, device_id)
        .await
        .map_err(|e| {
            AppError::Snmp(msg("server.device.snmp.entity_fetch_failed").with("error", e))
        })?;
    let sensors = get_sensors_via_snmp(&params, device_id)
        .await
        .map_err(|e| {
            AppError::Snmp(msg("server.device.snmp.sensor_fetch_failed").with("error", e))
        })?;

    let sync_guard = super::sync::lock_fresh_sync(device_id, "entity", generation).await?;
    let now = chrono::Utc::now();
    let mut counts = SyncCounts::default();

    let mut tx = conn.begin().await?;

    // 物理实体逐行 upsert（主键 device_id+ent_index）
    let mut seen_ent: Vec<i32> = Vec::with_capacity(entities.len());
    for r in &entities {
        seen_ent.push(r.ent_index);
        let interface_ifindexes = super::u32_array_json(&r.interface_ifindexes);
        let query = sqlx::query(
            r"INSERT INTO device_entities (id, device_id, ent_index, ent_class, name, descr, model_name, serial_num, mfg_name, hw_rev, fw_rev, sw_rev, is_fru, parent_index, interface_ifindexes, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$16)
               ON CONFLICT (device_id, ent_index) DO UPDATE SET
                    ent_class=EXCLUDED.ent_class, name=EXCLUDED.name, descr=EXCLUDED.descr,
                    model_name=EXCLUDED.model_name, serial_num=EXCLUDED.serial_num,
                    mfg_name=EXCLUDED.mfg_name, hw_rev=EXCLUDED.hw_rev, fw_rev=EXCLUDED.fw_rev,
                    sw_rev=EXCLUDED.sw_rev, is_fru=EXCLUDED.is_fru, parent_index=EXCLUDED.parent_index,
                    interface_ifindexes=EXCLUDED.interface_ifindexes,
                    updated_at=EXCLUDED.updated_at",
        )
        .bind(Uuid::new_v4())
        .bind(device_id)
        .bind(r.ent_index)
        // B7：各变长列入库前按列宽截断（超宽截断优于必败写入）
        .bind(truncate_opt_to_column_width(
            r.ent_class.as_deref(),
            ENT_CLASS_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.name.as_deref(),
            ENT_NAME_MAX_CHARS,
        ))
        .bind(&r.descr)
        .bind(truncate_opt_to_column_width(
            r.model_name.as_deref(),
            ENT_MODEL_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.serial_num.as_deref(),
            ENT_SERIAL_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.mfg_name.as_deref(),
            ENT_MFG_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.hw_rev.as_deref(),
            ENT_HW_REV_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.fw_rev.as_deref(),
            ENT_FW_REV_MAX_CHARS,
        ))
        .bind(truncate_opt_to_column_width(
            r.sw_rev.as_deref(),
            ENT_SW_REV_MAX_CHARS,
        ))
        .bind(r.is_fru)
        .bind(r.parent_index)
        .bind(&interface_ifindexes)
        .bind(now);
        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => counts.synced += 1,
            Err(error) => {
                counts.failed += 1;
                log_error!(
                    "log.device.entity.record_write_failed",
                    ent_index = r.ent_index,
                    error = error
                );
            }
        }
    }
    if !seen_ent.is_empty() {
        sqlx::query(
            "DELETE FROM device_entities WHERE device_id = $1 AND NOT (ent_index = ANY($2))",
        )
        .bind(device_id)
        .bind(&seen_ent)
        .execute(&mut *tx)
        .await?;
    }

    let mut seen_sensor_ent: Vec<i32> = Vec::with_capacity(sensors.len());
    for r in &sensors {
        seen_sensor_ent.push(r.ent_index);
        let sensor_unit =
            truncate_opt_to_column_width(r.sensor_unit.as_deref(), SENSOR_UNIT_MAX_CHARS);
        let query = sqlx::query(
            r"INSERT INTO device_sensors (id, device_id, ent_index, sensor_type, sensor_scale, sensor_precision, sensor_value, sensor_status, name, sensor_unit, created_at, updated_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$11)
               ON CONFLICT (device_id, ent_index) DO UPDATE SET
                    sensor_type=EXCLUDED.sensor_type, sensor_scale=EXCLUDED.sensor_scale,
                    sensor_precision=EXCLUDED.sensor_precision, sensor_value=EXCLUDED.sensor_value,
                    sensor_status=EXCLUDED.sensor_status, name=EXCLUDED.name,
                    sensor_unit=EXCLUDED.sensor_unit,
                    updated_at=EXCLUDED.updated_at",
        )
        .bind(Uuid::new_v4())
        .bind(device_id)
        .bind(r.ent_index)
        .bind(r.sensor_type)
        .bind(r.sensor_scale)
        .bind(r.sensor_precision)
        .bind(r.sensor_value)
        .bind(r.sensor_status)
        .bind(truncate_opt_to_column_width(
            r.name.as_deref(),
            SENSOR_NAME_MAX_CHARS,
        ))
        .bind(&sensor_unit)
        .bind(now);
        match super::sync::execute_row_isolated(&mut tx, query).await? {
            Ok(_) => counts.synced += 1,
            Err(error) => {
                counts.failed += 1;
                log_error!(
                    "log.device.entity.sensor_write_failed",
                    ent_index = r.ent_index,
                    error = error
                );
            }
        }
    }
    if !seen_sensor_ent.is_empty() {
        sqlx::query(
            "DELETE FROM device_sensors WHERE device_id = $1 AND NOT (ent_index = ANY($2))",
        )
        .bind(device_id)
        .bind(&seen_sensor_ent)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    super::sync::mark_sync_applied(device_id, "entity", generation);
    drop(sync_guard);

    Ok(counts)
}

/// POST /api/resources/devices/{id}/entities/sync：SNMP 采集并覆盖式落库物理实体
/// 与传感器（两表同事务、逐行 SAVEPOINT 容错单行失败，清理本次未见的陈旧
/// ent_index）；设备未配 IP 或 SNMP 凭据、采集失败均 400；响应回读实体清单，
/// 部分失败时消息附 synced/failed 计数。
pub async fn sync_entities_from_snmp<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let counts = sync_entities_from_snmp_inner(&state.pool()?.get_conn(), device_id).await?;

    let saved: Vec<DeviceEntity> = sqlx::query_as::<_, DeviceEntity>(
        "SELECT * FROM device_entities WHERE device_id = $1 ORDER BY ent_index",
    )
    .bind(device_id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let message = if counts.failed > 0 {
        msg("server.device.entity.sync_partial")
            .with("synced", counts.synced)
            .with("failed", counts.failed)
    } else if counts.synced > 0 {
        msg("server.device.entity.sync_changed").with("synced", counts.synced)
    } else {
        msg("server.device.entity.sync_unchanged")
    };

    Ok(foims_common::ok_json(saved, message))
}
