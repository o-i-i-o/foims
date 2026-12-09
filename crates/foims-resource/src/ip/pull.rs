//! MAC 拉取入口与「默认拉取配置」存取。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;

use foims_common::{AppError, AppJson, DbProvider, log_error, msg};
use foims_models::IpDetail;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use validator::Validate;

use super::mac_sync::{MacSyncResult, sync_switch_macs};

/// 「默认拉取配置」存储键位（system_configs）：拉取模态框每次成功拉取后
/// 将本次设备集合与子网选择持久化，下次打开模态框按其预选。
const MAC_PULL_CONFIG_TYPE: &str = "mac_pull";
const MAC_PULL_DEFAULTS_KEY: &str = "default_pull";

/// 默认拉取配置：设备集合（1..=100）与子网选择（None 表示全部子网）
#[derive(Debug, Serialize, Deserialize, Default, ts_rs::TS)]
#[ts(export)]
pub struct MacPullDefaults {
    #[serde(default)]
    pub device_ids: Vec<Uuid>,
    #[serde(default)]
    pub subnet_id: Option<Uuid>,
}

/// 将本次拉取选择按 (config_type, key) 幂等 upsert 进 system_configs，失败即报错、不静默丢失偏好。
async fn save_pull_defaults(
    conn: &sqlx::PgPool,
    defaults: &MacPullDefaults,
) -> Result<(), AppError> {
    let value = serde_json::to_string(defaults)
        .map_err(|e| AppError::Internal(msg("server.system.serialize_failed").with("error", e)))?;
    sqlx::query(
        "INSERT INTO system_configs (config_type, key, value) VALUES ($1, $2, $3)
         ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(MAC_PULL_CONFIG_TYPE)
    .bind(MAC_PULL_DEFAULTS_KEY)
    .bind(&value)
    .execute(conn)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?;
    Ok(())
}

/// GET /api/resources/ip/pull-defaults：返回「默认拉取配置」（设备集合 + 子网，
/// 未配置返回空默认）。仅作拉取模态框预选回显，不做设备存在性过滤——
/// 已删除的设备由前端与设备选项求交时自然剔除；存量值损坏时降级为空默认。
pub async fn get_pull_default_devices<P: DbProvider>(
    State(state): State<Arc<P>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let defaults = match sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = $1 AND key = $2",
    )
    .bind(MAC_PULL_CONFIG_TYPE)
    .bind(MAC_PULL_DEFAULTS_KEY)
    .fetch_optional(&state.pool()?.get_conn())
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?
    {
        Some(value) => serde_json::from_str(&value).unwrap_or_else(|e| {
            foims_common::log_error!("log.ip.pull_defaults_parse_failed", error = e);
            MacPullDefaults::default()
        }),
        None => MacPullDefaults::default(),
    };

    Ok(foims_common::ok_json(
        defaults,
        "server.ip.pull_defaults_retrieved",
    ))
}

