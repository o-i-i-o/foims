//! 未知设备登记（docs/SNMP模块重构方案.md §6.5「未知设备发现」）：
//! 识别未命中（generic 兜底）时把 sysObjectID + sysDescr upsert 到
//! `snmp_unknown_devices` 表（首见/末见/次数），替代「跟随上游自动获得
//! 覆盖」的旧模式——运维定期看这张表决定补哪些品牌 profile。
//!
//! 登记点收敛在趋势轮询（snmp_poll）：趋势路径 5 分钟覆盖全部已配置
//! SNMP 设备，实时路径设备集为其子集，重复登记无增益。记录走后台旁路
//! （best-effort）：spawn 独立任务入库，失败仅记日志，不阻塞识别与采集。

use async_snmp::Oid;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use foims_auth::extractor::AdminOrSecAdminUser;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, DbProvider, msg};

use crate::vendor::Identity;

/// 未知设备证据行（GET /api/snmp/unknown-devices）。
#[derive(Debug, Clone, Serialize, sqlx::FromRow, ts_rs::TS)]
#[ts(export)]
pub struct SnmpUnknownDevice {
    pub id: Uuid,
    pub evidence_key: String,
    pub sys_object_id: String,
    pub sys_descr: String,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub hit_count: i64,
    pub ignored: bool,
    pub ignored_at: Option<DateTime<Utc>>,
    pub last_device_id: Option<Uuid>,
    pub last_device_name: Option<String>,
}

/// 未知设备证据分页查询；status 取 all/active/ignored，缺省 active（待处理）。
#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct SnmpUnknownDeviceQuery {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub status: Option<String>,
    pub keyword: Option<String>,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct UpdateUnknownDeviceBody {
    pub ignored: bool,
}

/// 识别未命中时登记未知设备（后台旁路，best-effort）。
///
/// `identity` 为本轮识别结果；`sys_object_id`/`sys_descr` 为系统组原始
/// 证据（两者全空时不登记——无识别价值）。profile 非 generic（已识别）
/// 时不登记。
pub fn record_if_unknown(
    pool: &PgPool,
    identity: &Identity,
    device_id: Uuid,
    sys_object_id: Option<&Oid>,
    sys_descr: Option<&str>,
) {
    if identity.profile.id != crate::vendor::registry::GENERIC_ID {
        return;
    }
    let object_id = sys_object_id.map_or(String::new(), |o| o.to_string());
    let descr = sys_descr.map(normalize_descr).unwrap_or_default();
    if object_id.is_empty() && descr.is_empty() {
        return;
    }
    // 证据键：优先 sysObjectID（稳定标识）；无 objectID 时退化为归一化
    // sysDescr 前缀。避免完整 sysDescr（含版本号/uptime 等易变字段）进入
    // 唯一键导致持续新增行（§P3-5）。
    let evidence_key = if object_id.is_empty() {
        descr.chars().take(EVIDENCE_KEY_MAX).collect::<String>()
    } else {
        object_id.chars().take(EVIDENCE_KEY_MAX).collect::<String>()
    };
    let pool = pool.clone();
    tokio::spawn(async move {
        let result = sqlx::query(
            r"INSERT INTO snmp_unknown_devices
                (evidence_key, sys_object_id, sys_descr, first_seen, last_seen, hit_count, last_device_id)
              VALUES ($1, $2, $3, NOW(), NOW(), 1, $4)
              ON CONFLICT (evidence_key) DO UPDATE SET
                  sys_object_id = EXCLUDED.sys_object_id,
                  sys_descr = EXCLUDED.sys_descr,
                  last_seen = EXCLUDED.last_seen,
                  hit_count = snmp_unknown_devices.hit_count + 1,
                  last_device_id = EXCLUDED.last_device_id",
        )
        .bind(&evidence_key)
        .bind(&object_id)
        .bind(&descr)
        .bind(device_id)
        .execute(&pool)
        .await;
        if let Err(e) = result {
            tracing::warn!("SNMP 未知设备登记失败（旁路忽略）: object_id={object_id}: {e}");
        }
    });
}

/// 未知设备证据键最大长度（与库表 VARCHAR(255) 对齐）。
const EVIDENCE_KEY_MAX: usize = 255;

