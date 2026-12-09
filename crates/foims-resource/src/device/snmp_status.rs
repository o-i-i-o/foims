//! 设备 SNMP 轮询健康查询（状态由趋势轮询路径 snmp_poll 维护，本模块仅
//! 提供读库 handler：状态行 + 24h/7d 可用率聚合）。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::DbProvider;
use foims_common::{AppError, msg};
use foims_models::{DeviceSnmpAvailability, DeviceSnmpHealth, DeviceSnmpStatus};

/// 可用率聚合行（COALESCE 兜底无记录设备）。
#[derive(sqlx::FromRow)]
struct AvailabilityRow {
    planned_24h: i64,
    success_24h: i64,
    planned_7d: i64,
    success_7d: i64,
}

/// 纯函数：按「计划轮询次数/成功次数」计算可用率（0-100）；
/// 分母为 0（无计划轮次/新设备）时返回 None，避免除零与误导性 100%。
fn availability_pct(planned: i64, success: i64) -> Option<f64> {
    if planned <= 0 {
        return None;
    }
    Some((success.min(planned) as f64) / planned as f64 * 100.0)
}

/// GET /api/resources/devices/{id}/snmp-status：读库返回轮询健康状态与
/// 24h/7d 可用率（设备不存在 404；无状态行的设备返回空状态 + 空聚合）。
pub async fn get_device_snmp_status<P: DbProvider>(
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

    let status = sqlx::query_as::<_, DeviceSnmpStatus>(
        "SELECT * FROM device_snmp_status WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_optional(&conn)
    .await?;

    let agg = sqlx::query_as::<_, AvailabilityRow>(
        r"SELECT COALESCE(SUM(planned) FILTER (WHERE day >= CURRENT_DATE - INTERVAL '1 day'), 0) AS planned_24h,
                 COALESCE(SUM(success) FILTER (WHERE day >= CURRENT_DATE - INTERVAL '1 day'), 0) AS success_24h,
                 COALESCE(SUM(planned) FILTER (WHERE day >= CURRENT_DATE - INTERVAL '7 days'), 0) AS planned_7d,
                 COALESCE(SUM(success) FILTER (WHERE day >= CURRENT_DATE - INTERVAL '7 days'), 0) AS success_7d
            FROM device_snmp_poll_daily
           WHERE device_id = $1",
    )
    .bind(device_id)
    .fetch_one(&conn)
    .await?;

    let status = status.unwrap_or(DeviceSnmpStatus {
        device_id,
        last_poll_at: None,
        last_success_at: None,
        last_error: None,
        consecutive_failures: 0,
        rtt_ms: None,
        time_offset_secs: None,
        poll_enabled: false,
        collect_flags: None,
        updated_at: chrono::Utc::now(),
    });
    let availability = DeviceSnmpAvailability {
        planned_24h: agg.planned_24h,
        success_24h: agg.success_24h,
        planned_7d: agg.planned_7d,
        success_7d: agg.success_7d,
        availability_24h: availability_pct(agg.planned_24h, agg.success_24h),
        availability_7d: availability_pct(agg.planned_7d, agg.success_7d),
    };

    Ok(foims_common::ok_json(
        DeviceSnmpHealth {
            status,
            availability,
        },
        "server.device.snmp_health.fetched",
    ))
}

#[cfg(test)]
mod tests {
    use super::availability_pct;

    #[test]
    fn 可用率_分母与钳制() {
        // 无计划轮次返回 None（避免新设备误报 100%）
        assert_eq!(availability_pct(0, 0), None);
        // 正常比例
        assert!((availability_pct(288, 286).unwrap() - 99.305_55).abs() < 0.001);
        // 成功数超过计划数（理论上不应出现）钳制为 100
        assert_eq!(availability_pct(10, 20), Some(100.0));
    }
}
