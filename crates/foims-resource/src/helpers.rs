//! 资源域辅助：子网查询、房间/工位校验。
//!
//! 大部分函数仅供本 crate 各资源模块使用；`validate_ip_in_subnet`、
//! `validate_network_in_room` 等跨表规则同时作为公共入口供导入复用。
//! 工位 MAC/IP 异动告警见 workstation_notify 模块。

use chrono::{DateTime, Utc};
use uuid::Uuid;

use foims_common::AppError;
use foims_common::msg;
use sqlx::PgConnection;

// 查询参数解析

/// 解析可选 UUID 查询参数：缺省/空串返回 None，非法值返回 400。
///
/// 过滤参数不静默忽略非法值退化为全量列表（口径与 network.rs 一致）；
/// 各资源列表 handler 统一走此唯一定义，不再各自内联闭包。
pub(crate) fn parse_optional_uuid(
    query: &std::collections::HashMap<String, String>,
    key: &str,
) -> Result<Option<Uuid>, AppError> {
    match query.get(key) {
        Some(v) if !v.is_empty() => Uuid::parse_str(v).map(Some).map_err(|_| {
            AppError::Validation(msg("server.common.invalid_param").with("param", key))
        }),
        _ => Ok(None),
    }
}

// 名称唯一性预检

/// SQL 标识符（表名/列名）校验：仅允许字母数字与下划线。
///
/// 调用方只传入 crate 内静态字面量；此处运行时校验字符集作为
/// 防御层，保证标识符无法携带引号/空白等注入载荷后内插进 SQL。
fn validated_identifier(ident: &str) -> Result<&str, AppError> {
    if !ident.is_empty() && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Ok(ident)
    } else {
        Err(AppError::Internal(
            msg("server.error.internal").with("reason", format!("invalid SQL identifier: {ident}")),
        ))
    }
}

/// 资源名唯一性预检（crate 内各资源 CRUD 与房间同步路径共用的唯一定义）。
///
/// SQL 形态：`SELECT id FROM {table} WHERE name = $1
/// [AND {parent_col} IS NOT DISTINCT FROM $2]
/// AND ($N::uuid IS NULL OR id != $N)`。
/// - `parent_col = None` 表示名称全局唯一（如信息点）；
/// - `IS NOT DISTINCT FROM` 兼容可空父列（如机位的 cabinet_id）与
///   非空父列（工位/机柜的 room_id）两种语义；
/// - `exclude_id = None` 为创建路径，`Some(id)` 为更新路径。
///
/// 表名/列名仅接受 crate 内静态字面量，经字符集校验后内插，
/// 值一律参数绑定，无拼接注入面。
pub(crate) async fn ensure_unique_name<'e, E>(
    executor: E,
    table: &'static str,
    parent_col: Option<&'static str>,
    parent_id: Option<Uuid>,
    name: &str,
    exclude_id: Option<Uuid>,
    conflict_key: &str,
) -> Result<(), AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT id FROM ");
    builder.push(validated_identifier(table)?);
    builder.push(" WHERE name = ");
    builder.push_bind(name);
    if let Some(col) = parent_col {
        builder.push(" AND ");
        builder.push(validated_identifier(col)?);
        builder.push(" IS NOT DISTINCT FROM ");
        builder.push_bind(parent_id);
    }
    builder.push(" AND (");
    builder.push_bind(exclude_id);
    builder.push("::uuid IS NULL OR id != ");
    builder.push_bind(exclude_id);
    builder.push(")");

    let existing: Option<Uuid> = builder
        .build_query_scalar()
        .persistent(false)
        .fetch_optional(executor)
        .await?;
    if existing.is_some() {
        return Err(AppError::Conflict(msg(conflict_key)));
    }
    Ok(())
}

// 子网业务查询

