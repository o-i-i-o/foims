use super::device::normalize_blank;
use super::*;
use async_snmp::message::SecurityLevel;
use async_snmp::v3::{AuthProtocol, PrivProtocol};
use async_snmp::{Auth, ResponseMetadata};
use async_snmp::{CommunityVersion, ErrorStatus, WalkAbortReason};
use std::net::SocketAddr;
use std::time::Duration;

fn v2c_params(community: Option<&str>) -> SnmpParams {
    SnmpParams {
        ip: "192.0.2.1".to_string(),
        port: 161,
        version: "v2c".to_string(),
        community: community.map(str::to_string),
        username: None,
        auth_proto: None,
        auth_pass: None,
        priv_proto: None,
        priv_pass: None,
        timeout_secs: 1,
        retries: 0,
    }
}

fn v3_params(
    username: Option<&str>,
    auth_proto: Option<&str>,
    priv_proto: Option<&str>,
) -> SnmpParams {
    SnmpParams {
        ip: "192.0.2.1".to_string(),
        port: 161,
        version: "v3".to_string(),
        community: None,
        username: username.map(str::to_string),
        auth_proto: auth_proto.map(str::to_string),
        // 密码跟随协议联动：协议缺省则密码也缺省（否则与 B1
        // 半配置凭据校验矛盾，无法构造 authOnly/noAuth 等组合）
        auth_pass: auth_proto.map(|_| "auth-pass".to_string()),
        priv_proto: priv_proto.map(str::to_string),
        priv_pass: priv_proto.map(|_| "priv-pass".to_string()),
        timeout_secs: 1,
        retries: 0,
    }
}

#[test]
fn test_build_auth_v2c() {
    let auth =
        build_auth(&v2c_params(Some("public"))).unwrap_or_else(|e| panic!("v2c 构造失败: {e}"));
    let Auth::Community { version, community } = auth else {
        panic!("v2c 应构造 Community 配置");
    };
    assert_eq!(version, CommunityVersion::V2c);
    assert!(community.matches(b"public"));
}

#[test]
fn test_build_auth_v1_uses_v1_protocol() {
    let mut params = v2c_params(Some("private"));
    params.version = "v1".to_string();
    let auth = build_auth(&params).unwrap_or_else(|e| panic!("v1 构造失败: {e}"));
    let Auth::Community { version, community } = auth else {
        panic!("v1 应构造 Community 配置");
    };
    assert_eq!(version, CommunityVersion::V1, "v1 应使用 v1 协议构造");
    assert!(community.matches(b"private"));
}

#[test]
fn test_snmp_target_wraps_ipv6_in_brackets() {
    assert_eq!(snmp_target("192.0.2.1", 161), "192.0.2.1:161");
    assert_eq!(snmp_target("2001:db8::1", 161), "[2001:db8::1]:161");
    assert_eq!(snmp_target("fe80::1%25eth0", 161), "[fe80::1%25eth0]:161");
    assert_eq!(snmp_target("[2001:db8::1]", 161), "[2001:db8::1]:161");
}

#[test]
fn test_build_auth_v2c_requires_community() {
    let err = build_auth(&v2c_params(None))
        .err()
        .unwrap_or_else(|| panic!("缺 community 应报错"));
    assert_eq!(err.key(), "server.snmp.auth.community_required");
}

#[test]
fn test_build_auth_unknown_version_rejected() {
    let mut params = v2c_params(Some("public"));
    params.version = "v4".to_string();
    let err = build_auth(&params)
        .err()
        .unwrap_or_else(|| panic!("未知版本应报错"));
    assert_eq!(err.key(), "server.snmp.auth.unsupported_version");
    assert_eq!(
        err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
        Some(("version", "v4"))
    );
}

#[test]
fn test_build_auth_v3_requires_username() {
    let err = build_auth(&v3_params(None, None, None))
        .err()
        .unwrap_or_else(|| panic!("缺用户名应报错"));
    assert_eq!(err.key(), "server.snmp.auth.username_required");
}

#[test]
fn test_build_auth_v3_no_auth_level() {
    let auth = build_auth(&v3_params(Some("readonly"), None, None))
        .unwrap_or_else(|e| panic!("v3 无认证构造失败: {e}"));
    let Auth::Usm(usm) = auth else {
        panic!("v3 无认证应构造 USM 配置");
    };
    assert_eq!(usm.username().as_ref(), "readonly".as_bytes());
    assert_eq!(usm.security_level(), SecurityLevel::NoAuthNoPriv);
}

