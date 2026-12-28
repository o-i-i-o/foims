//! 设备管理列表：台账设备、网络位置、主 IP 与采集摘要的设备级归并。
//!
//! 资源台账与 IP 判活数据对所有可访问原 IP 页的角色可见；monitored_hosts
//! 的主机指标、标签、版本和来源信息仅对 admin/secadmin 参与查询并返回。
//! 主 IP 只用于展示和定位，不修改 SNMP 实际采集目标。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::response::Response;
use chrono::{DateTime, Utc};
use foims_auth::extractor::AuthUser;
use foims_common::DbProvider;
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{AppError, ok_json};
use foims_models::{DeviceManagementItem, DeviceMonitorSummary};
use sqlx::{FromRow, QueryBuilder};
use uuid::Uuid;

/// 主表行的扁平查询形态；监控列在无权限分支以 NULL 常量返回。
#[derive(Debug, Clone, FromRow)]
struct ManagementRow {
    device_id: Option<Uuid>,
    independent_host_id: Option<Uuid>,
    display_name: String,
    hostname: Option<String>,
    device_type: Option<String>,
    room_name: Option<String>,
    workstation_name: Option<String>,
    cabinet_name: Option<String>,
    start_u: Option<i32>,
    end_u: Option<i32>,
    primary_ip: Option<String>,
    primary_mac: Option<String>,
    ip_count: i64,
    ip_status: Option<String>,
    ip_last_seen: Option<DateTime<Utc>>,
    primary_host_id: Option<Uuid>,
    primary_source: Option<String>,
    host_ids: Vec<Uuid>,
    monitor_status: Option<String>,
    monitor_last_seen: Option<DateTime<Utc>>,
    cpu_usage: Option<f64>,
    mem_usage_pct: Option<f64>,
    disk_usage_pct: Option<f64>,
    max_temp: Option<f64>,
}

const MANAGEMENT_CTE_PREFIX: &str = r#"
WITH visible_devices AS (
    SELECT d.id AS device_id,
           NULL::uuid AS independent_host_id,
           d.name AS display_name,
           d.hostname,
           d.device_type,
           d.room_name,
           d.workstation_name,
           d.cabinet_name,
           d.start_u,
           d.end_u,
           d.room_id,
           NULL::text AS reported_ip
      FROM devices_with_details d
"#;

const ADMIN_DEVICES_SUFFIX: &str = r#"
),
independent_hosts AS (
    SELECT NULL::uuid AS device_id,
           mh.id AS independent_host_id,
           COALESCE(NULLIF(mh.hostname, ''), NULLIF(mh.label, ''), mh.ip, mh.id::text) AS display_name,
           mh.hostname,
           NULL::text AS device_type,
           NULL::text AS room_name,
           NULL::text AS workstation_name,
           NULL::text AS cabinet_name,
           NULL::integer AS start_u,
           NULL::integer AS end_u,
           NULL::uuid AS room_id,
           mh.ip AS reported_ip
      FROM monitored_hosts mh
     WHERE mh.device_id IS NULL
),
"#;

const NETWORK_DEVICES_SUFFIX: &str = r#"
      WHERE EXISTS (
          SELECT 1
            FROM device_interfaces di
            JOIN interface_ips i ON i.device_interface_id = di.id
           WHERE di.device_id = d.id
      )
),
independent_hosts AS (
    SELECT NULL::uuid AS device_id,
           NULL::uuid AS independent_host_id,
           ''::text AS display_name,
           NULL::text AS hostname,
           NULL::text AS device_type,
           NULL::text AS room_name,
           NULL::text AS workstation_name,
           NULL::text AS cabinet_name,
           NULL::integer AS start_u,
           NULL::integer AS end_u,
           NULL::uuid AS room_id,
           NULL::text AS reported_ip
      WHERE FALSE
),
"#;

