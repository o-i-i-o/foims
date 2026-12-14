//! CIDR 合法性、包含关系、网关校验与地址族推导。

use std::str::FromStr;

use crate::{AppError, msg};

// CIDR 验证

/// 验证 CIDR 格式是否合法（与 PostgreSQL CIDR 类型语义一致）
/// ipnetwork 解析时原样保留地址与掩码、不校验也不改写主机位，
/// 而 PostgreSQL CIDR 要求主机位全为 0，因此需额外比较 ip() 与 network()
#[must_use]
pub fn validate_cidr(cidr: &str) -> bool {
    match ipnetwork::IpNetwork::from_str(cidr) {
        Ok(ipnetwork::IpNetwork::V4(net)) => net.ip() == net.network(),
        Ok(ipnetwork::IpNetwork::V6(net)) => net.ip() == net.network(),
        Err(_) => false,
    }
}

/// CIDR 的地址族标识（"ipv4"/"ipv6"，与网关校验 family 参数同口径）；非法输入返回 None。
#[must_use]
pub fn get_cidr_type(cidr: &str) -> Option<&'static str> {
    match ipnetwork::IpNetwork::from_str(cidr) {
        Ok(ipnetwork::IpNetwork::V4(_)) => Some("ipv4"),
        Ok(ipnetwork::IpNetwork::V6(_)) => Some("ipv6"),
        Err(_) => None,
    }
}

/// 检查子网 CIDR 是否属于父网 CIDR（对齐 PostgreSQL `subnet <<= supernet`：
/// 包含或相等——子网前缀不短于父网且网络地址落在父网内，相同前缀视为属于）。
#[must_use]
pub fn cidr_contains_subnet(subnet: &str, supernet: &str) -> bool {
    let subnet_net = ipnetwork::IpNetwork::from_str(subnet);
    let supernet_net = ipnetwork::IpNetwork::from_str(supernet);

    match (subnet_net, supernet_net) {
        (Ok(subnet), Ok(supernet)) => {
            match (subnet, supernet) {
                (ipnetwork::IpNetwork::V4(sub), ipnetwork::IpNetwork::V4(super_net)) => {
                    sub.prefix() >= super_net.prefix() && super_net.contains(sub.network())
                }
                (ipnetwork::IpNetwork::V6(sub), ipnetwork::IpNetwork::V6(super_net)) => {
                    sub.prefix() >= super_net.prefix() && super_net.contains(sub.network())
                }
                _ => false, // IPv4 和 IPv6 不能互相包含
            }
        }
        _ => false,
    }
}

/// 检查网段 CIDR 是否属于区域 CIDR 列表中的任一 CIDR；区域未配置 CIDR 时视为不限制。
#[must_use]
pub fn cidr_belongs_to_region(cidr: &str, region_cidrs: &[String]) -> bool {
    if region_cidrs.is_empty() {
        return true; // 如果区域没有定义 CIDR，则不限制
    }

    region_cidrs
        .iter()
        .any(|region_cidr| cidr_contains_subnet(cidr, region_cidr))
}

/// 校验网关地址：格式合法、地址族一致（family 为 "ipv4"/"ipv6"），
/// 且必须落在同族 CIDR 网段范围内（与 PostgreSQL `inet <<= cidr` 语义一致）。
///
/// - 网关未提供（None 或空白）直接通过；
/// - 网关必须能解析为与 family 一致的 IP 地址（容忍 PostgreSQL INET
///   文本表示自带的 "/32"、"/128" 掩码后缀）；
/// - 必须提供同族 CIDR（创建时来自请求，更新时可为库中现值）。
pub fn validate_gateway_in_cidr(
    gateway: Option<&str>,
    cidr: Option<&str>,
    family: &str,
) -> Result<(), AppError> {
    let validation_error = |key: String| AppError::Validation(msg(key));

    let Some(gateway) = gateway.map(str::trim).filter(|g| !g.is_empty()) else {
        return Ok(());
    };
    let gateway = gateway.split('/').next().unwrap_or_default();

    let parsed: std::net::IpAddr = gateway
        .parse()
        .map_err(|_| validation_error(format!("server.network.{family}_gateway_invalid")))?;
    let family_ok = match parsed {
        std::net::IpAddr::V4(_) => family == "ipv4",
        std::net::IpAddr::V6(_) => family == "ipv6",
    };
    if !family_ok {
        return Err(validation_error(format!(
            "server.network.{family}_gateway_invalid"
        )));
    }

    let Some(cidr) = cidr.map(str::trim).filter(|c| !c.is_empty()) else {
        return Err(validation_error(format!(
            "server.network.{family}_gateway_requires_cidr"
        )));
    };

    let network = ipnetwork::IpNetwork::from_str(cidr)
        .map_err(|_| validation_error(format!("server.network.{family}_cidr_invalid")))?;
    if !network.contains(parsed) {
        return Err(validation_error(format!(
            "server.network.{family}_gateway_not_in_cidr"
        )));
    }

    Ok(())
}

// IP/CIDR 纯函数工具
//
// 供 foims-resource（IP 资源域）与 foims-data-management（导入导出校验）
// 共用，避免各 crate 手写掩码比较与地址族推导。

/// 解析 inet 值（可选 /nn 后缀，按 PG 语义忽略掩码只取地址）。
#[must_use]
pub fn parse_inet(value: &str) -> Option<std::net::IpAddr> {
    let addr = value.split('/').next()?;
    addr.parse::<std::net::IpAddr>().ok()
}

/// 解析 cidr 值，返回 (网络地址, 前缀长度)。
#[must_use]
pub fn parse_cidr(value: &str) -> Option<(std::net::IpAddr, u8)> {
    let (addr, prefix) = value.split_once('/')?;
    let addr: std::net::IpAddr = addr.parse().ok()?;
    let prefix: u8 = prefix.parse().ok()?;
    let max = match addr {
        std::net::IpAddr::V4(_) => 32,
        std::net::IpAddr::V6(_) => 128,
    };
    if prefix > max {
        return None;
    }
    Some((addr, prefix))
}

/// 地址是否属于子网（含网络地址与广播地址）。
#[must_use]
pub fn ip_in_cidr(ip: std::net::IpAddr, cidr_addr: std::net::IpAddr, prefix: u8) -> bool {
    match (ip, cidr_addr) {
        (std::net::IpAddr::V4(ip), std::net::IpAddr::V4(net)) => {
            if prefix > 32 {
                return false;
            }
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(ip) & mask) == (u32::from(net) & mask)
        }
        (std::net::IpAddr::V6(ip), std::net::IpAddr::V6(net)) => {
            if prefix > 128 {
                return false;
            }
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(ip) & mask) == (u128::from(net) & mask)
        }
        _ => false,
    }
}

/// 由地址自动推导 IP 版本号（interface_ips.ip_version 列 4/6；非法地址返回校验错误）
pub fn detect_ip_version(ip: &str) -> Result<i16, AppError> {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(_)) => Ok(6),
        Ok(std::net::IpAddr::V4(_)) => Ok(4),
        Err(e) => Err(AppError::Validation(
            msg("server.ip.invalid_ip").with("ip", ip).with("error", e),
        )),
    }
}