#[test]
fn test_build_auth_v3_auth_only() {
    let auth = build_auth(&v3_params(Some("admin"), Some("SHA-256"), None))
        .unwrap_or_else(|e| panic!("v3 authNoPriv 构造失败: {e}"));
    let Auth::Usm(usm) = auth else {
        panic!("v3 authNoPriv 应构造 USM 配置");
    };
    assert_eq!(usm.auth_protocol(), Some(AuthProtocol::Sha256));
    assert_eq!(usm.security_level(), SecurityLevel::AuthNoPriv);
}

#[test]
fn test_build_auth_v3_auth_priv_all_protocols() {
    for auth_proto in [
        "MD5", "SHA", "SHA-1", "SHA1", "SHA-224", "SHA-256", "SHA-384", "SHA-512",
    ] {
        let params = v3_params(Some("admin"), Some(auth_proto), Some("DES"));
        assert!(
            build_auth(&params).is_ok(),
            "认证协议 {auth_proto} 应被支持"
        );
    }
    for priv_proto in [
        "DES", "3DES", "DES3", "AES", "AES-128", "AES128", "AES-192", "AES192", "AES-256", "AES256",
    ] {
        let params = v3_params(Some("admin"), Some("SHA"), Some(priv_proto));
        assert!(
            build_auth(&params).is_ok(),
            "隐私协议 {priv_proto} 应被支持"
        );
    }
    // 完整组合字段校验（0.18 起 Auth 不再实现 PartialEq，逐字段断言）
    let auth = build_auth(&v3_params(Some("admin"), Some("MD5"), Some("AES-128")))
        .unwrap_or_else(|e| panic!("v3 authPriv 构造失败: {e}"));
    let Auth::Usm(usm) = auth else {
        panic!("v3 authPriv 应构造 USM 配置");
    };
    assert_eq!(usm.auth_protocol(), Some(AuthProtocol::Md5));
    assert_eq!(usm.priv_protocol(), Some(PrivProtocol::Aes128));
    assert_eq!(usm.security_level(), SecurityLevel::AuthPriv);

    for (alias, expected) in [
        ("AES-192", PrivProtocol::Aes192Blumenthal),
        ("AES256", PrivProtocol::Aes256Blumenthal),
        ("AES-256-CISCO", PrivProtocol::Aes256Reeder),
    ] {
        let auth = build_auth(&v3_params(Some("admin"), Some("SHA"), Some(alias)))
            .unwrap_or_else(|e| panic!("别名 {alias} 构造失败: {e}"));
        let Auth::Usm(usm) = auth else {
            panic!("别名 {alias} 应构造 USM 配置");
        };
        assert_eq!(usm.priv_protocol(), Some(expected), "别名 {alias}");
    }
}

#[test]
fn test_build_auth_v3_rejects_unsupported_protocols() {
    let err = build_auth(&v3_params(Some("admin"), Some("RC4"), None))
        .err()
        .unwrap_or_else(|| panic!("不支持的认证协议应报错"));
    assert_eq!(err.key(), "server.snmp.auth.unsupported_protocol");
    assert_eq!(
        err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
        Some(("proto", "RC4"))
    );
    // 不支持的隐私协议（需同时给出认证协议与密码才进入隐私分支）
    let err = build_auth(&v3_params(Some("admin"), Some("SHA"), Some("RC4")))
        .err()
        .unwrap_or_else(|| panic!("不支持的隐私协议应报错"));
    assert_eq!(err.key(), "server.snmp.priv.unsupported_protocol");
    assert_eq!(
        err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
        Some(("proto", "RC4"))
    );
}

#[test]
fn test_build_auth_v3_rejects_partial_credentials() {
    // 认证协议在而密码缺失
    let mut params = v3_params(Some("admin"), Some("SHA-256"), None);
    params.auth_pass = None;
    let err = build_auth(&params)
        .err()
        .unwrap_or_else(|| panic!("认证密码缺失应报错"));
    assert_eq!(err.key(), "server.snmp.auth.auth_proto_without_password");
    // 隐私协议在而隐私密码缺失
    let mut params = v3_params(Some("admin"), Some("SHA-256"), Some("AES-128"));
    params.priv_pass = None;
    let err = build_auth(&params)
        .err()
        .unwrap_or_else(|| panic!("隐私密码缺失应报错"));
    assert_eq!(err.key(), "server.snmp.auth.priv_proto_without_password");
    // 隐私两项齐但认证两项齐缺：不支持的降级组合报错
    let mut params = v3_params(Some("admin"), None, Some("AES-128"));
    params.auth_pass = None;
    let err = build_auth(&params)
        .err()
        .unwrap_or_else(|| panic!("隐私已配置而认证缺省应报错"));
    assert_eq!(err.key(), "server.snmp.auth.priv_without_auth");
}