const MANAGEMENT_CTE_SUFFIX: &str = r#"
logical_devices AS (
    SELECT * FROM visible_devices
    UNION ALL
    SELECT * FROM independent_hosts
),
ip_summary AS (
    SELECT di.device_id,
           COUNT(i.id)::bigint AS ip_count,
           CASE
               WHEN bool_or(i.status = 'active') THEN 'active'
               WHEN COUNT(i.id) > 0 THEN 'inactive'
               ELSE NULL
           END AS ip_status,
           MAX(i.last_seen) AS ip_last_seen
      FROM device_interfaces di
      JOIN interface_ips i ON i.device_interface_id = di.id
     GROUP BY di.device_id
),
primary_address AS (
    SELECT device_id, ip_address, mac_address
      FROM (
            SELECT di.device_id,
                   host(i.ip_address) AS ip_address,
                   di.mac_address,
                   ROW_NUMBER() OVER (
                       PARTITION BY di.device_id
                       ORDER BY
                           CASE WHEN di.interface_role = 'management' THEN 0 ELSE 1 END,
                           __SNMP_TARGET_PRIORITY__,
                           CASE WHEN di.monitored THEN 0 ELSE 1 END,
                           CASE WHEN di.interface_role = 'loopback'
                                     OR di.physical_type = 'virtual' THEN 1 ELSE 0 END,
                           di.sort_order,
                           di.name,
                           i.created_at,
                           i.id
                   ) AS rn
              FROM device_interfaces di
              JOIN interface_ips i ON i.device_interface_id = di.id
              __SNMP_TARGET_JOIN__
           ) ranked
     WHERE rn = 1
),
primary_interface AS (
    SELECT device_id, mac_address
      FROM (
            SELECT di.device_id,
                   di.mac_address,
                   ROW_NUMBER() OVER (
                       PARTITION BY di.device_id
                       ORDER BY
                           CASE WHEN di.interface_role = 'management' THEN 0 ELSE 1 END,
                           CASE WHEN di.monitored THEN 0 ELSE 1 END,
                           CASE WHEN di.interface_role = 'loopback'
                                     OR di.physical_type = 'virtual' THEN 1 ELSE 0 END,
                           di.sort_order,
                           di.name,
                           di.id
                   ) AS rn
              FROM device_interfaces di
             WHERE di.mac_address IS NOT NULL
           ) ranked
     WHERE rn = 1
)
__MONITOR_SUMMARY_CTE__
"#;

const ADMIN_MONITOR_SUMMARY: &str = r#"
,
monitor_summary AS (
    SELECT mh.device_id,
           CASE WHEN mh.device_id IS NULL THEN mh.id END AS independent_host_id,
           CASE
               WHEN bool_or(mh.status = 'active') THEN 'active'
               WHEN bool_and(mh.status = 'disabled') THEN 'disabled'
               ELSE 'offline'
           END AS monitor_status,
           MAX(mh.last_seen) AS monitor_last_seen,
           (array_agg(mh.id ORDER BY
               CASE mh.status WHEN 'active' THEN 0 WHEN 'offline' THEN 1 ELSE 2 END,
               mh.last_seen DESC NULLS LAST))[1] AS primary_host_id,
           (array_agg(mh.source ORDER BY
               CASE mh.status WHEN 'active' THEN 0 WHEN 'offline' THEN 1 ELSE 2 END,
               mh.last_seen DESC NULLS LAST))[1] AS primary_source,
           array_agg(mh.id) AS host_ids,
           (array_agg(mh.cpu_usage ORDER BY mh.last_seen DESC NULLS LAST)
               FILTER (WHERE mh.status = 'active' AND mh.cpu_usage IS NOT NULL))[1]::float8 AS cpu_usage,
           (array_agg(mh.mem_usage_pct ORDER BY mh.last_seen DESC NULLS LAST)
               FILTER (WHERE mh.status = 'active' AND mh.mem_usage_pct IS NOT NULL))[1]::float8 AS mem_usage_pct,
           (array_agg(mh.disk_usage_pct ORDER BY mh.last_seen DESC NULLS LAST)
               FILTER (WHERE mh.status = 'active' AND mh.disk_usage_pct IS NOT NULL))[1]::float8 AS disk_usage_pct,
           (array_agg(mh.max_temp ORDER BY mh.last_seen DESC NULLS LAST)
               FILTER (WHERE mh.status = 'active' AND mh.max_temp IS NOT NULL))[1]::float8 AS max_temp,
           string_agg(CONCAT_WS(' ', mh.hostname, mh.label), ' ') AS search_text
      FROM monitored_hosts mh
     GROUP BY mh.device_id, CASE WHEN mh.device_id IS NULL THEN mh.id END
)
"#;

const LOGICAL_FROM: &str = r#"
FROM logical_devices l
LEFT JOIN ip_summary ips ON ips.device_id = l.device_id
LEFT JOIN primary_address pa ON pa.device_id = l.device_id
LEFT JOIN primary_interface pi ON pi.device_id = l.device_id
"#;

const ADMIN_MONITOR_JOIN: &str = r#"
LEFT JOIN monitor_summary mon
       ON mon.device_id IS NOT DISTINCT FROM l.device_id
      AND mon.independent_host_id IS NOT DISTINCT FROM l.independent_host_id
"#;

