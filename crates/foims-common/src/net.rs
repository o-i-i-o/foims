//! 网络与 HTTP 请求纯工具。
//!
//! 公共函数仍从 `foims_common::net` 导出；实现按地址/CIDR、主动探测、
//! HTTP 来源、注册令牌与 MAC 分列于子模块。

mod cidr;
mod http;
mod mac;
mod probe;
mod token;

pub use cidr::*;
pub use http::*;
pub use mac::*;
pub use probe::*;
pub use token::*;

// 测试经本模块访问可信代理与 Host 判定的内部辅助函数。
#[cfg(test)]
use http::{is_localhost_host_value, is_trusted_proxy};

/// IPv4 映射地址（`::ffff:a.b.c.d`）剥离前缀返回纯 IPv4 文本，其余原样返回；
/// 用于 IP 记录与展示的统一口径。
#[must_use]
pub fn normalize_ipv4_address(ip: &str) -> String {
    if ip.starts_with("::ffff:") {
        ip.strip_prefix("::ffff:").unwrap_or(ip).to_string()
    } else {
        ip.to_string()
    }
}

/// 转义 ILIKE 搜索串中的特殊字符（\、%、_），并包裹为 `%...%` 模糊匹配模式。
///
/// 未转义时，用户输入的 `_` / `%` 会被当作通配符，导致名称含下划线（如 IP、设备型号）
/// 的查询返回错误结果。配合 sqlx 的 `bind` 使用（参数化，非字符串拼接）。
#[must_use]
pub fn escape_like(search: &str) -> String {
    let escaped = search
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppError;
    use axum::extract::ConnectInfo;
    use axum::http::request::Parts;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    // IP 归一化

    #[test]
    fn test_normalize_ipv4_address_strips_v4_mapped_prefix() {
        assert_eq!(normalize_ipv4_address("::ffff:192.168.1.1"), "192.168.1.1");
        assert_eq!(normalize_ipv4_address("::ffff:8.8.8.8"), "8.8.8.8");
    }

    #[test]
    fn test_normalize_ipv4_address_keeps_others() {
        // 普通 IPv4 / 原生 IPv6 原样返回
        assert_eq!(normalize_ipv4_address("10.0.0.1"), "10.0.0.1");
        assert_eq!(normalize_ipv4_address("2001:db8::1"), "2001:db8::1");
        assert_eq!(normalize_ipv4_address("::1"), "::1");
        assert_eq!(normalize_ipv4_address(""), "");
    }

    // ILIKE 转义

    #[test]
    fn test_escape_like_plain_text() {
        assert_eq!(escape_like("交换机"), "%交换机%");
        assert_eq!(escape_like(""), "%%");
    }

    #[test]
    fn test_escape_like_special_characters() {
        assert_eq!(escape_like(r"a\b"), r"%a\\b%");
        assert_eq!(escape_like("50%"), r"%50\%%");
        assert_eq!(escape_like("ip_v6"), r"%ip\_v6%");
        // 混合场景：\ 先转义为 \\，随后 % 与 _ 再转义
        assert_eq!(escape_like(r"100_\a"), r"%100\_\\a%");
    }

    #[test]
    fn test_escape_like_backslash_before_percent() {
        assert_eq!(escape_like(r"\%"), r"%\\\%%");
    }

    // CIDR 工具

    #[test]
    fn test_validate_cidr_valid() {
        assert!(validate_cidr("192.168.1.0/24"));
        assert!(validate_cidr("10.0.0.0/8"));
        assert!(validate_cidr("0.0.0.0/0"));
        assert!(validate_cidr("2001:db8::/32"));
        assert!(validate_cidr("fe80::/10"));
    }

    #[test]
    fn test_validate_cidr_host_bits_rejected() {
        assert!(!validate_cidr("192.168.1.1/24"));
        assert!(!validate_cidr("2001:db8::1/32"));
    }

    #[test]
    fn test_validate_cidr_invalid_input() {
        // 非法格式 / 掩码越界拒绝
        for bad in ["not-a-cidr", "192.168.1.0/33", "10.0.0.0/-1", ""] {
            assert!(!validate_cidr(bad), "{bad} 应被判定为非法 CIDR");
        }
    }

    #[test]
    fn test_validate_cidr_bare_ip_treated_as_host_prefix() {
        // 特征测试：ipnetwork 将无掩码的裸 IP 解析为 /32，
        // 因此 validate_cidr("192.168.1.0") 视为合法的 32 位前缀 CIDR
        assert!(validate_cidr("192.168.1.0"));
        assert!(validate_cidr("2001:db8::1"));
    }

    #[test]
    fn test_get_cidr_type() {
        assert_eq!(get_cidr_type("10.0.0.0/8"), Some("ipv4"));
        assert_eq!(get_cidr_type("2001:db8::/32"), Some("ipv6"));
        assert_eq!(get_cidr_type("bad-cidr"), None);
    }

    #[test]
    fn test_guard_probe_ip_rejects_multicast_and_link_local() {
        // 组播、v4/v6 链路本地（含云元数据端点）拒绝
        assert_eq!(
            validation_key(guard_probe_ip("224.0.0.1".parse().expect("合法 IPv4"))),
            "server.device.snmp.multicast_forbidden"
        );
        assert_eq!(
            validation_key(guard_probe_ip(
                "169.254.169.254".parse().expect("合法 IPv4")
            )),
            "server.device.snmp.link_local_forbidden"
        );
        assert_eq!(
            validation_key(guard_probe_ip("fe80::1".parse().expect("合法 IPv6"))),
            "server.device.snmp.link_local_forbidden"
        );
    }

    #[test]
    fn test_guard_probe_ip_allows_private_loopback_public() {
        // 回环/私有/ULA 属机房管理目标（告警放行），公网正常放行
        for ok in ["127.0.0.1", "10.0.0.5", "192.168.1.1", "fc00::1", "8.8.8.8"] {
            let ip: std::net::IpAddr = ok.parse().expect("合法地址");
            assert!(guard_probe_ip(ip).is_ok(), "{ok} 应放行");
        }
    }

    #[test]
    fn test_cidr_contains_subnet_valid() {
        assert!(cidr_contains_subnet("192.168.1.0/26", "192.168.1.0/24"));
        assert!(cidr_contains_subnet("10.1.2.0/28", "10.0.0.0/8"));
        assert!(cidr_contains_subnet("2001:db8:1::/48", "2001:db8::/32"));
        // 与父网完全相等同样视为包含（`<<=` 语义）
        assert!(cidr_contains_subnet("192.168.1.0/24", "192.168.1.0/24"));
        assert!(cidr_contains_subnet("2001:db8::/32", "2001:db8::/32"));
    }

    #[test]
    fn test_cidr_contains_subnet_invalid() {
        assert!(!cidr_contains_subnet("192.168.0.0/16", "192.168.1.0/24"));
        assert!(!cidr_contains_subnet("10.2.0.0/16", "192.168.0.0/16"));
        assert!(!cidr_contains_subnet("10.0.0.0/8", "::/0"));
        assert!(!cidr_contains_subnet("bad", "10.0.0.0/8"));
        assert!(!cidr_contains_subnet("10.0.0.0/8", "bad"));
    }

    #[test]
    fn test_cidr_belongs_to_region() {
        let region: Vec<String> = vec!["10.0.0.0/8".to_string(), "172.16.0.0/12".to_string()];
        assert!(cidr_belongs_to_region("10.1.0.0/16", &region));
        assert!(cidr_belongs_to_region("172.16.5.0/24", &region));
        assert!(!cidr_belongs_to_region("192.168.1.0/24", &region));
        assert!(cidr_belongs_to_region("192.168.1.0/24", &[]));
    }

    // 网关校验

    /// 从 AppError::Validation 中取出消息 key，便于断言
    fn validation_key(result: Result<(), AppError>) -> String {
        match result {
            Err(AppError::Validation(m)) => m.key().to_string(),
            Err(other) => panic!("应为 Validation 错误，实际 {other}"),
            Ok(()) => panic!("应为 Err，实际 Ok"),
        }
    }

    #[test]
    fn test_validate_gateway_in_cidr_none_gateway_passes() {
        assert!(validate_gateway_in_cidr(None, None, "ipv4").is_ok());
        assert!(validate_gateway_in_cidr(Some("  "), Some("10.0.0.0/8"), "ipv4").is_ok());
    }

    #[test]
    fn test_validate_gateway_in_cidr_valid() {
        assert!(validate_gateway_in_cidr(Some("10.1.0.254"), Some("10.1.0.0/24"), "ipv4").is_ok());
        assert!(
            validate_gateway_in_cidr(Some("10.1.0.254/32"), Some("10.1.0.0/24"), "ipv4").is_ok()
        );
        assert!(
            validate_gateway_in_cidr(Some("2001:db8::1"), Some("2001:db8::/32"), "ipv6").is_ok()
        );
    }

    #[test]
    fn test_validate_gateway_in_cidr_format_and_family_errors() {
        assert_eq!(
            validation_key(validate_gateway_in_cidr(Some("bad-ip"), None, "ipv4")),
            "server.network.ipv4_gateway_invalid"
        );
        assert_eq!(
            validation_key(validate_gateway_in_cidr(
                Some("10.0.0.1"),
                Some("2001:db8::/32"),
                "ipv6"
            )),
            "server.network.ipv6_gateway_invalid"
        );
        assert_eq!(
            validation_key(validate_gateway_in_cidr(
                Some("2001:db8::1"),
                Some("10.0.0.0/8"),
                "ipv4"
            )),
            "server.network.ipv4_gateway_invalid"
        );
    }

    #[test]
    fn test_validate_gateway_in_cidr_requires_cidr() {
        assert_eq!(
            validation_key(validate_gateway_in_cidr(Some("10.0.0.1"), None, "ipv4")),
            "server.network.ipv4_gateway_requires_cidr"
        );
        // CIDR 为空白同样视为未提供
        assert_eq!(
            validation_key(validate_gateway_in_cidr(
                Some("2001:db8::1"),
                Some(" "),
                "ipv6"
            )),
            "server.network.ipv6_gateway_requires_cidr"
        );
    }

    #[test]
    fn test_validate_gateway_in_cidr_not_in_cidr() {
        assert_eq!(
            validation_key(validate_gateway_in_cidr(
                Some("192.168.1.1"),
                Some("10.0.0.0/8"),
                "ipv4"
            )),
            "server.network.ipv4_gateway_not_in_cidr"
        );
        assert_eq!(
            validation_key(validate_gateway_in_cidr(
                Some("10.0.0.1"),
                Some("bad-cidr"),
                "ipv4"
            )),
            "server.network.ipv4_cidr_invalid"
        );
    }

    // Token 哈希

    #[test]
    fn test_generate_token_hash_known_vector() {
        // SHA-256("abc") 的标准十六进制结果
        assert_eq!(
            generate_token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_generate_token_hash_properties() {
        // 输出为 64 位十六进制；确定性；不同输入不同哈希
        let h1 = generate_token_hash("token-A");
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, generate_token_hash("token-A"));
        assert_ne!(h1, generate_token_hash("token-B"));
        // 空串也有稳定输出
        assert_eq!(
            generate_token_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    // 请求元信息（Parts 级纯函数）

    /// 构造带请求头的 Parts（无 extensions）
    fn parts_with_headers(headers: &[(&str, &str)]) -> Parts {
        let mut builder = axum::http::Request::builder();
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let Ok(req) = builder.body(()) else {
            panic!("构造测试请求失败");
        };
        let (parts, _payload) = req.into_parts();
        parts
    }

    /// 构造带 ConnectInfo 扩展的 Parts
    fn parts_with_peer(peer: IpAddr, headers: &[(&str, &str)]) -> Parts {
        let mut parts = parts_with_headers(headers);
        parts
            .extensions
            .insert(ConnectInfo(SocketAddr::new(peer, 8080)));
        parts
    }

    #[test]
    fn test_get_real_ip_prefers_x_real_ip_without_peer() {
        let parts = parts_with_headers(&[("X-Real-IP", "1.2.3.4")]);
        assert_eq!(get_real_ip_from_parts(&parts), "1.2.3.4");
    }

    #[test]
    fn test_get_real_ip_ignores_x_forwarded_for() {
        // X-Forwarded-For 首段可由客户端伪造，不能作为回退来源。
        let parts = parts_with_headers(&[("X-Forwarded-For", "5.6.7.8, 10.0.0.1")]);
        assert_eq!(get_real_ip_from_parts(&parts), "unknown");
        let both = parts_with_headers(&[("X-Real-IP", "1.2.3.4"), ("X-Forwarded-For", "5.6.7.8")]);
        assert_eq!(get_real_ip_from_parts(&both), "1.2.3.4");
    }

    #[test]
    fn test_get_real_ip_unknown_without_any_source() {
        let parts = parts_with_headers(&[]);
        assert_eq!(get_real_ip_from_parts(&parts), "unknown");
    }

    #[test]
    fn test_get_real_ip_normalizes_v4_mapped_header() {
        let parts = parts_with_headers(&[("X-Real-IP", "::ffff:9.9.9.9")]);
        assert_eq!(get_real_ip_from_parts(&parts), "9.9.9.9");
    }

    #[test]
    fn test_get_real_ip_untrusted_peer_ignores_headers() {
        let parts = parts_with_peer(
            IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            &[("X-Real-IP", "1.2.3.4"), ("X-Forwarded-For", "5.6.7.8")],
        );
        assert_eq!(get_real_ip_from_parts(&parts), "8.8.8.8");
    }

    #[test]
    fn test_get_real_ip_trusted_peer_uses_x_real_ip() {
        let loopback = parts_with_peer(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            &[("X-Real-IP", "1.2.3.4")],
        );
        assert_eq!(get_real_ip_from_parts(&loopback), "1.2.3.4");

        // X-Forwarded-For 不可采信时回退到 TCP 对端地址。
        let loopback2 = parts_with_peer(
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            &[("X-Forwarded-For", "5.6.7.8")],
        );
        assert_eq!(get_real_ip_from_parts(&loopback2), "127.0.0.1");
    }

    #[test]
    fn test_detect_user_language() {
        let zh = parts_with_headers(&[("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")]);
        assert_eq!(detect_user_language_from_parts(&zh), "zh");

        let en = parts_with_headers(&[("Accept-Language", "en-US,en;q=0.9")]);
        assert_eq!(detect_user_language_from_parts(&en), "en");

        // 不支持的语言回退默认 zh
        let fr = parts_with_headers(&[("Accept-Language", "fr-FR,fr;q=0.9")]);
        assert_eq!(detect_user_language_from_parts(&fr), "zh");

        // 头缺失回退 zh
        assert_eq!(
            detect_user_language_from_parts(&parts_with_headers(&[])),
            "zh"
        );
    }

    #[test]
    fn test_get_user_agent() {
        let with_ua = parts_with_headers(&[("User-Agent", "Mozilla/5.0 (X11; Linux)")]);
        assert_eq!(
            get_user_agent_from_parts(&with_ua),
            "Mozilla/5.0 (X11; Linux)"
        );

        // 头缺失返回 unknown
        assert_eq!(
            get_user_agent_from_parts(&parts_with_headers(&[])),
            "unknown"
        );
    }

    #[test]
    fn test_get_user_agent_truncated_to_column_limit() {
        let long_ua = "U".repeat(300);
        let parts = parts_with_headers(&[("User-Agent", long_ua.as_str())]);
        let ua = get_user_agent_from_parts(&parts);
        assert_eq!(ua.chars().count(), 255);
        let short = parts_with_headers(&[("User-Agent", "curl/8.0")]);
        assert_eq!(get_user_agent_from_parts(&short), "curl/8.0");
    }

    #[test]
    fn test_is_secure_from_parts() {
        // 仅 https（大小写不敏感）判定为安全连接
        let https = parts_with_headers(&[("X-Forwarded-Proto", "https")]);
        assert!(is_secure_from_parts(&https));

        let upper = parts_with_headers(&[("X-Forwarded-Proto", "HTTPS")]);
        assert!(is_secure_from_parts(&upper));

        let http = parts_with_headers(&[("X-Forwarded-Proto", "http")]);
        assert!(!is_secure_from_parts(&http));

        assert!(!is_secure_from_parts(&parts_with_headers(&[])));

        // 可信对端（回环或 UDS 无对端）采信转发协议头；非回环直连对端忽略该头
        let peer_https = "https";
        let loopback = parts_with_peer(
            IpAddr::from([127, 0, 0, 1]),
            &[("X-Forwarded-Proto", peer_https)],
        );
        assert!(is_secure_from_parts(&loopback));
        let remote = parts_with_peer(
            IpAddr::from([192, 0, 2, 10]),
            &[("X-Forwarded-Proto", peer_https)],
        );
        assert!(!is_secure_from_parts(&remote));
    }

    // 可信代理判定

    #[test]
    fn test_is_trusted_proxy() {
        assert!(is_trusted_proxy(&IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(is_trusted_proxy(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_trusted_proxy(&IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))));
        assert!(!is_trusted_proxy(&IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))));
        assert!(!is_trusted_proxy(&IpAddr::V4(Ipv4Addr::new(
            192, 168, 1, 1
        ))));
        assert!(!is_trusted_proxy(&IpAddr::V6(Ipv6Addr::new(
            0xfd00, 0, 0, 0, 0, 0, 0, 1
        ))));
        assert!(!is_trusted_proxy(&IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(!is_trusted_proxy(&IpAddr::V6(Ipv6Addr::new(
            0x2001, 0xdb8, 0, 0, 0, 0, 0, 1
        ))));
    }

    // MAC 归一

    #[test]
    fn test_normalize_mac_strips_separators_and_uppercases() {
        for raw in [
            "aa:bb:cc:dd:ee:ff",
            "AA-BB-CC-DD-EE-FF",
            "aabb.ccdd.eeff",
            "  aabbccddeeFF  ",
            "AABBCCDDEEFF",
        ] {
            assert_eq!(normalize_mac(raw), "AABBCCDDEEFF", "{raw} 应归一为同一值");
        }
        assert_eq!(normalize_mac(""), "");
    }

    #[test]
    fn test_canonical_mac_formats_colon_separated() {
        for raw in ["aa:bb:cc:dd:ee:ff", "AA-BB-CC-DD-EE-FF", "aabb.ccdd.eeff"] {
            assert_eq!(
                canonical_mac(raw),
                "AA:BB:CC:DD:EE:FF",
                "{raw} 应规范为冒号大写形态"
            );
        }
        assert_eq!(canonical_mac("abcd"), "ABCD");
    }

    #[test]
    fn test_valid_mac_accepts_common_forms() {
        for ok in [
            "aa:bb:cc:dd:ee:ff",
            "AA-BB-CC-DD-EE-FF",
            "aabb.ccdd.eeff",
            "aabbccddeeff",
        ] {
            assert!(valid_mac(ok), "{ok} 应判定为合法 MAC");
        }
    }

    #[test]
    fn test_valid_mac_rejects_invalid() {
        for bad in [
            "",
            "aa:bb:cc:dd:ee",
            "aa:bb:cc:dd:ee:ff:00",
            "gg:bb:cc:dd:ee:ff",
            "not-a-mac",
            // 单字符分组简写不属四种规范形态，归一后不足 12 位十六进制
            "a:b:c:d:e:f",
        ] {
            assert!(!valid_mac(bad), "{bad} 应判定为非法 MAC");
        }
    }

    // Host 校验（防 DNS rebinding）

    #[test]
    fn test_is_localhost_host_value() {
        for good in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.0.0.1:443",
            "::1",
            "[::1]",
            "[::1]:8443",
        ] {
            assert!(is_localhost_host_value(good), "{good} 应指向本机");
        }
        for bad in [
            "evil.com",
            "EVIL.com",
            "192.168.1.10",
            "10.0.0.2:80",
            "[::1",
            "",
        ] {
            assert!(!is_localhost_host_value(bad), "{bad} 不应指向本机");
        }
    }

    #[test]
    fn test_is_localhost_request_host_guard() {
        // UDS + X-Real-IP 回环：Host 为 localhost 时放行
        let ok = parts_with_headers(&[("X-Real-IP", "127.0.0.1"), ("Host", "localhost:8443")]);
        assert!(is_localhost_request_from_parts(&ok));

        // DNS rebinding：来源回环但 Host 为攻击域名 → 拒绝
        let rebound = parts_with_headers(&[("X-Real-IP", "127.0.0.1"), ("Host", "evil.com")]);
        assert!(!is_localhost_request_from_parts(&rebound));

        // 无 Host 头也无 URI authority → fail-close 拒绝
        let no_host = parts_with_headers(&[("X-Real-IP", "127.0.0.1")]);
        assert!(!is_localhost_request_from_parts(&no_host));

        // 回环直连 + Host 带端口放行
        let direct = parts_with_peer(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[("Host", "127.0.0.1:8080")],
        );
        assert!(is_localhost_request_from_parts(&direct));

        // 回环直连但 Host 非本机（经本机代理访问外部虚拟主机）→ 拒绝
        let foreign = parts_with_peer(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[("Host", "intranet.example.org")],
        );
        assert!(!is_localhost_request_from_parts(&foreign));
    }
}
