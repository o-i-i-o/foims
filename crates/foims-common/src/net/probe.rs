//! 主动探测目标的 DNS 解析与 SSRF 约束。

use crate::{AppError, msg};

/// 探测目标地址 SSRF 约束（SNMP 探测、ping、TCP 端口等主动外发场景共用单一口径）：
/// - 组播、链路本地（含云元数据端点 169.254.0.0/16）直接拒绝；
/// - 回环与私有/ULA 段属机房管理正常目标（本机联调、内网设备），仅告警放行。
///
/// 入参为已解析地址；调用方负责解析失败与 IP 文本非法的 400（携原始输入）。
/// 错误键与既有 `test_snmp` 保持一致，前端文案无需新增映射。
pub fn guard_probe_ip(ip: std::net::IpAddr) -> Result<(), AppError> {
    guard_probe_ip_with_log_domain(ip, "snmp")
}

/// 与 [`guard_probe_ip`] 相同的 SSRF 判定，允许调用方指定日志域，
/// 避免 IPMI 探测仍写 SNMP 日志键。错误消息保持共用 i18n 契约。
pub fn guard_probe_ip_with_log_domain(
    ip: std::net::IpAddr,
    log_domain: &str,
) -> Result<(), AppError> {
    let text = ip.to_string();
    let loopback_key = format!("log.device.{log_domain}.loopback_ip_allowed");
    let private_key = format!("log.device.{log_domain}.private_ip_allowed");
    let ula_key = format!("log.device.{log_domain}.ula_ip_allowed");
    if ip.is_loopback() {
        crate::log_warn!(loopback_key.as_str(), ip = text);
    }
    if ip.is_multicast() {
        return Err(AppError::Validation(msg(
            "server.device.snmp.multicast_forbidden",
        )));
    }
    match ip {
        std::net::IpAddr::V4(v4) => {
            if v4.is_link_local() {
                // 云元数据端点 169.254.169.254 落在 169.254.0.0/16 内，由此统一拒绝
                return Err(AppError::Validation(msg(
                    "server.device.snmp.link_local_forbidden",
                )));
            }
            if v4.is_private() {
                crate::log_warn!(private_key.as_str(), ip = text);
            }
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_unicast_link_local() {
                return Err(AppError::Validation(msg(
                    "server.device.snmp.link_local_forbidden",
                )));
            }
            if v6.is_unique_local() {
                crate::log_warn!(ula_key.as_str(), ip = text);
            }
        }
    }
    Ok(())
}

/// 解析探测目标（主机名或 IP）为 IP 并施加 SSRF 约束：IP 字面量直解，
/// 否则先 DNS 解析取首个地址。供 SNMP 调试、ping、TCP 端口探测共用单一口径。
pub async fn resolve_probe_ip(target: &str) -> Result<std::net::IpAddr, AppError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(msg("server.debug.target_required")));
    }
    let ip = if let Ok(parsed) = trimmed.parse::<std::net::IpAddr>() {
        parsed
    } else {
        // 端口 0 仅为查询地址族，取首个解析结果
        tokio::net::lookup_host((trimmed, 0))
            .await
            .map_err(|_| {
                AppError::Validation(msg("server.debug.host_unresolved").with("host", trimmed))
            })?
            .next()
            .ok_or_else(|| {
                AppError::Validation(msg("server.debug.host_unresolved").with("host", trimmed))
            })?
            .ip()
    };
    guard_probe_ip(ip)?;
    Ok(ip)
}