const ADMIN_SELECT: &str = r#"
SELECT l.device_id, l.independent_host_id, l.display_name, l.hostname, l.device_type,
       l.room_name, l.workstation_name, l.cabinet_name, l.start_u, l.end_u,
       COALESCE(pa.ip_address, l.reported_ip) AS primary_ip,
       COALESCE(pa.mac_address, pi.mac_address) AS primary_mac,
       COALESCE(ips.ip_count, 0) AS ip_count,
       ips.ip_status,
       ips.ip_last_seen,
       mon.primary_host_id,
       mon.primary_source,
       COALESCE(mon.host_ids, ARRAY[]::uuid[]) AS host_ids,
       mon.monitor_status,
       mon.monitor_last_seen,
       mon.cpu_usage,
       mon.mem_usage_pct,
       mon.disk_usage_pct,
       mon.max_temp
"#;

const NETWORK_SELECT: &str = r#"
SELECT l.device_id, l.independent_host_id, l.display_name, l.hostname, l.device_type,
       l.room_name, l.workstation_name, l.cabinet_name, l.start_u, l.end_u,
       COALESCE(pa.ip_address, l.reported_ip) AS primary_ip,
       COALESCE(pa.mac_address, pi.mac_address) AS primary_mac,
       COALESCE(ips.ip_count, 0) AS ip_count,
       ips.ip_status,
       ips.ip_last_seen,
       NULL::uuid AS primary_host_id,
       NULL::text AS primary_source,
       ARRAY[]::uuid[] AS host_ids,
       NULL::text AS monitor_status,
       NULL::timestamptz AS monitor_last_seen,
       NULL::float8 AS cpu_usage,
       NULL::float8 AS mem_usage_pct,
       NULL::float8 AS disk_usage_pct,
       NULL::float8 AS max_temp
"#;

