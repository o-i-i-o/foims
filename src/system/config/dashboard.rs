//! 仪表盘统计：各业务域计数聚合与 24 小时活动量。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::Serialize;
use sqlx::Row;

use crate::app_state::AppState;
use foims_common::AppError;

/// 仪表盘统计响应载荷（GET /api/system/dashboard-stats），按业务域分组计数
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardStats {
    pub networks: DashboardNetworksStats,
    pub ips: DashboardIpsStats,
    pub devices: DashboardDevicesStats,
    pub resources: DashboardResourcesStats,
    pub users: DashboardUsersStats,
    pub activity: DashboardActivityStats,
}

/// 网段与区域计数
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardNetworksStats {
    pub networks: i64,
    pub regions: i64,
}

/// IP 地址总量、活跃与状态分布
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardIpsStats {
    pub total: i64,
    pub active: i64,
    pub inactive: i64,
    /// 状态 → 数量分布（status 为自由字符串）
    pub by_status: HashMap<String, i64>,
}

/// 设备总量与类型分布
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardDevicesStats {
    pub total: i64,
    /// 设备类型 → 数量分布
    pub by_type: HashMap<String, i64>,
}

/// 机房资源计数
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardResourcesStats {
    pub rooms: i64,
    pub cabinets: i64,
    pub workstations: i64,
    pub positions: i64,
}

/// 用户总量与活跃数
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardUsersStats {
    pub total: i64,
    pub active: i64,
}

/// 24 小时操作与登录计数
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct DashboardActivityStats {
    pub operations_24h: i64,
    pub logins_24h: i64,
}

/// GET /api/system/dashboard-stats：各表 COUNT 聚合 + 24 小时活动量。
pub async fn get_dashboard_stats(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let networks_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_cidrs")
        .fetch_one(&conn)
        .await?;

    let regions_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM network_regions")
        .fetch_one(&conn)
        .await?;

    let ips_total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM interface_ips")
        .fetch_one(&conn)
        .await?;

    let ips_active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM interface_ips WHERE status = 'active'")
            .fetch_one(&conn)
            .await?;

    let ip_status_rows =
        sqlx::query("SELECT status, COUNT(*) AS cnt FROM interface_ips GROUP BY status")
            .fetch_all(&conn)
            .await?;
    let ip_by_status: HashMap<String, i64> = ip_status_rows
        .iter()
        .map(|r| {
            let status: String = r.get("status");
            let cnt: i64 = r.get("cnt");
            (status, cnt)
        })
        .collect();

    // 设备分布图表数据源
    let device_type_rows =
        sqlx::query("SELECT device_type, COUNT(*) AS cnt FROM devices GROUP BY device_type")
            .fetch_all(&conn)
            .await?;
    let devices_count: i64 = device_type_rows
        .iter()
        .map(|r| {
            let cnt: i64 = r.get("cnt");
            cnt
        })
        .sum();
    let devices_by_type: HashMap<String, i64> = device_type_rows
        .iter()
        .map(|r| {
            let dtype: String = r.get("device_type");
            let cnt: i64 = r.get("cnt");
            (dtype, cnt)
        })
        .collect();

    let rooms_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rooms")
        .fetch_one(&conn)
        .await?;

    let cabinets_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cabinets")
        .fetch_one(&conn)
        .await?;

    let workstations_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workstations")
        .fetch_one(&conn)
        .await?;

    let positions_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM positions")
        .fetch_one(&conn)
        .await?;

    let users_total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&conn)
        .await?;

    let users_active: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE enabled = TRUE")
        .fetch_one(&conn)
        .await?;

    let operations_24h: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM operation_logs WHERE created_at >= NOW() - INTERVAL '24 hours'",
    )
    .fetch_one(&conn)
    .await?;

    let logins_24h: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM login_logs WHERE created_at >= NOW() - INTERVAL '24 hours'",
    )
    .fetch_one(&conn)
    .await?;

    let stats = DashboardStats {
        networks: DashboardNetworksStats {
            networks: networks_count,
            regions: regions_count,
        },
        ips: DashboardIpsStats {
            total: ips_total,
            active: ips_active,
            inactive: ips_total - ips_active,
            by_status: ip_by_status,
        },
        devices: DashboardDevicesStats {
            total: devices_count,
            by_type: devices_by_type,
        },
        resources: DashboardResourcesStats {
            rooms: rooms_count,
            cabinets: cabinets_count,
            workstations: workstations_count,
            positions: positions_count,
        },
        users: DashboardUsersStats {
            total: users_total,
            active: users_active,
        },
        activity: DashboardActivityStats {
            operations_24h,
            logins_24h,
        },
    };

    Ok(foims_common::ok_json(
        stats,
        "server.system.dashboard_stats_retrieved",
    ))
}
