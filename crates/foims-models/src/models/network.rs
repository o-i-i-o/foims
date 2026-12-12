//! 网络领域模型：网络区域与网络（双栈 CIDR）行模型、创建/更新请求，
//! 及供其他资源域内联引用的网络简要信息。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::{Validate, ValidationError};

/// 名称与 CIDR 在 validator 之前去除首尾空白，避免仅空格绕过非空长度校验，
/// 也避免同一 CIDR 因书写空白形成重复展示或重复预检。
fn deserialize_trimmed_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(value.trim().to_string())
}

fn deserialize_optional_trimmed_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    Ok(value.map(|value| value.trim().to_string()))
}

fn deserialize_nullable_trimmed_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<Option<String>> = crate::models::deserialize_some(deserializer)?;
    Ok(value.map(|inner| inner.map(|value| value.trim().to_string())))
}

fn trim_cidrs(cidrs: Vec<String>) -> Vec<String> {
    cidrs
        .into_iter()
        .map(|cidr| cidr.trim().to_string())
        .collect()
}

fn deserialize_trimmed_cidrs<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Vec<String>>::deserialize(deserializer)?;
    Ok(value.map(trim_cidrs))
}

fn deserialize_nullable_trimmed_cidrs<'de, D>(
    deserializer: D,
) -> Result<Option<Option<Vec<String>>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = crate::models::deserialize_some(deserializer)?;
    Ok(value.map(|inner| inner.map(trim_cidrs)))
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct NetworkRegion {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    #[sqlx(json)]
    pub ipv4_cidrs: Option<Vec<String>>,
    #[sqlx(json)]
    pub ipv6_cidrs: Option<Vec<String>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct NetworkRegionCreate {
    #[validate(length(
        min = 1,
        max = 20,
        message = "server.network.validation.region_name_length"
    ))]
    #[serde(deserialize_with = "deserialize_trimmed_string")]
    pub name: String,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_trimmed_cidrs")]
    pub ipv4_cidrs: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_trimmed_cidrs")]
    pub ipv6_cidrs: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct NetworkRegionUpdate {
    #[serde(default, deserialize_with = "deserialize_optional_trimmed_string")]
    #[validate(length(
        min = 1,
        max = 20,
        message = "server.network.validation.region_name_length"
    ))]
    pub name: Option<String>,
    /// 双层 Option：缺省保留原描述、null 清空、字符串设置新值。
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
    /// 双层 Option：缺省保留原列表、null 置 NULL、数组（含空数组）整体替换。
    #[serde(default, deserialize_with = "deserialize_nullable_trimmed_cidrs")]
    pub ipv4_cidrs: Option<Option<Vec<String>>>,
    #[serde(default, deserialize_with = "deserialize_nullable_trimmed_cidrs")]
    pub ipv6_cidrs: Option<Option<Vec<String>>>,
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct Network {
    pub id: Uuid,
    pub name: String,
    pub network_region_id: Uuid,
    pub network_region: String,
    pub ipv4_cidr: Option<String>,
    pub ipv6_cidr: Option<String>,
    pub ipv4_gateway: Option<String>,
    pub ipv6_gateway: Option<String>,
    #[sqlx(json)]
    pub ipv4_dns: Option<Vec<String>>,
    #[sqlx(json)]
    pub ipv6_dns: Option<Vec<String>>,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct NetworkInfo {
    pub id: Uuid,
    pub name: String,
    pub network_region: String,
    pub network_region_id: Uuid,
    pub ipv4_cidr: Option<String>,
    pub ipv6_cidr: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
#[validate(schema(function = "validate_network_create"))]
pub struct NetworkCreate {
    #[serde(deserialize_with = "deserialize_trimmed_string")]
    #[validate(length(min = 1, max = 50, message = "server.network.validation.name_length"))]
    pub name: String,
    pub network_region_id: Uuid,
    #[serde(default, deserialize_with = "deserialize_optional_trimmed_string")]
    pub ipv4_cidr: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_trimmed_string")]
    pub ipv6_cidr: Option<String>,
    pub ipv4_gateway: Option<String>,
    pub ipv6_gateway: Option<String>,
    #[validate(custom(
        function = "crate::models::validate_dns_count",
        message = "server.network.validation.dns_count"
    ))]
    #[validate(custom(
        function = "crate::models::validate_ipv4_dns_entries",
        message = "server.network.validation.dns_invalid"
    ))]
    pub ipv4_dns: Option<Vec<String>>,
    #[validate(custom(
        function = "crate::models::validate_dns_count",
        message = "server.network.validation.dns_count"
    ))]
    #[validate(custom(
        function = "crate::models::validate_ipv6_dns_entries",
        message = "server.network.validation.dns_invalid"
    ))]
    pub ipv6_dns: Option<Vec<String>>,
    #[validate(length(max = 255, message = "server.common.validation.description_length"))]
    pub description: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