/// GET /api/resources/device-management：设备级分页列表。
///
/// 非监控角色只返回至少有一个 IP 的台账设备；admin/secadmin 额外返回全部
/// 台账设备及独立采集主机。status=offline 同时接受采集 offline 与 IP inactive，
/// unknown 表示两种状态均不存在，避免把“从未发现”误报为离线。
pub async fn get_device_management<P: DbProvider>(
    State(state): State<Arc<P>>,
    user: AuthUser,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let can_view_monitor = matches!(user.role.as_str(), "admin" | "secadmin");
    let pagination = Pagination::from_query(&query);
    let search = query.get("search").cloned().unwrap_or_default();
    let status = query.get("status").cloned().unwrap_or_default();
    let device_type = query.get("device_type").cloned().unwrap_or_default();
    let device_id = crate::helpers::parse_optional_uuid(&query, "device_id")?;
    let org_id = crate::helpers::parse_optional_uuid(&query, "org_id")?;
    let room_id = crate::helpers::parse_optional_uuid(&query, "room_id")?;
    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // CTE 的作用域差异来自固定角色分支，不拼接用户输入。非监控角色的主 IP
    // 选择不关联 monitored_hosts，避免仅因展示排序读取采集侧数据。
    let (snmp_target_priority, snmp_target_join) = if can_view_monitor {
        (
            "CASE WHEN snmp.ip = host(i.ip_address) THEN 0 ELSE 1 END",
            "LEFT JOIN monitored_hosts snmp
                    ON snmp.device_id = di.device_id
                   AND snmp.source = 'snmp'",
        )
    } else {
        ("1", "")
    };
    let management_cte = MANAGEMENT_CTE_SUFFIX
        .replace("__SNMP_TARGET_PRIORITY__", snmp_target_priority)
        .replace("__SNMP_TARGET_JOIN__", snmp_target_join)
        .replace(
            "__MONITOR_SUMMARY_CTE__",
            if can_view_monitor {
                ADMIN_MONITOR_SUMMARY
            } else {
                ""
            },
        );
    let scope_cte = format!(
        "{MANAGEMENT_CTE_PREFIX}{}{management_cte}",
        if can_view_monitor {
            ADMIN_DEVICES_SUFFIX
        } else {
            NETWORK_DEVICES_SUFFIX
        }
    );

    let effective_status = if can_view_monitor {
        "COALESCE(mon.monitor_status, ips.ip_status)"
    } else {
        "ips.ip_status"
    };
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("device_type", "desc") => "l.device_type DESC NULLS LAST, l.display_name ASC",
        ("device_type", _) => "l.device_type ASC NULLS LAST, l.display_name ASC",
        ("primary_ip", "desc") => {
            "COALESCE(pa.ip_address, l.reported_ip) DESC NULLS LAST, l.device_id DESC NULLS LAST, l.independent_host_id DESC NULLS LAST"
        }
        ("primary_ip", _) => {
            "COALESCE(pa.ip_address, l.reported_ip) ASC NULLS LAST, l.device_id ASC NULLS LAST, l.independent_host_id ASC NULLS LAST"
        }
        ("primary_mac", "desc") => {
            "COALESCE(pa.mac_address, pi.mac_address) DESC NULLS LAST, l.display_name ASC, l.device_id DESC NULLS LAST, l.independent_host_id DESC NULLS LAST"
        }
        ("primary_mac", _) => {
            "COALESCE(pa.mac_address, pi.mac_address) ASC NULLS LAST, l.display_name ASC, l.device_id ASC NULLS LAST, l.independent_host_id ASC NULLS LAST"
        }
        ("room_name", "desc") => "l.room_name DESC NULLS LAST, l.display_name ASC",
        ("room_name", _) => "l.room_name ASC NULLS LAST, l.display_name ASC",
        ("status", "asc") if can_view_monitor => {
            "COALESCE(mon.monitor_status, ips.ip_status) ASC NULLS LAST"
        }
        ("status", "desc") if can_view_monitor => {
            "COALESCE(mon.monitor_status, ips.ip_status) DESC NULLS LAST"
        }
        ("status", "asc") => "ips.ip_status ASC NULLS LAST",
        ("status", "desc") => "ips.ip_status DESC NULLS LAST",
        ("last_activity_at", "asc") => {
            if can_view_monitor {
                "COALESCE(mon.monitor_last_seen, ips.ip_last_seen) ASC NULLS LAST"
            } else {
                "ips.ip_last_seen ASC NULLS LAST"
            }
        }
        ("last_activity_at", _) => {
            if can_view_monitor {
                "COALESCE(mon.monitor_last_seen, ips.ip_last_seen) DESC NULLS LAST"
            } else {
                "ips.ip_last_seen DESC NULLS LAST"
            }
        }
        ("cpu_usage", "desc") if can_view_monitor => "mon.cpu_usage DESC NULLS LAST",
        ("cpu_usage", "asc") if can_view_monitor => "mon.cpu_usage ASC NULLS LAST",
        ("mem_usage_pct", "desc") if can_view_monitor => "mon.mem_usage_pct DESC NULLS LAST",
        ("mem_usage_pct", "asc") if can_view_monitor => "mon.mem_usage_pct ASC NULLS LAST",
        ("disk_usage_pct", "desc") if can_view_monitor => "mon.disk_usage_pct DESC NULLS LAST",
        ("disk_usage_pct", "asc") if can_view_monitor => "mon.disk_usage_pct ASC NULLS LAST",
        ("max_temp", "desc") if can_view_monitor => "mon.max_temp DESC NULLS LAST",
        ("max_temp", "asc") if can_view_monitor => "mon.max_temp ASC NULLS LAST",
        ("display_name", "desc") => "l.display_name DESC",
        _ => "l.display_name ASC",
    };

    let search_pattern = (!search.is_empty())
        .then(|| foims_common::net::escape_like(&search))
        .filter(|pattern| !pattern.is_empty());

    let push_filters = |builder: &mut QueryBuilder<sqlx::Postgres>| {
        if let Some(pattern) = &search_pattern {
            builder.push(" AND (l.display_name ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR l.hostname ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR pa.ip_address ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR l.reported_ip ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR pa.mac_address ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(
                " OR EXISTS (
                    SELECT 1
                      FROM device_interfaces search_di
                      JOIN interface_ips search_i ON search_i.device_interface_id = search_di.id
                     WHERE search_di.device_id = l.device_id
                       AND (host(search_i.ip_address) ILIKE ",
            );
            builder.push_bind(pattern.clone());
            builder.push(" OR search_di.mac_address ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push("))");
            builder.push(" OR l.room_name ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR l.workstation_name ILIKE ");
            builder.push_bind(pattern.clone());
            builder.push(" OR l.cabinet_name ILIKE ");
            builder.push_bind(pattern.clone());
            if can_view_monitor {
                builder.push(" OR mon.search_text ILIKE ");
                builder.push_bind(pattern.clone());
            }
            builder.push(")");
        }
        if !device_type.is_empty() {
            builder.push(" AND l.device_type = ");
            builder.push_bind(device_type.clone());
        }
        if let Some(device_id) = device_id {
            builder.push(" AND l.device_id = ");
            builder.push_bind(device_id);
        }
        // 组织筛选按组织子树命中房间，再限定设备所属房间（与房间列表口径一致）
        if let Some(org_id) = org_id {
            builder.push(
                " AND l.room_id IN (SELECT r.id FROM rooms r WHERE r.org_id IN (\
                 WITH RECURSIVE org_tree AS (SELECT id FROM organizations WHERE id = ",
            );
            builder.push_bind(org_id);
            builder.push(
                " UNION ALL SELECT o.id FROM organizations o \
                 JOIN org_tree t ON o.parent_id = t.id) SELECT id FROM org_tree))",
            );
        }
        if let Some(room_id) = room_id {
            builder.push(" AND l.room_id = ");
            builder.push_bind(room_id);
        }
        match status.as_str() {
            "active" => {
                builder.push(format!(" AND {effective_status} = 'active'"));
            }
            "offline" => {
                builder.push(format!(
                    " AND {effective_status} IN ('offline', 'inactive')"
                ));
            }
            "disabled" if can_view_monitor => {
                builder.push(" AND mon.monitor_status = 'disabled'");
            }
            "unknown" => {
                builder.push(format!(" AND {effective_status} IS NULL"));
            }
            "inactive" => {
                builder.push(" AND ips.ip_status = 'inactive'");
            }
            _ => {}
        }
    };

    let count_sql = format!(
        "{scope_cte} SELECT COUNT(*) {LOGICAL_FROM} {}",
        if can_view_monitor {
            ADMIN_MONITOR_JOIN
        } else {
            ""
        }
    );
    let mut count_builder = QueryBuilder::<sqlx::Postgres>::new(count_sql);
    count_builder.push(" WHERE 1=1");
    push_filters(&mut count_builder);
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let data_sql = format!(
        "{scope_cte} {} {LOGICAL_FROM} {}",
        if can_view_monitor {
            ADMIN_SELECT
        } else {
            NETWORK_SELECT
        },
        if can_view_monitor {
            ADMIN_MONITOR_JOIN
        } else {
            ""
        }
    );
    let mut data_builder = QueryBuilder::<sqlx::Postgres>::new(data_sql);
    data_builder.push(" WHERE 1=1");
    push_filters(&mut data_builder);
    data_builder.push(" ORDER BY ");
    data_builder.push(order_clause);
    data_builder.push(", l.device_id NULLS LAST, l.independent_host_id NULLS LAST");
    data_builder.push(" LIMIT ");
    data_builder.push_bind(pagination.page_size);
    data_builder.push(" OFFSET ");
    data_builder.push_bind(pagination.offset);

    let rows = data_builder
        .build_query_as::<ManagementRow>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    let items = rows
        .into_iter()
        .map(|row| {
            let monitor = match (
                row.primary_host_id,
                row.primary_source.clone(),
                row.monitor_status.clone(),
            ) {
                (Some(primary_host_id), Some(primary_source), Some(status)) if can_view_monitor => {
                    Some(DeviceMonitorSummary {
                        primary_host_id,
                        primary_source,
                        host_ids: row.host_ids.clone(),
                        status,
                        last_seen: row.monitor_last_seen,
                        cpu_usage: row.cpu_usage,
                        mem_usage_pct: row.mem_usage_pct,
                        disk_usage_pct: row.disk_usage_pct,
                        max_temp: row.max_temp,
                    })
                }
                _ => None,
            };
            let (status, status_source) = if monitor.is_some() {
                (row.monitor_status, "monitor")
            } else if row.ip_status.is_some() {
                (row.ip_status.clone(), "ip")
            } else {
                (None, "none")
            };
            let (last_activity_at, activity_kind) = match (row.monitor_last_seen, row.ip_last_seen)
            {
                (Some(last_seen), _) if monitor.is_some() => {
                    (Some(last_seen), Some("monitor".to_string()))
                }
                (_, Some(last_seen)) => (Some(last_seen), Some("ip".to_string())),
                _ => (None, None),
            };
            DeviceManagementItem {
                device_id: row.device_id,
                independent_host_id: row.independent_host_id,
                display_name: row.display_name,
                hostname: row.hostname,
                device_type: row.device_type,
                room_name: row.room_name,
                workstation_name: row.workstation_name,
                cabinet_name: row.cabinet_name,
                start_u: row.start_u,
                end_u: row.end_u,
                primary_ip: row.primary_ip,
                primary_mac: row.primary_mac,
                ip_count: row.ip_count,
                ip_status: row.ip_status,
                status,
                status_source: status_source.to_string(),
                last_activity_at,
                activity_kind,
                monitor,
            }
        })
        .collect::<Vec<_>>();

    Ok(ok_json(
        paged_response(items, total, &pagination),
        "server.device.list_retrieved",
    ))
}
