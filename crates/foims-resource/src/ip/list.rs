//! IP 明细列表与设备视角查询。

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;

use foims_common::AppError;
use foims_common::DbProvider;
use foims_common::msg;
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{IpDetail, IpDetailWithNames};
use uuid::Uuid;

/// IP 列表过滤条件（经解析与转义后的形态）。
struct IpListFilters {
    /// 全局搜索关键字（转义 ILIKE 通配符）。
    search: Option<String>,
    status: Option<String>,
    device_name: Option<String>,
    device_type: Option<String>,
    network: Option<String>,
    ip_address: Option<String>,
    mac_address: Option<String>,
    subnet_id: Option<Uuid>,
    /// 设备精确过滤（设备视角 IP 明细）：设备详情下钻按 id 取单机地址，
    /// 不承担 device_name ILIKE 模糊匹配的同名/子串误命中风险。
    device_id: Option<Uuid>,
    /// 机位 ID 批量过滤（机柜可视化分批拉取机位 IP）。
    position_ids: Vec<Uuid>,
}

/// 追加 IP 列表过滤条件，供 COUNT 与数据查询共用。
///
/// 所有 ILIKE 模式均经 `escape_like` 转义（`%`/`_`/`\` 按字面匹配），
/// 值通过 `push_bind` 参数绑定。
fn push_ip_filters(builder: &mut sqlx::QueryBuilder<sqlx::Postgres>, filters: &IpListFilters) {
    let mut first = true;
    let next = |builder: &mut sqlx::QueryBuilder<sqlx::Postgres>, first: &mut bool| {
        let prefix = if *first {
            *first = false;
            " WHERE ("
        } else {
            " AND ("
        };
        builder.push(prefix);
    };

    if let Some(pattern) = &filters.search {
        next(builder, &mut first);
        builder
            .push("ip_address::TEXT ILIKE ")
            .push_bind(pattern)
            .push(" OR mac_address ILIKE ")
            .push_bind(pattern)
            .push(" OR hostname ILIKE ")
            .push_bind(pattern)
            .push(" OR device_name ILIKE ")
            .push_bind(pattern)
            .push(" OR workstation_name ILIKE ")
            .push_bind(pattern)
            .push(" OR cabinet_position_name ILIKE ")
            .push_bind(pattern)
            .push(" OR network_name ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(status) = &filters.status {
        next(builder, &mut first);
        builder.push("status = ").push_bind(status).push(")");
    }
    if let Some(pattern) = &filters.device_name {
        next(builder, &mut first);
        builder
            .push("device_name ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(pattern) = &filters.device_type {
        next(builder, &mut first);
        builder
            .push("device_type ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(pattern) = &filters.network {
        next(builder, &mut first);
        builder
            .push("network_name ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(pattern) = &filters.ip_address {
        next(builder, &mut first);
        builder
            .push("ip_address::TEXT ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(pattern) = &filters.mac_address {
        next(builder, &mut first);
        builder
            .push("mac_address ILIKE ")
            .push_bind(pattern)
            .push(")");
    }
    if let Some(subnet_id) = filters.subnet_id {
        next(builder, &mut first);
        builder.push("subnet_id = ").push_bind(subnet_id).push(")");
    }
    if let Some(device_id) = filters.device_id {
        next(builder, &mut first);
        builder.push("device_id = ").push_bind(device_id).push(")");
    }
    if !filters.position_ids.is_empty() {
        next(builder, &mut first);
        builder
            .push("position_id = ANY(")
            .push_bind(&filters.position_ids)
            .push("))");
    }
}

/// 严格解析逗号分隔的机位 ID；空参数视为未过滤，任一非法片段都返回 400。
fn parse_position_ids(value: Option<&str>) -> Result<Vec<Uuid>, AppError> {
    match value {
        Some(value) if !value.trim().is_empty() => value
            .split(',')
            .map(|part| {
                Uuid::parse_str(part.trim()).map_err(|_| {
                    AppError::Validation(
                        msg("server.common.invalid_param").with("param", "position_ids"),
                    )
                })
            })
            .collect(),
        _ => Ok(Vec::new()),
    }
}

/// GET /api/resources/ip：分页获取 IP 明细列表（基于 ip_with_details 视图的
/// 关键字/状态/设备/网段/机位过滤与白名单排序）。
pub async fn get_ip_details<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    let search = query.get("search").map_or("", std::string::String::as_str);
    let status = query.get("status").map_or("", std::string::String::as_str);
    let device_name = query
        .get("device_name")
        .map_or("", std::string::String::as_str);
    let device_type = query
        .get("device_type")
        .map_or("", std::string::String::as_str);
    let network = query.get("network").map_or("", std::string::String::as_str);
    let ip_address = query
        .get("ip_address")
        .map_or("", std::string::String::as_str);
    let mac_address = query
        .get("mac_address")
        .map_or("", std::string::String::as_str);
    let pagination = Pagination::from_query(&query);

    // 所有 ID 过滤参数严格解析：非法值 400，绝不退化为全量查询或丢弃片段。
    let subnet_id = crate::helpers::parse_optional_uuid(&query, "subnet_id")?;
    let device_id = crate::helpers::parse_optional_uuid(&query, "device_id")?;
    let position_ids = parse_position_ids(query.get("position_ids").map(String::as_str))?;

    let filters = IpListFilters {
        search: (!search.is_empty()).then(|| foims_common::net::escape_like(search)),
        status: (!status.is_empty()).then(|| status.to_string()),
        device_name: (!device_name.is_empty()).then(|| foims_common::net::escape_like(device_name)),
        device_type: (!device_type.is_empty()).then(|| foims_common::net::escape_like(device_type)),
        network: (!network.is_empty()).then(|| foims_common::net::escape_like(network)),
        ip_address: (!ip_address.is_empty()).then(|| foims_common::net::escape_like(ip_address)),
        mac_address: (!mac_address.is_empty()).then(|| foims_common::net::escape_like(mac_address)),
        subnet_id,
        device_id,
        position_ids,
    };

    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序，避免注入。
    // 视图列 ip_address 为 host() 输出的 TEXT，直排是字典序（"10.0.0.10" <
    // "10.0.0.2"）；转回 inet 后按数值大小排序（db-schema-review 第九节）
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("device_name", "desc") => "ORDER BY device_name DESC NULLS LAST, updated_at DESC, id DESC",
        ("device_name", _) => "ORDER BY device_name ASC NULLS LAST, updated_at DESC, id DESC",
        ("device_type", "desc") => "ORDER BY device_type DESC, updated_at DESC, id DESC",
        ("device_type", _) => "ORDER BY device_type ASC, updated_at DESC, id DESC",
        ("network_name", "desc") => {
            "ORDER BY network_name DESC NULLS LAST, updated_at DESC, id DESC"
        }
        ("network_name", _) => "ORDER BY network_name ASC NULLS LAST, updated_at DESC, id DESC",
        ("ip_address", "desc") => {
            "ORDER BY ip_with_details.ip_address::inet DESC, updated_at DESC, id DESC"
        }
        ("ip_address", _) => {
            "ORDER BY ip_with_details.ip_address::inet ASC, updated_at DESC, id DESC"
        }
        ("mac_address", "desc") => "ORDER BY mac_address DESC NULLS LAST, updated_at DESC, id DESC",
        ("mac_address", _) => "ORDER BY mac_address ASC NULLS LAST, updated_at DESC, id DESC",
        ("hostname", "desc") => "ORDER BY hostname DESC NULLS LAST, updated_at DESC, id DESC",
        ("hostname", _) => "ORDER BY hostname ASC NULLS LAST, updated_at DESC, id DESC",
        ("interface_name", "desc") => {
            "ORDER BY interface_name DESC NULLS LAST, updated_at DESC, id DESC"
        }
        ("interface_name", _) => "ORDER BY interface_name ASC NULLS LAST, updated_at DESC, id DESC",
        ("status", "desc") => "ORDER BY status DESC, updated_at DESC, id DESC",
        ("status", _) => "ORDER BY status ASC, updated_at DESC, id DESC",
        ("last_seen", "desc") => "ORDER BY last_seen DESC NULLS LAST, id DESC",
        ("last_seen", _) => "ORDER BY last_seen ASC NULLS LAST, id ASC",
        ("created_at", "desc") => "ORDER BY created_at DESC, id DESC",
        ("created_at", _) => "ORDER BY created_at ASC, id ASC",
        ("updated_at", "asc") => "ORDER BY updated_at ASC, id ASC",
        _ => "ORDER BY updated_at DESC, id DESC",
    };

    let mut count_builder =
        sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT COUNT(*) FROM ip_with_details");
    push_ip_filters(&mut count_builder, &filters);
    let total: i64 = count_builder
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut data_builder = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT id, device_interface_id, device_id, device_type, device_name, interface_name, physical_type, interface_role, subnet_id, workstation_name, cabinet_position_name, room_name, cabinet_name, org_name, network_name, network_region, ip_address::TEXT as ip_address, ip_version, mac_address, hostname, status, last_seen, created_at, updated_at, position_id, workstation_id FROM ip_with_details",
    );
    push_ip_filters(&mut data_builder, &filters);
    data_builder
        .push(" ")
        .push(order_clause)
        .push(" LIMIT ")
        .push_bind(pagination.page_size as i32)
        .push(" OFFSET ")
        .push_bind(pagination.offset);
    let mappings = data_builder
        .build_query_as::<IpDetailWithNames>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    Ok(foims_common::ok_json(
        paged_response(mappings, total, &pagination),
        "server.ip.fetched",
    ))
}

/// GET /api/resources/devices/{id}/ips：获取指定设备的 IP 明细（按网卡联查、地址升序，不分页；
/// 设备不存在返回 404）。
pub async fn get_device_ips<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM devices WHERE id = $1)")
        .bind(id)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    if !exists {
        return Err(AppError::NotFound(
            msg("server.device.not_found").with("id", id),
        ));
    }

    let ips: Vec<IpDetail> = sqlx::query_as(
        r"SELECT
            m.id, m.device_interface_id, di.device_id, m.subnet_id,
            nc.network_region_id AS network_region_id,
            nc.name AS network_name,
            nr.name AS network_region,
            host(m.ip_address) as ip_address,
            m.ip_version, di.mac_address AS mac_address,
            m.status, m.last_seen, m.created_at::TIMESTAMPTZ, m.updated_at::TIMESTAMPTZ
        FROM interface_ips m
        JOIN device_interfaces di ON m.device_interface_id = di.id
        LEFT JOIN network_cidrs nc ON m.subnet_id = nc.id
        LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
        WHERE di.device_id = $1
        ORDER BY m.ip_address",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        serde_json::json!({ "items": ips }),
        "server.ip.device_list_fetched",
    ))
}

#[cfg(test)]
mod tests {
    use super::parse_position_ids;

    #[test]
    fn position_ids_严格解析且非法片段不丢弃() {
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let parsed = parse_position_ids(Some(&format!(" {first}, {second} ")))
            .unwrap_or_else(|error| panic!("合法 ID 列表应通过: {error}"));
        assert_eq!(parsed, vec![first, second]);

        let mixed = format!("{first},bad");
        let trailing = format!("{first},");
        for invalid in ["not-uuid", mixed.as_str(), trailing.as_str()] {
            assert!(
                parse_position_ids(Some(invalid)).is_err(),
                "非法值 {invalid:?} 应 400"
            );
        }
        assert!(
            parse_position_ids(None)
                .unwrap_or_else(|error| panic!("缺省参数应通过: {error}"))
                .is_empty()
        );
        assert!(
            parse_position_ids(Some("  "))
                .unwrap_or_else(|error| panic!("空白参数应通过: {error}"))
                .is_empty()
        );
    }
}