#[validate(schema(function = "validate_network_update"))]
pub struct NetworkUpdate {
    #[serde(default, deserialize_with = "deserialize_optional_trimmed_string")]
    #[validate(length(min = 1, max = 50, message = "server.network.validation.name_length"))]
    pub name: Option<String>,
    pub network_region_id: Option<Uuid>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（SET NULL）、值设置新值；
    /// 新值在格式校验前 trim。
    #[serde(default, deserialize_with = "deserialize_nullable_trimmed_string")]
    pub ipv4_cidr: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_nullable_trimmed_string")]
    pub ipv6_cidr: Option<Option<String>>,
    /// 双层 Option：null 清空网关
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub ipv4_gateway: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    pub ipv6_gateway: Option<Option<String>>,
    /// 双层 Option：缺省保留原 DNS 列表、null 置 NULL、数组（含空数组）整体替换。
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_dns_count",
        message = "server.network.validation.dns_count"
    ))]
    #[validate(custom(
        function = "crate::models::validate_ipv4_dns_entries",
        message = "server.network.validation.dns_invalid"
    ))]
    pub ipv4_dns: Option<Option<Vec<String>>>,
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_dns_count",
        message = "server.network.validation.dns_count"
    ))]
    #[validate(custom(
        function = "crate::models::validate_ipv6_dns_entries",
        message = "server.network.validation.dns_invalid"
    ))]
    pub ipv6_dns: Option<Option<Vec<String>>>,
    /// 双层 Option：缺省保留原描述、null 清空、字符串设置新值。
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_description_opt",
        message = "server.common.validation.description_length"
    ))]
    pub description: Option<Option<String>>,
}

/// CIDR 与网关校验（复用 foims-common 的 net 辅助，与 handler 同口径）：
/// None 视为未填写放行，Some 则要求格式合法且族别与字段一致——`ipv4_*`
/// 不接受 v6 值，`ipv6_*` 不接受 v4 值。
///
/// 创建、更新请求和 resource 层的最终状态校验共用此定义；返回的
/// `ValidationError.message` 是可直接转为 `AppError` 的现有消息 key。
pub fn validate_cidr_fields(
    ipv4_cidr: Option<&str>,
    ipv6_cidr: Option<&str>,
    ipv4_gateway: Option<&str>,
    ipv6_gateway: Option<&str>,
) -> Result<(), ValidationError> {
    let check_cidr = |v: Option<&str>, want: &str| -> Result<(), ValidationError> {
        match v {
            Some(cidr)
                if foims_common::net::validate_cidr(cidr)
                    && foims_common::net::get_cidr_type(cidr) == Some(want) =>
            {
                Ok(())
            }
            Some(_) => Err(ValidationError::new(
                "server.network.validation.cidr_format",
            )),
            None => Ok(()),
        }
    };
    let check_ip = |v: Option<&str>, is_v4: bool| -> Result<(), ValidationError> {
        match v.map(|ip| ip.parse::<std::net::IpAddr>()) {
            Some(Ok(addr)) if addr.is_ipv4() == is_v4 => Ok(()),
            Some(_) => Err(ValidationError::new(
                "server.network.validation.gateway_format",
            )),
            None => Ok(()),
        }
    };
    check_cidr(ipv4_cidr, "ipv4")?;
    check_cidr(ipv6_cidr, "ipv6")?;
    check_ip(ipv4_gateway, true)?;
    check_ip(ipv6_gateway, false)?;
    Ok(())
}

