use std::net::IpAddr;
use std::time::Instant;

use async_snmp::v3::{AuthProtocol, PrivProtocol};
use async_snmp::{Value, VarBind, oid};
use dashmap::DashMap;
use foims_common::config::{SnmpTrapCommunity, SnmpTrapUsmUser};

use super::cooldown::{
    CooldownKey, format_varbinds, is_in_cooldown, mark_notification_written, truncate_text,
};
use super::event::{standard_trap_name, trap_event_severity};
use super::{
    MAX_VARBINDS_TEXT_CHARS, SnmpTrapConfig, build_usm_user, parse_auth_protocol,
    parse_priv_protocol, receiver_config_changed,
};

#[test]
fn test_parse_auth_protocol() {
    // 共享解析器返回 Result；.ok() 后与旧 Option 口径对齐断言
    assert_eq!(
        parse_auth_protocol("SHA256").ok(),
        Some(AuthProtocol::Sha256)
    );
    assert_eq!(parse_auth_protocol("sha").ok(), Some(AuthProtocol::Sha1));
    assert_eq!(parse_auth_protocol("md5").ok(), Some(AuthProtocol::Md5));
    assert!(parse_auth_protocol("rc4").is_err());
    assert!(parse_auth_protocol("").is_err());
}

#[test]
fn test_parse_priv_protocol() {
    assert_eq!(parse_priv_protocol("AES").ok(), Some(PrivProtocol::Aes128));
    assert_eq!(
        parse_priv_protocol("aes256").ok(),
        Some(PrivProtocol::Aes256Blumenthal)
    );
    assert_eq!(parse_priv_protocol("3des").ok(), Some(PrivProtocol::Des3));
    assert!(parse_priv_protocol("chacha").is_err());
}

#[test]
fn test_build_usm_user_no_auth_no_priv() {
    let config = SnmpTrapUsmUser {
        username: "trapuser".to_string(),
        auth_protocol: String::new(),
        auth_password: String::new(),
        priv_protocol: String::new(),
        priv_password: String::new(),
    };
    let user = build_usm_user(&config).unwrap_or_else(|e| panic!("应为合法配置: {e}"));
    assert_eq!(user.username().as_ref(), b"trapuser");
}

#[test]
fn test_build_usm_user_priv_requires_auth() {
    let config = SnmpTrapUsmUser {
        username: "trapuser".to_string(),
        auth_protocol: String::new(),
        auth_password: String::new(),
        priv_protocol: "aes128".to_string(),
        priv_password: "privpass".to_string(),
    };
    assert!(build_usm_user(&config).is_err());
}

#[test]
fn test_build_usm_user_unknown_protocol() {
    let config = SnmpTrapUsmUser {
        username: "trapuser".to_string(),
        auth_protocol: "rot13".to_string(),
        auth_password: String::new(),
        priv_protocol: String::new(),
        priv_password: String::new(),
    };
    assert!(build_usm_user(&config).is_err());
}

#[test]
fn standard_trap_name_标准trap_oid映射() {
    assert_eq!(
        standard_trap_name("1.3.6.1.6.3.1.1.5.1"),
        Some("cold_start")
    );
    assert_eq!(standard_trap_name("1.3.6.1.6.3.1.1.5.3"), Some("link_down"));
    assert_eq!(
        standard_trap_name("1.3.6.1.6.3.1.1.5.5"),
        Some("auth_failure")
    );
    assert_eq!(
        standard_trap_name("1.3.6.1.6.3.1.1.5.7"),
        Some("enterprise_specific")
    );
    // 企业私有 OID（Cisco 前缀）无标准名
    assert_eq!(standard_trap_name("1.3.6.1.4.1.9.9.43.2.0.1"), None);
    assert_eq!(standard_trap_name("-"), None);
}

#[test]
fn trap_event_severity_按标准trap分级() {
    assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.3"), "warning");
    assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.5"), "warning");
    assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.6"), "warning");
    assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.1"), "info");
    assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.4"), "info");
    // 企业私有与未知 OID → info
    assert_eq!(trap_event_severity("1.3.6.1.4.1.9.9.43.2.0.1"), "info");
}

#[test]
fn test_format_varbinds() {
    let varbinds = vec![
        VarBind::new(oid!(1, 3, 6, 1, 2, 1, 1, 3, 0), Value::Integer(42)),
        VarBind::new(oid!(1, 3, 6, 1, 4, 1, 8072, 999), Value::Null),
    ];
    assert_eq!(
        format_varbinds(&varbinds),
        "1.3.6.1.2.1.1.3.0=42; 1.3.6.1.4.1.8072.999=NULL"
    );
    assert_eq!(format_varbinds(&[]), "");
}

#[test]
fn test_truncate_text() {
    assert_eq!(truncate_text("short", 10), "short");
    let long = "a".repeat(MAX_VARBINDS_TEXT_CHARS + 10);
    let truncated = truncate_text(&long, MAX_VARBINDS_TEXT_CHARS);
    assert_eq!(truncated.chars().count(), MAX_VARBINDS_TEXT_CHARS + 1);
    assert!(truncated.ends_with('…'));
}

#[test]
fn 冷却_成功落库后才抑制且通道相互隔离() {
    let cooldowns: DashMap<CooldownKey, Instant> = DashMap::new();
    let key = CooldownKey {
        source: "192.0.2.10".parse::<IpAddr>().expect("测试 IP 合法"),
        version: "v2c".to_string(),
        channel: b"public".to_vec(),
        kind: "trap",
        trap_oid: "1.3.6.1.6.3.1.1.5.3".to_string(),
    };
    let other_channel = CooldownKey {
        channel: b"private".to_vec(),
        ..key.clone()
    };

    assert!(!is_in_cooldown(&cooldowns, &key, 60));
    assert!(cooldowns.is_empty(), "检查阶段不得写入冷却时间");
    mark_notification_written(&cooldowns, key.clone());
    assert!(is_in_cooldown(&cooldowns, &key, 60));
    assert!(
        !is_in_cooldown(&cooldowns, &other_channel, 60),
        "不同 community/USM 用户不得共用冷却桶"
    );
}

#[test]
fn 重建指纹_仅冷却窗口变化不触发重建() {
    let base = SnmpTrapConfig {
        enabled: true,
        communities: vec![SnmpTrapCommunity {
            id: "community-1".to_string(),
            community: "public".to_string(),
            username: "核心交换机".to_string(),
        }],
        users: vec![SnmpTrapUsmUser {
            username: "trapuser".to_string(),
            auth_protocol: "sha256".to_string(),
            auth_password: "authpass".to_string(),
            priv_protocol: String::new(),
            priv_password: String::new(),
        }],
        ..SnmpTrapConfig::default()
    };

    let mut cooldown_only = base.clone();
    cooldown_only.cooldown_secs = cooldown_only.cooldown_secs.saturating_add(10);
    assert!(
        !receiver_config_changed(&base, &cooldown_only),
        "冷却窗口每包实时读取，不应触发监听器重建"
    );

    let mut port = base.clone();
    port.port = 1162;
    assert!(receiver_config_changed(&base, &port));

    let mut community = base.clone();
    community.communities[0].community = "private".to_string();
    assert!(receiver_config_changed(&base, &community));

    let mut password = base.clone();
    password.users[0].auth_password = "changed".to_string();
    assert!(
        receiver_config_changed(&base, &password),
        "USM 凭据固化在接收器实例中，变化必须重建"
    );

    let mut disabled = base.clone();
    disabled.enabled = false;
    assert!(receiver_config_changed(&base, &disabled));
}