pub const NETWORK_QUERY: &str = r"
    SELECT n.id, n.name, n.network_region_id, nt.name as network_region,
           n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT,
           host(n.ipv4_gateway), host(n.ipv6_gateway),
           (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
           (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
           n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
    FROM network_cidrs n
    JOIN network_regions nt ON n.network_region_id = nt.id
    WHERE n.id = $1
";

/// 按 [`NETWORK_QUERY`] 的固定列序（0..12）装配 `Network`：改 SQL 列序必须同步
/// 此处的下标；DNS 数组的 JSON 反序列化失败返回 500（数据已损坏，不是用户输入问题）。
pub fn parse_network_from_row(
    row: &sqlx::postgres::PgRow,
) -> Result<foims_models::Network, AppError> {
    use sqlx::Row;

    Ok(foims_models::Network {
        id: row.get(0),
        name: row.get(1),
        network_region_id: row.get(2),
        network_region: row.get(3),
        ipv4_cidr: row.get(4),
        ipv6_cidr: row.get(5),
        ipv4_gateway: row.get(6),
        ipv6_gateway: row.get(7),
        ipv4_dns: row
            .get::<Option<serde_json::Value>, _>(8)
            .map(|v| {
                serde_json::from_value(v).map_err(|e| {
                    AppError::Internal(msg("server.common.deserialize_failed").with("error", e))
                })
            })
            .transpose()?,
        ipv6_dns: row
            .get::<Option<serde_json::Value>, _>(9)
            .map(|v| {
                serde_json::from_value(v).map_err(|e| {
                    AppError::Internal(msg("server.common.deserialize_failed").with("error", e))
                })
            })
            .transpose()?,
        description: row.get(10),
        created_at: row.get(11),
        updated_at: row.get(12),
    })
}

/// 取网段摘要 `(网段名, 区域名, 区域ID)`：IP 创建与批量创建共用，
/// 保证返回的每条 IP 明细都带所属网段与区域名称；网段不存在返回 None。
pub(crate) async fn fetch_network_summary<'e, E>(
    executor: E,
    subnet_id: Uuid,
) -> Result<Option<(String, String, Uuid)>, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    sqlx::query_as(
        "SELECT nc.name, nr.name, nc.network_region_id FROM network_cidrs nc LEFT JOIN network_regions nr ON nc.network_region_id = nr.id WHERE nc.id = $1",
    )
    .bind(subnet_id)
    .fetch_optional(executor)
    .await
}

mod mac;
mod network;
mod power;
mod space;

pub(crate) use mac::*;
pub(crate) use network::*;
pub use network::{
    lock_device_room_for_ip_write, lock_device_rooms_for_ip_write, validate_ip_in_subnet,
    validate_ip_room_binding, validate_network_in_room,
};
pub(crate) use power::*;
pub use space::validate_workstation_layout_room;
pub(crate) use space::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 合法标识符原样返回() {
        assert_eq!(validated_identifier("users").ok(), Some("users"));
        assert_eq!(validated_identifier("net_region").ok(), Some("net_region"));
        assert_eq!(validated_identifier("Tbl_2").ok(), Some("Tbl_2"));
    }

    #[test]
    fn 网卡选择规则拒绝跨设备指定且不静默回落() {
        let requested = Uuid::new_v4();
        let default = Uuid::new_v4();
        assert_eq!(
            choose_device_interface(
                Some(requested),
                RequestedInterfaceMatch::Matched,
                Some(default)
            ),
            Some(requested)
        );
        assert_eq!(
            choose_device_interface(
                Some(requested),
                RequestedInterfaceMatch::MissingOrForeign,
                Some(default)
            ),
            None
        );
        assert_eq!(
            choose_device_interface(
                None,
                RequestedInterfaceMatch::MissingOrForeign,
                Some(default)
            ),
            Some(default)
        );
        assert_eq!(
            choose_device_interface(None, RequestedInterfaceMatch::MissingOrForeign, None),
            None
        );
    }

    #[test]
    fn 子网地址族与包含判断() {
        let v4 = SubnetIpRanges {
            ipv4_cidr: Some("10.1.0.0/24".to_string()),
            ipv6_cidr: None,
        };
        assert!(v4.contains("10.1.0.25"));
        assert!(!v4.contains("10.1.1.25"));
        assert!(!v4.contains("2001:db8::1"));

        let v6 = SubnetIpRanges {
            ipv4_cidr: None,
            ipv6_cidr: Some("2001:db8::/64".to_string()),
        };
        assert!(v6.contains("2001:db8::10"));
        assert!(!v6.contains("2001:db8:1::10"));
        assert!(!v6.contains("10.1.0.25"));

        let empty = SubnetIpRanges {
            ipv4_cidr: None,
            ipv6_cidr: None,
        };
        assert!(!empty.contains("10.1.0.25"));
    }

    #[test]
    fn 空串与非法字符拒绝防注入() {
        assert!(validated_identifier("").is_err());
        // 引号/空白/分号/连字符等注入载荷均拒绝
        assert!(validated_identifier("users; DROP").is_err());
        assert!(validated_identifier("a b").is_err());
        assert!(validated_identifier("tbl\"").is_err());
        assert!(validated_identifier("col-1").is_err());
    }
}
