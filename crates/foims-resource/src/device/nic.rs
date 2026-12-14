//! 设备网卡管理：网卡-网口-IP 层级与整体同步。

mod config;
mod fetch;
#[cfg(test)]
mod tests;

pub use config::apply_network_config;
pub use fetch::fetch_device_network_config;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use validator::Validate;

use crate::ip::detect_ip_version;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::{AppError, msg};
use foims_models::{
    DeviceInterface, DeviceNetworkConfigSync, IpDetail, NetworkCard, NetworkCardSyncItem,
};

/// 自动生成网卡（板卡）的排序基值：排在设备模态框手工网卡之后
const AUTO_NIC_SORT_ORDER: i32 = 1000;
/// device_nics.name 列宽（VARCHAR(50)，与校验规则一致）
const NIC_NAME_MAX_CHARS: usize = 50;

/// 按端口名推导自动网卡（板卡）分组前缀。
///
/// 交换机端口名形如 `xg1/0/0/1`（板卡/槽位/端口），取首个 `/` 之前
/// 的板卡段 `xg1`；无 `/` 的名称（如 `eth0`）去掉尾部数字合并同组，
/// 结果为空时回退整名。
pub fn port_group_prefix(port_name: &str) -> &str {
    if let Some(pos) = port_name.find('/') {
        let prefix = &port_name[..pos];
        if !prefix.is_empty() {
            return prefix;
        }
    }
    let trimmed = port_name.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.is_empty() {
        port_name
    } else {
        trimmed
    }
}

/// 取设备的自动分组网卡（不存在则创建），返回网卡 id。
///
/// 网卡名为 `{设备名}-{分组前缀}`（超长按字符截断到列宽），类型 other；
/// 与手工网卡重名时直接复用，保证同名分组落在同一张网卡下。
pub async fn get_or_create_auto_nic(
    tx: &mut PgConnection,
    device_id: Uuid,
    group: &str,
) -> Result<Uuid, AppError> {
    let device_name: String = sqlx::query_scalar("SELECT name FROM devices WHERE id = $1")
        .bind(device_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => AppError::NotFound(msg("server.device.not_found")),
            e => AppError::from(e),
        })?;

    let mut nic_name = format!("{device_name}-{group}");
    if nic_name.chars().count() > NIC_NAME_MAX_CHARS {
        nic_name = nic_name.chars().take(NIC_NAME_MAX_CHARS).collect();
    }

    let now = Utc::now();
    let inserted: Option<Uuid> = sqlx::query_scalar(
        r"INSERT INTO device_nics (id, device_id, name, card_type, sort_order, created_at, updated_at)
         VALUES ($1, $2, $3, 'other', $4, $5, $6)
         ON CONFLICT (device_id, name) DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(device_id)
    .bind(&nic_name)
    .bind(AUTO_NIC_SORT_ORDER)
    .bind(now)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(id) = inserted {
        return Ok(id);
    }

    sqlx::query_scalar("SELECT id FROM device_nics WHERE device_id = $1 AND name = $2")
        .bind(device_id)
        .bind(&nic_name)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::from)
}

/// PUT /api/resources/devices/{id}/network-config：同步设备的网卡配置
/// （网卡 → 网口 → IP），按 id 差量同步；整批同事务，设备不存在 404、
/// 空 cards 或 `port_id` 重复/跨设备改挂 400、网口重名 409。
pub async fn sync_device_network_config<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<DeviceNetworkConfigSync>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 人工配置同样走代次门闸：等待期间若已有更新批次提交，本次旧表单
    // 放弃覆盖；成功提交后推进代次，使更早的 SNMP 批次失效。
    let generation = super::sync::next_generation();
    let sync_guard =
        super::sync::lock_fresh_sync(device_id, super::sync::INTERFACE_SYNC_KIND, generation)
            .await?;
    let mut tx = state.pool()?.get_conn().begin().await?;

    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(device_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Err(AppError::NotFound(msg("server.device.not_found")));
    }

    let room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM devices WHERE id = $1")
        .bind(device_id)
        .fetch_one(&mut *tx)
        .await?;

    let now = Utc::now();
    apply_network_config(&mut tx, device_id, room_id, &req.cards, now).await?;

    tx.commit().await?;
    super::sync::mark_sync_applied(device_id, super::sync::INTERFACE_SYNC_KIND, generation);
    drop(sync_guard);

    let details = serde_json::json!({
        "device_id": device_id,
        "card_count": req.cards.len()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "sync",
        "device_network_config",
        Some(&device_id),
        &details,
    )
    .await;

    let cards = fetch_device_network_config(&state.pool()?.get_conn(), device_id).await?;
    Ok(foims_common::ok_json(cards, "server.device.nic.synced"))
}

/// GET /api/resources/devices/{id}/nics：获取设备的网卡配置（含嵌套网口与 IP，
/// 设备不存在 404）。
pub async fn get_device_nics<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let device_type: String = sqlx::query_scalar("SELECT device_type FROM devices WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;

    let cards = fetch_device_network_config(&state.pool()?.get_conn(), id).await?;
    Ok(foims_common::ok_json(
        serde_json::json!({ "device_type": device_type, "cards": cards }),
        "server.device.nic.fetched",
    ))
}

/// 空 cards 校验：网卡配置必须由调用方显式提交（创建/同步/更新均同规），
/// 不允许回退硬编码默认网卡/网口
fn validate_cards_not_empty(cards: &[NetworkCardSyncItem]) -> Result<(), AppError> {
    if cards.is_empty() {
        return Err(AppError::Validation(msg(
            "server.device.nic.cards_required",
        )));
    }
    Ok(())
}

/// 校验网卡形态是否在白名单内，越界返回 400。
fn validate_card_type(card_type: &str) -> Result<(), AppError> {
    if !matches!(
        card_type,
        "pcie" | "onboard" | "usb" | "virtual" | "wwan" | "wifi" | "other"
    ) {
        return Err(AppError::Validation(msg(
            "server.device.nic.card_type_invalid",
        )));
    }
    Ok(())
}

/// 校验网口物理接口类型是否在白名单内，越界返回 400。
pub fn validate_physical_type(physical_type: &str) -> Result<(), AppError> {
    if !matches!(
        physical_type,
        "rj45"
            | "sfp"
            | "sfp_plus"
            | "sfp28"
            | "qsfp_plus"
            | "qsfp28"
            | "wifi"
            | "virtual"
            | "other"
    ) {
        return Err(AppError::Validation(msg(
            "server.device.nic.physical_type_invalid",
        )));
    }
    Ok(())
}

/// 校验网口角色是否在白名单内，越界返回 400。
pub fn validate_interface_role(interface_role: &str) -> Result<(), AppError> {
    if !matches!(
        interface_role,
        "management" | "business" | "loopback" | "uplink" | "other"
    ) {
        return Err(AppError::Validation(msg(
            "server.device.nic.interface_role_invalid",
        )));
    }
    Ok(())
}