/// POST /api/resources/ip/pull：逐台执行所选交换机的 MAC 拉取同步（设备去重保序），
/// 聚合更新/判活/变更计数并返回所选子网或设备的 IP 行。
pub async fn pull_ip_details<P: DbProvider>(
    State(state): State<Arc<P>>,
    _user: foims_auth::extractor::AuthUser,
    AppJson(req): AppJson<foims_models::PullIpDetailsRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 去重保序：同一设备只同步一次，按提交顺序依次拉取，
    // 后同步设备的观测结果直接覆盖先同步设备的写入
    let mut device_ids: Vec<Uuid> = Vec::with_capacity(req.device_ids.len());
    for id in req.device_ids {
        if !device_ids.contains(&id) {
            device_ids.push(id);
        }
    }

    let conn = state.pool()?.get_conn();
    let mut total = MacSyncResult {
        updated_count: 0,
        unchanged_count: 0,
        skipped_count: 0,
        deactivated_count: 0,
        ip_change_count: 0,
        bound_count: 0,
        conflict_count: 0,
        switch_macs_empty: true,
        total_macs_on_switch: 0,
    };
    for device_id in &device_ids {
        let result = sync_switch_macs(&conn, *device_id, req.subnet_id).await?;
        total.updated_count += result.updated_count;
        total.unchanged_count += result.unchanged_count;
        total.skipped_count += result.skipped_count;
        total.deactivated_count += result.deactivated_count;
        total.ip_change_count += result.ip_change_count;
        total.bound_count += result.bound_count;
        total.conflict_count += result.conflict_count;
        total.total_macs_on_switch += result.total_macs_on_switch;
        if !result.switch_macs_empty {
            total.switch_macs_empty = false;
        }
    }

    // 本次设备集合与子网选择持久化为「默认拉取配置」（所有成功路径均保存，含空态）
    save_pull_defaults(
        &conn,
        &MacPullDefaults {
            device_ids: device_ids.clone(),
            subnet_id: req.subnet_id,
        },
    )
    .await?;

    if total.switch_macs_empty {
        if total.total_macs_on_switch == 0 {
            // 「暂无 MAC 数据」是正常空态而非操作失败：与下方 no_managed_ips
            // 分支同为 ok_json 空数组口径，前端展示提示文案而非错误弹窗
            return Ok(foims_common::ok_json(
                Vec::<IpDetail>::new(),
                msg("server.ip.no_mac_data"),
            ));
        }
        // 指定子网与全部子网两种口径的空匹配文案区分
        let empty_message = if req.subnet_id.is_some() {
            msg("server.ip.no_managed_ips")
        } else {
            msg("server.ip.no_managed_ips_all")
        };
        return Ok(foims_common::ok_json(Vec::<IpDetail>::new(), empty_message));
    }

    // 全部子网模式返回所选设备名下的全部 IP 行，避免全量返回所有子网
    let results: Vec<IpDetail> = match req.subnet_id {
        Some(subnet_id) => {
            sqlx::query_as::<_, IpDetail>(
                r"SELECT m.id, m.device_interface_id, di.device_id, m.subnet_id,
                   nc.network_region_id AS network_region_id,
                   nc.name AS network_name, nr.name AS network_region,
                   host(m.ip_address) as ip_address, m.ip_version, di.mac_address AS mac_address, m.status,
                   m.last_seen::TIMESTAMPTZ, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
                   FROM interface_ips m
                   JOIN device_interfaces di ON m.device_interface_id = di.id
                   LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
                   LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
                   WHERE m.subnet_id = $1",
            )
            .bind(subnet_id)
            .fetch_all(&conn)
            .await?
        }
        None => {
            sqlx::query_as::<_, IpDetail>(
                r"SELECT m.id, m.device_interface_id, di.device_id, m.subnet_id,
                   nc.network_region_id AS network_region_id,
                   nc.name AS network_name, nr.name AS network_region,
                   host(m.ip_address) as ip_address, m.ip_version, di.mac_address AS mac_address, m.status,
                   m.last_seen::TIMESTAMPTZ, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
                   FROM interface_ips m
                   JOIN device_interfaces di ON m.device_interface_id = di.id
                   LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
                   LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
                   WHERE di.device_id = ANY($1)",
            )
            .bind(&device_ids)
            .fetch_all(&conn)
            .await?
        }
    };

    // 同步结果以 key + 计数参数返回，由前端按语言翻译汇总文案
    let message = if total.updated_count == 0
        && total.unchanged_count == 0
        && total.skipped_count == 0
        && total.ip_change_count == 0
        && total.bound_count == 0
        && total.conflict_count == 0
    {
        msg("server.ip.mac_sync_no_change")
    } else {
        msg("server.ip.mac_sync_completed")
            .with("updated", total.updated_count)
            .with("unchanged", total.unchanged_count)
            .with("skipped", total.skipped_count)
            .with("deactivated", total.deactivated_count)
            .with("ip_change", total.ip_change_count)
            .with("bound", total.bound_count)
            .with("conflict", total.conflict_count)
    };

    Ok(foims_common::ok_json(results, message))
}

/// 供定时任务调用的单设备 MAC 拉取同步：失败与空观测以 i18n key 字符串返回错误，不回传聚合计数。
pub async fn pull_ip_details_internal(
    pool: &sqlx::PgPool,
    device_id: Uuid,
    subnet_id: Option<Uuid>,
) -> Result<(), String> {
    let result = sync_switch_macs(pool, device_id, subnet_id)
        .await
        .map_err(|e| {
            log_error!("log.ip.mac_sync_failed", error = e);
            "server.ip.mac_sync_failed".to_string()
        })?;

    if result.switch_macs_empty {
        // 指定子网与全部子网两种口径的空匹配文案区分
        return Err(if subnet_id.is_some() {
            "server.ip.no_managed_ips".to_string()
        } else {
            "server.ip.no_managed_ips_all".to_string()
        });
    }

    Ok(())
}