fn validate_network_create(req: &NetworkCreate) -> Result<(), ValidationError> {
    validate_cidr_fields(
        req.ipv4_cidr.as_deref(),
        req.ipv6_cidr.as_deref(),
        req.ipv4_gateway.as_deref(),
        req.ipv6_gateway.as_deref(),
    )
}

fn validate_network_update(req: &NetworkUpdate) -> Result<(), ValidationError> {
    // 双层 Option：仅对 Some(Some(v)) 的显式新值校验
    fn inner(v: &Option<Option<String>>) -> Option<&str> {
        v.as_ref().and_then(|i| i.as_deref())
    }
    validate_cidr_fields(
        inner(&req.ipv4_cidr),
        inner(&req.ipv6_cidr),
        inner(&req.ipv4_gateway),
        inner(&req.ipv6_gateway),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::Validate;

    #[test]
    fn test_region_create_valid() -> Result<(), serde_json::Error> {
        let req: NetworkRegionCreate = serde_json::from_value(serde_json::json!({
            "name": "办公区",
            "description": "一楼办公子网",
            "ipv4_cidrs": ["10.0.0.0/8"],
            "ipv6_cidrs": ["2001:db8::/32"]
        }))?;
        assert!(req.validate().is_ok());
        assert_eq!(
            req.ipv4_cidrs.as_deref(),
            Some(&["10.0.0.0/8".to_string()][..])
        );
        Ok(())
    }

    #[test]
    fn test_region_create_name_length() -> Result<(), serde_json::Error> {
        // 区域名长度限制 1~20
        let empty: NetworkRegionCreate = serde_json::from_value(serde_json::json!({
            "name": "",
            "ipv4_cidrs": null,
            "ipv6_cidrs": null
        }))?;
        let Err(errors) = empty.validate() else {
            panic!("空区域名应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));

        let long: NetworkRegionCreate = serde_json::from_value(serde_json::json!({
            "name": "区".repeat(21),
            "ipv4_cidrs": null,
            "ipv6_cidrs": null
        }))?;
        assert!(long.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_region_create_description_too_long() -> Result<(), serde_json::Error> {
        let req: NetworkRegionCreate = serde_json::from_value(serde_json::json!({
            "name": "办公区",
            "description": "长".repeat(256),
            "ipv4_cidrs": null,
            "ipv6_cidrs": null
        }))?;
        let Err(errors) = req.validate() else {
            panic!("超长描述应被拒绝");
        };
        assert!(errors.errors().contains_key("description"));
        Ok(())
    }

    #[test]
    fn test_region_update_valid_with_none() -> Result<(), serde_json::Error> {
        // 全字段缺省的更新请求应通过校验
        let req: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert!(req.validate().is_ok());
        assert_eq!(req.name, None);
        Ok(())
    }

    #[test]
    fn test_region_update_invalid_name() -> Result<(), serde_json::Error> {
        let req: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({
            "name": "x".repeat(51)
        }))?;
        let Err(errors) = req.validate() else {
            panic!("超长名称应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        Ok(())
    }

    #[test]
    fn test_network_create_valid_with_dns() -> Result<(), serde_json::Error> {
        let req: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "办公网",
            "network_region_id": Uuid::new_v4(),
            "ipv4_cidr": "10.1.0.0/24",
            "ipv4_gateway": "10.1.0.254",
            "ipv4_dns": ["223.5.5.5", "223.6.6.6"],
            "ipv6_dns": ["2400:3200::9", "2400:3200:baba::9"],
            "description": null
        }))?;
        assert!(req.validate().is_ok());
        assert_eq!(
            req.ipv4_dns.as_deref(),
            Some(&["223.5.5.5".to_string(), "223.6.6.6".to_string()][..])
        );
        Ok(())
    }

    #[test]
    fn test_network_create_dns_count_exceeded() -> Result<(), serde_json::Error> {
        // 超过 5 个 DNS 应被拒绝（IPv4 分支）
        let dns_list: Vec<String> = (0..6).map(|i| format!("8.8.8.{i}")).collect();
        let req: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "办公网",
            "network_region_id": Uuid::new_v4(),
            "ipv4_dns": dns_list
        }))?;
        let Err(errors) = req.validate() else {
            panic!("6 个 IPv4 DNS 应被拒绝");
        };
        assert!(errors.errors().contains_key("ipv4_dns"));
        Ok(())
    }

    #[test]
    fn test_network_create_ipv6_dns_count_exceeded() -> Result<(), serde_json::Error> {
        // 超过 5 个 IPv6 DNS 同样拒绝
        let dns_list: Vec<String> = (0..6).map(|i| format!("2400:3200::{i}")).collect();
        let req: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "办公网",
            "network_region_id": Uuid::new_v4(),
            "ipv6_dns": dns_list
        }))?;
        let Err(errors) = req.validate() else {
            panic!("6 个 IPv6 DNS 应被拒绝");
        };
        assert!(errors.errors().contains_key("ipv6_dns"));
        Ok(())
    }

    #[test]
    fn test_network_create_dns_at_boundary_allowed() -> Result<(), serde_json::Error> {
        // 恰好 5 个 DNS 合法
        let dns_list: Vec<String> = (0..5).map(|i| format!("8.8.4.{i}")).collect();
        let req: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "办公网",
            "network_region_id": Uuid::new_v4(),
            "ipv4_dns": dns_list
        }))?;
        assert!(req.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_network_create_ipv4_dns_entry_invalid() -> Result<(), serde_json::Error> {
        // IPv4 DNS 列表含非法条目（非 IPv4 地址，含 IPv6 混入）应被拒绝
        for bad in ["not-an-ip", "256.1.1.1", "2400:3200::9", ""] {
            let req: NetworkCreate = serde_json::from_value(serde_json::json!({
                "name": "办公网",
                "network_region_id": Uuid::new_v4(),
                "ipv4_dns": ["223.5.5.5", bad]
            }))?;
            let Err(errors) = req.validate() else {
                panic!("IPv4 DNS 条目 {bad:?} 应被拒绝");
            };
            assert!(errors.errors().contains_key("ipv4_dns"), "条目 {bad:?}");
        }
        Ok(())
    }

    #[test]
    fn test_network_create_ipv6_dns_entry_invalid() -> Result<(), serde_json::Error> {
        // IPv6 DNS 列表含非法条目（非 IPv6 地址，含 IPv4 混入）应被拒绝
        for bad in ["not-an-ip", "2001:db8:::1", "223.5.5.5", ""] {
            let req: NetworkCreate = serde_json::from_value(serde_json::json!({
                "name": "办公网",
                "network_region_id": Uuid::new_v4(),
                "ipv6_dns": ["2400:3200::9", bad]
            }))?;
            let Err(errors) = req.validate() else {
                panic!("IPv6 DNS 条目 {bad:?} 应被拒绝");
            };
            assert!(errors.errors().contains_key("ipv6_dns"), "条目 {bad:?}");
        }
        Ok(())
    }

    #[test]
    fn test_network_update_dns_entry_invalid() -> Result<(), serde_json::Error> {
        // 更新路径同样逐条校验 DNS 格式
        let req: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "ipv4_dns": ["1.1.1.1", "abc"],
            "ipv6_dns": ["2400:3200::9", "1.1.1.1"]
        }))?;
        let Err(errors) = req.validate() else {
            panic!("非法 DNS 更新应被拒绝");
        };
        assert!(errors.errors().contains_key("ipv4_dns"));
        assert!(errors.errors().contains_key("ipv6_dns"));
        Ok(())
    }

    #[test]
    fn test_network_create_name_length() -> Result<(), serde_json::Error> {
        let req: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "",
            "network_region_id": Uuid::new_v4()
        }))?;
        let Err(errors) = req.validate() else {
            panic!("空名称应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        Ok(())
    }

    #[test]
    fn test_network_update_valid() -> Result<(), serde_json::Error> {
        let req: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "name": "新名称",
            "ipv4_dns": ["1.1.1.1"]
        }))?;
        assert!(req.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_network_update_cidr_gateway_three_states() -> Result<(), serde_json::Error> {
        // ipv4_cidr / ipv4_gateway 双层 Option：缺失不修改、null 清空、值设置新值
        let missing: NetworkUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert_eq!(missing.ipv4_cidr, None);
        assert_eq!(missing.ipv4_gateway, None);

        let cleared: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "ipv4_cidr": null,
            "ipv4_gateway": null
        }))?;
        assert_eq!(cleared.ipv4_cidr, Some(None));
        assert_eq!(cleared.ipv4_gateway, Some(None));
        assert!(cleared.validate().is_ok());

        let set: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "ipv4_cidr": "10.2.0.0/24",
            "ipv4_gateway": "10.2.0.254"
        }))?;
        assert_eq!(set.ipv4_cidr, Some(Some("10.2.0.0/24".to_string())));
        assert_eq!(set.ipv4_gateway, Some(Some("10.2.0.254".to_string())));
        assert!(set.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_network_update_description_dns_three_states() -> Result<(), serde_json::Error> {
        let missing: NetworkUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert_eq!(missing.description, None);
        assert_eq!(missing.ipv4_dns, None);
        assert_eq!(missing.ipv6_dns, None);

        let cleared: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "description": null,
            "ipv4_dns": null,
            "ipv6_dns": []
        }))?;
        assert_eq!(cleared.description, Some(None));
        assert_eq!(cleared.ipv4_dns, Some(None));
        assert_eq!(cleared.ipv6_dns, Some(Some(Vec::new())));
        assert!(cleared.validate().is_ok());

        let set: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "description": "新描述",
            "ipv4_dns": ["1.1.1.1"],
            "ipv6_dns": ["2400:3200::9"]
        }))?;
        assert_eq!(set.description, Some(Some("新描述".to_string())));
        assert_eq!(set.ipv4_dns, Some(Some(vec!["1.1.1.1".to_string()])));
        assert!(set.validate().is_ok());

        let too_long: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "description": "D".repeat(256)
        }))?;
        assert!(too_long.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_region_update_description_cidrs_three_states() -> Result<(), serde_json::Error> {
        let missing: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert_eq!(missing.description, None);
        assert_eq!(missing.ipv4_cidrs, None);
        assert_eq!(missing.ipv6_cidrs, None);

        let cleared: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({
            "description": null,
            "ipv4_cidrs": null,
            "ipv6_cidrs": []
        }))?;
        assert_eq!(cleared.description, Some(None));
        assert_eq!(cleared.ipv4_cidrs, Some(None));
        assert_eq!(cleared.ipv6_cidrs, Some(Some(Vec::new())));
        assert!(cleared.validate().is_ok());

        let set: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({
            "description": "新描述",
            "ipv4_cidrs": [" 10.0.0.0/8 "],
            "ipv6_cidrs": ["2001:db8::/32"]
        }))?;
        assert_eq!(set.description, Some(Some("新描述".to_string())));
        assert_eq!(set.ipv4_cidrs, Some(Some(vec!["10.0.0.0/8".to_string()])));
        assert!(set.validate().is_ok());

        let too_long: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({
            "description": "D".repeat(256)
        }))?;
        assert!(too_long.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_network_update_invalid() -> Result<(), serde_json::Error> {
        // 超长名称 + 超量 DNS 应同时报两个字段错误
        let dns_list: Vec<String> = (0..6).map(|i| format!("8.8.8.{i}")).collect();
        let req: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "name": "n".repeat(51),
            "ipv4_dns": dns_list
        }))?;
        let Err(errors) = req.validate() else {
            panic!("非法更新请求应被拒绝");
        };
        assert!(errors.errors().contains_key("name"));
        assert!(errors.errors().contains_key("ipv4_dns"));
        Ok(())
    }

    #[test]
    fn test_network_names_and_cidrs_trimmed_before_validation() -> Result<(), serde_json::Error> {
        let create: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "  办公网  ",
            "network_region_id": Uuid::new_v4(),
            "ipv4_cidr": " 10.1.0.0/24 ",
            "ipv6_cidr": " 2001:db8::/32 "
        }))?;
        assert_eq!(create.name, "办公网");
        assert_eq!(create.ipv4_cidr.as_deref(), Some("10.1.0.0/24"));
        assert_eq!(create.ipv6_cidr.as_deref(), Some("2001:db8::/32"));
        assert!(create.validate().is_ok());

        let update: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "name": "  新名称  ",
            "ipv4_cidr": " 10.2.0.0/24 "
        }))?;
        assert_eq!(update.name.as_deref(), Some("新名称"));
        assert_eq!(update.ipv4_cidr, Some(Some("10.2.0.0/24".to_string())));
        assert!(update.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_network_region_name_and_cidrs_trimmed() -> Result<(), serde_json::Error> {
        let create: NetworkRegionCreate = serde_json::from_value(serde_json::json!({
            "name": "  办公区  ",
            "ipv4_cidrs": [" 10.0.0.0/8 "],
            "ipv6_cidrs": [" 2001:db8::/32 "]
        }))?;
        assert_eq!(create.name, "办公区");
        assert_eq!(
            create.ipv4_cidrs.as_deref(),
            Some(&["10.0.0.0/8".to_string()][..])
        );
        assert_eq!(
            create.ipv6_cidrs.as_deref(),
            Some(&["2001:db8::/32".to_string()][..])
        );
        assert!(create.validate().is_ok());

        let update: NetworkRegionUpdate = serde_json::from_value(serde_json::json!({
            "name": " 新区域 ",
            "ipv4_cidrs": ["10.0.0.0/8"]
        }))?;
        assert_eq!(update.name.as_deref(), Some("新区域"));
        Ok(())
    }

    #[test]
    fn test_network_cidr_family_mismatch_rejected() {
        let v4_field: NetworkCreate = serde_json::from_value(serde_json::json!({
            "name": "办公网",
            "network_region_id": Uuid::new_v4(),
            "ipv4_cidr": "2001:db8::/32"
        }))
        .unwrap_or_else(|error| panic!("反序列化失败: {error}"));
        assert!(v4_field.validate().is_err());

        let v6_field: NetworkUpdate = serde_json::from_value(serde_json::json!({
            "ipv6_cidr": "10.0.0.0/8"
        }))
        .unwrap_or_else(|error| panic!("反序列化失败: {error}"));
        assert!(v6_field.validate().is_err());
    }

    #[test]
    fn test_network_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
        let network = Network {
            id: Uuid::new_v4(),
            name: "办公网".to_string(),
            network_region_id: Uuid::new_v4(),
            network_region: "办公区".to_string(),
            ipv4_cidr: Some("10.1.0.0/24".to_string()),
            ipv6_cidr: None,
            ipv4_gateway: Some("10.1.0.254".to_string()),
            ipv6_gateway: None,
            ipv4_dns: Some(vec!["223.5.5.5".to_string()]),
            ipv6_dns: None,
            description: Some("描述".to_string()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&network)?;
        let back: Network = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn test_network_region_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
        let region = NetworkRegion {
            id: Uuid::new_v4(),
            name: "办公区".to_string(),
            description: None,
            ipv4_cidrs: Some(vec!["10.0.0.0/8".to_string()]),
            ipv6_cidrs: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&region)?;
        let back: NetworkRegion = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn test_network_info_serde_roundtrip() -> Result<(), serde_json::Error> {
        let info = NetworkInfo {
            id: Uuid::new_v4(),
            name: "办公网".to_string(),
            network_region: "办公区".to_string(),
            network_region_id: Uuid::new_v4(),
            ipv4_cidr: Some("10.1.0.0/24".to_string()),
            ipv6_cidr: None,
        };
        let first = serde_json::to_value(&info)?;
        let back: NetworkInfo = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }
}
