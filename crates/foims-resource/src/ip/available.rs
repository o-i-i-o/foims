//! 网段可用地址枚举与可用列表接口。

use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;

use foims_common::{AppError, DbProvider, log_warn, msg};
use uuid::Uuid;

/// 枚举 CIDR 内的可用地址（剔除网络/广播地址、网关与已占用项；缺省上限 IPv4 1000、IPv6 100，
/// 非法 CIDR 记日志后返回空）。
pub fn find_available_ips_in_cidr(
    cidr_str: &str,
    gateway: Option<&String>,
    used_ips: &std::collections::HashSet<String>,
    max_count: Option<usize>,
) -> Vec<String> {
    let Ok(network_cidr) = ipnetwork::IpNetwork::from_str(cidr_str) else {
        log_warn!("log.ip.invalid_cidr", cidr = cidr_str);
        return Vec::new();
    };

    let is_v6 = matches!(network_cidr, ipnetwork::IpNetwork::V6(_));
    let effective_max = match (max_count, is_v6) {
        (Some(max), _) => max,
        (None, true) => 100,
        (None, false) => 1000,
    };
    // max_count=Some(0) 语义为不需要任何地址：此前循环先压入再判长度，
    // 仍会返回 1 个地址（security-review 第六节）
    if effective_max == 0 {
        return Vec::new();
    }

    let network_addr = network_cidr.network();
    let broadcast_addr = match network_cidr {
        ipnetwork::IpNetwork::V4(v4) => Some(v4.broadcast().to_string()),
        ipnetwork::IpNetwork::V6(_) => None,
    };

    let mut available = Vec::new();
    for ip in &network_cidr {
        let ip_str = ip.to_string();
        if used_ips.contains(&ip_str) {
            continue;
        }
        if gateway.is_some_and(|g| g == &ip_str) {
            continue;
        }
        if ip.to_string() == network_addr.to_string() {
            continue;
        }
        if broadcast_addr.as_ref() == Some(&ip_str) {
            continue;
        }
        available.push(ip_str);
        if available.len() >= effective_max {
            break;
        }
    }
    available
}

