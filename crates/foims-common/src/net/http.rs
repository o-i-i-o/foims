//! 从 Axum 请求 parts 提取来源、语言、User-Agent 与本机请求判定。

use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::request::Parts;

use super::normalize_ipv4_address;

// HTTP 请求处理

/// 从 axum 请求 parts 中获取真实客户端 IP
///
/// 优先级：
/// 1. 若 peer 是可信代理（或 UDS 无 peer 信息，默认视为可信），使用 X-Real-IP
///    （nginx 用 `proxy_set_header X-Real-IP $remote_addr;` 覆盖式设置，
///    客户端无法伪造）
/// 2. 否则使用 peer IP（TCP）或 "unknown"（UDS 无转发头）
///
/// 安全要点：不信任 X-Forwarded-For——nginx 用 `$proxy_add_x_forwarded_for`
/// 时其首段是客户端可伪造的值，若在此采信，攻击者可按请求轮换伪造 IP
/// 绕过限流与 fail2ban（见 security-review I-1/A-1）。
#[must_use]
pub fn get_real_ip_from_parts(parts: &Parts) -> String {
    let peer_info: Option<std::net::IpAddr> = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());

    // UDS 场景无 peer IP，默认视为可信代理（即位于 nginx 之后）
    let peer_trusted = peer_info.map(|ip| is_trusted_proxy(&ip)).unwrap_or(true);

    if peer_trusted
        && let Some(x_real_ip) = parts.headers.get("X-Real-IP")
        && let Ok(real_ip_str) = x_real_ip.to_str()
        && !real_ip_str.trim().is_empty()
    {
        return normalize_ipv4_address(real_ip_str.trim());
    }

    let ip = peer_info
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_string());

    normalize_ipv4_address(&ip)
}

/// 从 Accept-Language 取首个语言标签的主子标签（zh-CN→zh）；仅支持 zh/en，其余（含头缺失）回退 zh。
#[must_use]
pub fn detect_user_language_from_parts(parts: &Parts) -> String {
    if let Some(accept_language) = parts.headers.get("Accept-Language")
        && let Ok(accept_language_str) = accept_language.to_str()
        && let Some(lang) = accept_language_str.split(',').next()
    {
        let lang_code = lang.split('-').next().unwrap_or("").trim();
        if lang_code == "zh" || lang_code == "en" {
            return lang_code.to_string();
        }
    }

    "zh".to_string()
}

/// login_logs.user_agent 列宽（VARCHAR(255)）
const USER_AGENT_MAX_CHARS: usize = 255;

/// 从 axum 请求 parts 中获取 User-Agent
///
/// 按字符数截断到 255 以内（对齐 login_logs 的 VARCHAR(255)，
/// 防止超长 UA 直写数据库报错丢日志；按 chars 截断避免切断多字节字符）
#[must_use]
pub fn get_user_agent_from_parts(parts: &Parts) -> String {
    let ua = parts
        .headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("unknown");
    if ua.chars().count() > USER_AGENT_MAX_CHARS {
        ua.chars().take(USER_AGENT_MAX_CHARS).collect()
    } else {
        ua.to_string()
    }
}

/// 判断请求是否为 HTTPS（基于 X-Forwarded-Proto 头，适用于反代后的 UDS 部署）
///
/// 与真实 IP 提取同口径：仅当无 TCP 对端（本机 UDS 代理）或对端为回环地址时
/// 才采信 `X-Forwarded-Proto`，避免直连后端的客户端伪造协议标记。
#[must_use]
pub fn is_secure_from_parts(parts: &Parts) -> bool {
    let peer_trusted = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| is_trusted_proxy(&ci.0.ip()))
        .unwrap_or(true);
    peer_trusted
        && parts
            .headers
            .get("X-Forwarded-Proto")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.eq_ignore_ascii_case("https"))
            .unwrap_or(false)
}

/// 可信代理判定：仅信任回环地址（127.0.0.1 / ::1）。
///
/// 只信任同机 nginx 的回环来源。信任私网地址会让直连后端的客户端伪造
/// `X-Real-IP`，绕过 IP 限流与 fail2ban。
pub(super) fn is_trusted_proxy(ip: &std::net::IpAddr) -> bool {
    ip.is_loopback()
}

/// Host 值是否指向本机：仅接受 `localhost`、`127.0.0.1`、`::1`
/// （域名不区分大小写；容忍带端口 `127.0.0.1:443`、方括号 IPv6
/// `[::1]:443` 与裸 IPv6 `::1` 三种形态）。
#[must_use]
pub(super) fn is_localhost_host_value(raw: &str) -> bool {
    let host = if let Some(rest) = raw.strip_prefix('[') {
        // [::1]:443 → ::1
        match rest.split_once(']') {
            Some((h, _)) => h,
            None => return false,
        }
    } else if raw.matches(':').count() == 1 {
        // 单冒号：host:port（IPv4/域名）
        match raw.split_once(':') {
            Some((h, _)) => h,
            None => raw,
        }
    } else {
        // 裸 IPv6（多冒号无端口）或普通主机名
        raw
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

/// 判定请求是否来自本机（供仅限本机使用的端点做来源守卫）。
///
/// 判定要点：
///   1. TCP 直连（extensions 携带 ConnectInfo）时以真实对端地址为准——
///      X-Real-IP 是普通请求头，内网客户端可任意伪造，直接据此判定
///      回环等于开放鉴权绕过；
///   2. 仅当对端确为回环地址（本机直连，或经监听在同一台机器上的 nginx
///      转发）或连接来自 UDS（无对端信息，由本机 nginx 代理）时，才采信
///      X-Real-IP 头判定真实来源——nginx 以
///      `proxy_set_header X-Real-IP $remote_addr;` 覆盖式写入，取自
///      TCP 对端，客户端无法伪造。切勿改用 X-Forwarded-For：其经
///      `$proxy_add_x_forwarded_for` 会保留客户端伪造的首段值；
///   3. Host 校验（防 DNS rebinding）：攻击域名解析到回环地址后，
///      来源 IP 无法区分，故 Host（或 h2c 的 `:authority`）必须为
///      localhost/127.0.0.1/::1；
///      本项目 nginx 以 `proxy_set_header Host $host` 原样透传客户端
///      Host，本机初始化访问应使用 localhost/127.0.0.1；
///   4. fail-close：无法判定来源（含 Host 信息缺失）时默认拒绝。
#[must_use]
pub fn is_localhost_request_from_parts(parts: &Parts) -> bool {
    let peer_loopback = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().is_loopback());

    let header_ip = parts
        .headers
        .get("X-Real-IP")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<std::net::IpAddr>().ok());

    let source_ok = match peer_loopback {
        // 回环对端：本机直连或经本机 nginx 转发，按 X-Real-IP 判定真实来源
        //（无头时视为本机直连放行）
        Some(true) => header_ip.is_none_or(|ip| ip.is_loopback()),
        Some(false) => false,
        // UDS：无对端信息，仅能依赖本机反代写入的 X-Real-IP 判定
        None => header_ip.is_some_and(|ip| ip.is_loopback()),
    };
    if !source_ok {
        return false;
    }

    let host = parts
        .headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| parts.uri.host());
    host.is_some_and(is_localhost_host_value)
}