/// sysDescr 归一：折叠空白并截断，降低易变/超长描述造成的键膨胀。
fn normalize_descr(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// GET /api/snmp/unknown-devices：分页查看未识别 profile 的系统证据。
pub async fn list_unknown_devices<P: DbProvider>(
    State(state): State<std::sync::Arc<P>>,
    _user: AdminOrSecAdminUser,
    Query(query): Query<SnmpUnknownDeviceQuery>,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let pagination = Pagination::new(query.page.unwrap_or(1), query.page_size.unwrap_or(20));
    let status = query.status.as_deref().unwrap_or("active");
    if !matches!(status, "active" | "ignored" | "all") {
        return Err(AppError::Validation(
            msg("server.common.invalid_param").with("param", "status"),
        ));
    }
    let keyword = query
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(foims_common::net::escape_like);

    let mut count = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT COUNT(*) FROM snmp_unknown_devices u WHERE 1=1",
    );
    push_filters(&mut count, status, keyword.as_deref());
    let total: i64 = count
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&pool)
        .await?;

    let mut rows = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        r"SELECT u.id, u.evidence_key, u.sys_object_id, u.sys_descr,
                  u.first_seen, u.last_seen, u.hit_count, u.ignored, u.ignored_at,
                  u.last_device_id, d.name AS last_device_name
           FROM snmp_unknown_devices u
           LEFT JOIN devices d ON d.id = u.last_device_id
          WHERE 1=1",
    );
    push_filters(&mut rows, status, keyword.as_deref());
    rows.push(" ORDER BY u.last_seen DESC, u.id DESC LIMIT ")
        .push_bind(pagination.page_size)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let items = rows
        .build_query_as::<SnmpUnknownDevice>()
        .persistent(false)
        .fetch_all(&pool)
        .await?;

    Ok(foims_common::ok_json(
        paged_response(items, total, &pagination),
        msg("server.snmp.unknown_devices_retrieved"),
    ))
}

fn push_filters(
    builder: &mut sqlx::QueryBuilder<sqlx::Postgres>,
    status: &str,
    keyword: Option<&str>,
) {
    match status {
        "active" => builder.push(" AND NOT u.ignored"),
        "ignored" => builder.push(" AND u.ignored"),
        _ => builder,
    };
    if let Some(pattern) = keyword {
        builder
            .push(" AND (u.sys_object_id ILIKE ")
            .push_bind(pattern.to_string())
            .push(" ESCAPE '\\' OR u.sys_descr ILIKE ")
            .push_bind(pattern.to_string())
            .push(" ESCAPE '\\')");
    }
}

/// PATCH /api/snmp/unknown-devices/{id}：忽略/恢复处置状态。
pub async fn update_unknown_device<P: DbProvider>(
    State(state): State<std::sync::Arc<P>>,
    _user: AdminOrSecAdminUser,
    Path(id): Path<Uuid>,
    axum::Json(body): axum::Json<UpdateUnknownDeviceBody>,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let result = sqlx::query(
        r"UPDATE snmp_unknown_devices
             SET ignored = $2,
                 ignored_at = CASE WHEN $2 THEN NOW() ELSE NULL END
           WHERE id = $1",
    )
    .bind(id)
    .bind(body.ignored)
    .execute(&pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(msg(
            "server.snmp.unknown_device_not_found",
        )));
    }
    Ok(foims_common::ok_json(
        serde_json::json!({ "id": id, "ignored": body.ignored }),
        msg("server.snmp.unknown_device_updated"),
    ))
}

/// DELETE /api/snmp/unknown-devices/{id}：人工删除证据。
pub async fn delete_unknown_device<P: DbProvider>(
    State(state): State<std::sync::Arc<P>>,
    _user: AdminOrSecAdminUser,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let pool = state.pool()?.get_conn();
    let result = sqlx::query("DELETE FROM snmp_unknown_devices WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(msg(
            "server.snmp.unknown_device_not_found",
        )));
    }
    Ok(foims_common::ok_json(
        serde_json::json!({ "id": id }),
        msg("server.snmp.unknown_device_deleted"),
    ))
}