/// GET /api/resources/ip/available/{subnet_id}：获取网段内可用 IP（/// IPv4/IPv6 各取前 256 个，排除已登记地址、网关与网络/广播地址；网段不存在 404）。
pub async fn get_available_ips<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(subnet_id): Path<Uuid>,
) -> Result<Response, AppError> {
    let network = sqlx::query(crate::helpers::NETWORK_QUERY)
        .bind(subnet_id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.network.not_found")))
        .and_then(|row| crate::helpers::parse_network_from_row(&row))?;

    let used_ips: Vec<String> =
        sqlx::query_scalar("SELECT host(ip_address) FROM interface_ips WHERE subnet_id = $1")
            .bind(subnet_id)
            .fetch_all(&state.pool()?.get_conn())
            .await?;

    let used_set: std::collections::HashSet<String> = used_ips.into_iter().collect();

    let mut available_ips = Vec::new();

    if let Some(ipv4_cidr) = &network.ipv4_cidr {
        available_ips.extend(find_available_ips_in_cidr(
            ipv4_cidr,
            network.ipv4_gateway.as_ref(),
            &used_set,
            Some(256),
        ));
    }

    if let Some(ipv6_cidr) = &network.ipv6_cidr {
        available_ips.extend(find_available_ips_in_cidr(
            ipv6_cidr,
            network.ipv6_gateway.as_ref(),
            &used_set,
            Some(256),
        ));
    }

    Ok(foims_common::ok_json(
        serde_json::json!({
            "subnet_id": subnet_id,
            "network_name": network.name,
            "network_region": network.network_region,
            // 仅表示本次截断后实际返回的条数，不是 CIDR 内真实可用总量。
            "returned_count": available_ips.len(),
            "available_ips": available_ips
        }),
        "server.ip.available_fetched",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_find_available_invalid_cidr_returns_empty() {
        for bad in ["not-a-cidr", "192.168.1.1", "", "10.0.0.0/33", "::/129"] {
            let result = find_available_ips_in_cidr(bad, None, &HashSet::new(), None);
            assert!(result.is_empty(), "非法 CIDR {bad:?} 应返回空列表");
        }
    }

    #[test]
    fn test_find_available_ipv4_excludes_network_and_broadcast() {
        let available = find_available_ips_in_cidr("192.168.1.0/24", None, &HashSet::new(), None);
        assert_eq!(available.len(), 254, "/24 应有 254 个可用地址");
        assert_eq!(available.first().map(String::as_str), Some("192.168.1.1"));
        assert_eq!(available.last().map(String::as_str), Some("192.168.1.254"));
        assert!(
            !available.contains(&"192.168.1.0".to_string()),
            "网络地址应被排除"
        );
        assert!(
            !available.contains(&"192.168.1.255".to_string()),
            "广播地址应被排除"
        );
    }

    #[test]
    fn test_find_available_excludes_used_and_gateway() {
        let mut used = HashSet::new();
        used.insert("10.0.0.1".to_string());
        let gateway = "10.0.0.2".to_string();
        let available = find_available_ips_in_cidr("10.0.0.0/24", Some(&gateway), &used, None);
        // 已占用与网关均应被跳过，首个可用为 .3
        assert!(
            !available.contains(&"10.0.0.1".to_string()),
            "已占用 IP 应被排除"
        );
        assert!(
            !available.contains(&"10.0.0.2".to_string()),
            "网关 IP 应被排除"
        );
        assert_eq!(available.first().map(String::as_str), Some("10.0.0.3"));
        assert_eq!(available.len(), 252, "254 - 1(占用) - 1(网关) = 252");
    }

    #[test]
    fn test_find_available_respects_max_count() {
        let available = find_available_ips_in_cidr("10.0.0.0/24", None, &HashSet::new(), Some(3));
        assert_eq!(available.len(), 3);
        assert_eq!(
            available,
            vec![
                "10.0.0.1".to_string(),
                "10.0.0.2".to_string(),
                "10.0.0.3".to_string()
            ]
        );
    }

    #[test]
    fn test_find_available_ipv4_default_cap_1000() {
        // 未指定上限时 IPv4 默认最多 1000 个：/22 覆盖验证
        let available = find_available_ips_in_cidr("10.1.0.0/22", None, &HashSet::new(), None);
        assert_eq!(available.len(), 1000, "IPv4 默认上限应为 1000");
    }

    #[test]
    fn test_find_available_ipv6_no_broadcast_and_default_cap_100() {
        // IPv6 无广播地址概念，仅排除网络地址；默认上限 100
        let available = find_available_ips_in_cidr("2001:db8::/64", None, &HashSet::new(), None);
        assert_eq!(available.len(), 100, "IPv6 默认上限应为 100");
        assert_eq!(available.first().map(String::as_str), Some("2001:db8::1"));
        assert!(
            !available.contains(&"2001:db8::".to_string()),
            "网络地址应被排除"
        );
    }

    #[test]
    fn test_find_available_ipv6_excludes_used_and_gateway() {
        let mut used = HashSet::new();
        used.insert("2001:db8::1".to_string());
        let gateway = "2001:db8::2".to_string();
        let available = find_available_ips_in_cidr("2001:db8::/64", Some(&gateway), &used, Some(5));
        assert_eq!(
            available,
            vec![
                "2001:db8::3".to_string(),
                "2001:db8::4".to_string(),
                "2001:db8::5".to_string(),
                "2001:db8::6".to_string(),
                "2001:db8::7".to_string(),
            ]
        );
    }

    #[test]
    fn test_find_available_prefix_boundaries() {
        let empty = HashSet::new();
        // /32：唯一地址既是网络地址也是广播地址，无可用 IP
        assert!(
            find_available_ips_in_cidr("192.168.7.5/32", None, &empty, None).is_empty(),
            "/32 应无可用地址"
        );
        // /31：仅有的两个地址分别为网络/广播地址，无可用 IP
        assert!(
            find_available_ips_in_cidr("192.168.7.0/31", None, &empty, None).is_empty(),
            "/31 应无可用地址"
        );
        // /30：中间两个主机地址可用
        let slash30 = find_available_ips_in_cidr("192.168.7.0/30", None, &empty, None);
        assert_eq!(slash30.len(), 2, "/30 应有 2 个可用地址");
        assert!(slash30.contains(&"192.168.7.1".to_string()));
        assert!(slash30.contains(&"192.168.7.2".to_string()));
        // /0 前缀下应受默认 1000 上限约束（不遍历全部地址）
        let slash0 = find_available_ips_in_cidr("0.0.0.0/0", None, &empty, None);
        assert_eq!(slash0.len(), 1000, "/0 受默认上限约束");
        assert_eq!(slash0.first().map(String::as_str), Some("0.0.0.1"));
    }

    #[test]
    fn test_find_available_full_subnet_returns_empty() {
        let mut used: HashSet<String> = HashSet::new();
        for i in 1..=2 {
            used.insert(format!("192.168.9.{i}"));
        }
        let available = find_available_ips_in_cidr("192.168.9.0/30", None, &used, None);
        assert!(available.is_empty(), "全部占用后应无可用地址");
    }
}