#[test]
fn test_normalize_blank_treats_whitespace_as_unset() {
    assert_eq!(normalize_blank(Some("".to_string())), None);
    assert_eq!(normalize_blank(Some("   ".to_string())), None);
    assert_eq!(normalize_blank(None), None);
    assert_eq!(
        normalize_blank(Some("public".to_string())).as_deref(),
        Some("public")
    );
}

#[test]
fn test_clean_snmp_text_rejects_exception_literals() {
    assert!(is_exception_literal("noSuchObject"));
    assert!(is_exception_literal(" NoSuch_Instance "));
    assert!(is_exception_literal("no-such-name"));
    assert!(is_exception_literal("endOfMibView"));
    assert!(!is_exception_literal("GigabitEthernet0/1"));
    assert_eq!(
        clean_snmp_text(Some("  ge0/0/1 ")).as_deref(),
        Some("ge0/0/1")
    );
    assert_eq!(clean_snmp_text(Some("   ")), None);
    assert_eq!(clean_snmp_text(Some("noSuchObject")), None);
    assert_eq!(clean_snmp_text(None), None);
}

fn test_target() -> SocketAddr {
    "192.0.2.10:161"
        .parse()
        .unwrap_or_else(|e| panic!("测试地址解析失败: {e}"))
}

#[test]
fn test_format_snmp_error_variants() {
    let timeout = Error::Timeout {
        target: test_target(),
        elapsed: Duration::from_secs(5),
        retries: 3,
    };
    let m = format_snmp_error(Box::new(timeout));
    assert_eq!(m.key(), "server.snmp.error.timeout");
    assert!(m.params().is_empty(), "timeout 无参数");

    let network = Error::Network {
        target: test_target(),
        source: std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused"),
    };
    let m = format_snmp_error(Box::new(network));
    assert_eq!(m.key(), "server.snmp.error.network");
    assert!(
        m.log_string().contains("192.0.2.10:161"),
        "detail 应含目标地址: {m:?}"
    );

    let snmp_err = Error::Snmp {
        target: test_target(),
        status: ErrorStatus::NoSuchName,
        index: 2,
        oid: None,
        metadata: Box::new(ResponseMetadata::default()),
    };
    let m = format_snmp_error(Box::new(snmp_err));
    assert_eq!(m.key(), "server.snmp.error.protocol");
    assert!(
        m.log_string().contains("NoSuchName"),
        "detail 应含错误状态: {m:?}"
    );

    let auth_err = Error::Auth {
        target: test_target(),
    };
    assert_eq!(
        format_snmp_error(Box::new(auth_err)).key(),
        "server.snmp.error.auth_failed"
    );

    let malformed = Error::MalformedResponse {
        target: test_target(),
    };
    assert_eq!(
        format_snmp_error(Box::new(malformed)).key(),
        "server.snmp.error.response_malformed"
    );

    let aborted = Error::WalkAborted {
        target: test_target(),
        reason: WalkAbortReason::Cycle,
    };
    let m = format_snmp_error(Box::new(aborted));
    assert_eq!(m.key(), "server.snmp.error.walk_aborted");
    assert!(
        m.log_string().contains("Cycle"),
        "detail 应含中断原因: {m:?}"
    );

    let config = Error::Config("bad config".into());
    let m = format_snmp_error(Box::new(config));
    assert_eq!(m.key(), "server.snmp.error.config");
    assert_eq!(
        m.params().first().map(|(_, v)| v.as_str()),
        Some("bad config")
    );

    let invalid_oid = Error::InvalidOid("1.2.x".into());
    let m = format_snmp_error(Box::new(invalid_oid));
    assert_eq!(m.key(), "server.snmp.error.invalid_oid");
    assert_eq!(m.params().first().map(|(_, v)| v.as_str()), Some("1.2.x"));

    let closed = Error::Closed {
        target: test_target(),
    };
    assert_eq!(
        format_snmp_error(Box::new(closed)).key(),
        "server.snmp.error.unknown"
    );
}
