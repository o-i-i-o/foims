use super::sync::parse_san;
use super::*;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SanType};

#[test]
fn san解析_ipv4与ipv6优先按地址处理() {
    let Some(SanType::IpAddress(ip)) = parse_san("192.168.1.1") else {
        panic!("IPv4 应解析为 IpAddress");
    };
    assert_eq!(
        ip,
        "192.168.1.1"
            .parse::<std::net::IpAddr>()
            .unwrap_or_else(|e| panic!("解析失败: {e}"))
    );

    let Some(SanType::IpAddress(ip)) = parse_san("::1") else {
        panic!("IPv6 应解析为 IpAddress");
    };
    assert_eq!(
        ip,
        "::1"
            .parse::<std::net::IpAddr>()
            .unwrap_or_else(|e| panic!("解析失败: {e}"))
    );
}

#[test]
fn san解析_域名按dns处理() {
    let Some(SanType::DnsName(dns)) = parse_san("gw.example.com") else {
        panic!("域名应解析为 DnsName");
    };
    assert_eq!(dns.as_str(), "gw.example.com");
}

#[test]
fn san解析_空白与首尾空格() {
    // 首尾空格会被裁剪后按域名解析
    let Some(SanType::DnsName(dns)) = parse_san("  host.example.com  ") else {
        panic!("裁剪后的域名应解析为 DnsName");
    };
    assert_eq!(dns.as_str(), "host.example.com");

    assert!(parse_san("").is_none(), "空串返回 None");
    assert!(parse_san("   ").is_none(), "纯空白返回 None");
}

#[test]
fn san解析_非法输入返回none() {
    // IA5 域名仅接受 ASCII，非 ASCII 字符无法转换
    assert!(parse_san("例え.jp").is_none(), "非 ASCII 无法作为 IA5 域名");
    assert!(
        parse_san("中文.example").is_none(),
        "非 ASCII 无法作为 IA5 域名"
    );
}

/// 构造仅含 CN 的最小请求
fn minimal_request(cn: &str) -> GenerateCertRequest {
    GenerateCertRequest {
        common_name: cn.to_string(),
        organization: None,
        organizational_unit: None,
        country: None,
        state: None,
        locality: None,
        validity_days: None,
        subject_alt_names: None,
        ca_id: None,
        purpose: CertPurpose::Nginx,
    }
}

/// 构造测试用 CA 物料（证书 PEM, 私钥 PEM）
fn test_ca_material() -> (String, String) {
    let ca_key = KeyPair::generate().unwrap_or_else(|e| panic!("生成 CA 密钥失败: {e}"));
    let mut ca_params = CertificateParams::default();
    let mut ca_dn = DistinguishedName::new();
    ca_dn.push(DnType::CommonName, "FOIMS Test Root CA");
    ca_params.distinguished_name = ca_dn;
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_cert = ca_params
        .self_signed(&ca_key)
        .unwrap_or_else(|e| panic!("生成 CA 失败: {e}"));
    (ca_cert.pem(), ca_key.serialize_pem())
}

#[test]
fn 构建证书_cn写入主题且由ca签发() {
    let req = minimal_request("box.example.com");
    let out = build_leaf_cert("box.example.com", &req, 30, vec![], test_ca_material())
        .unwrap_or_else(|e| panic!("构建证书失败: {e}"));
    assert!(out.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
    assert!(out.key_pem.starts_with("-----BEGIN PRIVATE KEY-----"));

    let Some(meta) = crate::listing::parse_cert_metadata(out.cert_pem.as_bytes()) else {
        panic!("生成的证书应可解析");
    };
    assert_eq!(meta.subject_cn.as_deref(), Some("box.example.com"));
    assert_eq!(
        meta.issuer_cn.as_deref(),
        Some("FOIMS Test Root CA"),
        "叶子证书应由所选 CA 签发"
    );
    let Some(nb) = meta.not_before else {
        panic!("缺 not_before")
    };
    let Some(na) = meta.not_after else {
        panic!("缺 not_after")
    };
    let days = (na - nb).num_days();
    assert!(
        (29..=31).contains(&days),
        "有效期应为 30 天左右，实际 {days}"
    );
}

#[test]
fn 构建证书_san去重与cn回退() {
    // 无 SAN 时回退使用 CN（CN 是合法域名）
    let req = minimal_request("fallback.example.com");
    let out = build_leaf_cert(
        "fallback.example.com",
        &req,
        3650,
        vec![],
        test_ca_material(),
    )
    .unwrap_or_else(|e| panic!("构建证书失败: {e}"));
    let (sans, _) = extract_sans(&out.cert_pem);
    assert_eq!(
        sans.iter().filter(|s| s == &"fallback.example.com").count(),
        1,
        "CN 应作为回退 SAN 恰好出现一次: {sans:?}"
    );

    // 请求 SAN 与注入 SAN 合并去重
    let mut req = minimal_request("cn.example.com");
    req.subject_alt_names = Some(vec![
        "192.168.1.10".to_string(),
        "192.168.1.10".to_string(),
        "alt.example.com".to_string(),
    ]);
    let out = build_leaf_cert(
        "cn.example.com",
        &req,
        3650,
        vec![
            "alt.example.com".to_string(),
            "extra.example.com".to_string(),
        ],
        test_ca_material(),
    )
    .unwrap_or_else(|e| panic!("构建证书失败: {e}"));
    let (dns_sans, ip_sans) = extract_sans(&out.cert_pem);
    assert_eq!(
        dns_sans
            .iter()
            .filter(|s| s.as_str() == "alt.example.com")
            .count(),
        1,
        "重复 SAN 应去重"
    );
    assert!(
        dns_sans.contains(&"extra.example.com".to_string()),
        "注入的 SAN 应保留: {dns_sans:?}"
    );
    assert!(
        ip_sans.iter().any(|b| b.as_slice() == [192, 168, 1, 10]),
        "IP SAN 应保留: {ip_sans:?}"
    );
}

/// 从 PEM 证书中提取 SAN，返回 (DNS 名称列表, IP 地址字节列表)
fn extract_sans(cert_pem: &str) -> (Vec<String>, Vec<Vec<u8>>) {
    let pems = pem::parse_many(cert_pem.as_bytes()).unwrap_or_default();
    let Some(block) = pems.iter().find(|p| p.tag() == "CERTIFICATE") else {
        panic!("应包含证书块");
    };
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(block.contents()) else {
        panic!("证书应可解析");
    };
    let Ok(Some(san_ext)) = cert.subject_alternative_name() else {
        return (Vec::new(), Vec::new());
    };
    let mut dns = Vec::new();
    let mut ips = Vec::new();
    for gn in &san_ext.value.general_names {
        match gn {
            x509_parser::extensions::GeneralName::DNSName(d) => dns.push(d.to_string()),
            x509_parser::extensions::GeneralName::IPAddress(b) => ips.push(b.to_vec()),
            _ => {}
        }
    }
    (dns, ips)
}

/// 私钥写入临时目录：内容一致且权限为 0600，测试后清理
#[test]
fn 写入私钥文件_内容与权限() {
    let (dir, key_path) = temp_key_dir("write");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("构造测试运行时失败: {e}"));
    rt.block_on(write_key_file(&key_path, "SECRET-KEY-CONTENT"))
        .unwrap_or_else(|e| panic!("写入私钥失败: {e}"));

    let content =
        std::fs::read_to_string(&key_path).unwrap_or_else(|e| panic!("读取私钥失败: {e}"));
    assert_eq!(content, "SECRET-KEY-CONTENT");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path)
            .unwrap_or_else(|e| panic!("读取元数据失败: {e}"))
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "私钥应仅属主可读写");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 构造进程 + 线程唯一的临时目录与私钥路径
fn temp_key_dir(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "foims_x509_{tag}_test_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let key_path = dir.join("test.key");
    (dir, key_path)
}

/// 构造单线程 tokio 运行时（本 crate 的 tokio 未启用 macros 特性）
fn with_runtime<F: std::future::Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("构造测试运行时失败: {e}"));
    rt.block_on(fut)
}

/// 覆盖写入：已存在文件先删除后以 0600 新建，内容更新且权限不变
#[test]
fn 写入私钥文件_覆盖已存在文件() {
    let (dir, key_path) = temp_key_dir("overwrite");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));

    with_runtime(async {
        write_key_file(&key_path, "OLD")
            .await
            .unwrap_or_else(|e| panic!("首次写入失败: {e}"));
        write_key_file(&key_path, "NEW")
            .await
            .unwrap_or_else(|e| panic!("覆盖写入失败: {e}"));
    });

    let content =
        std::fs::read_to_string(&key_path).unwrap_or_else(|e| panic!("读取私钥失败: {e}"));
    assert_eq!(content, "NEW");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path)
            .unwrap_or_else(|e| panic!("读取元数据失败: {e}"))
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "覆盖后仍应仅属主可读写");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// 请求校验：CN 长度、组织长度、SAN 条数与单条长度、国家代码（trim 后）
#[test]
fn 生成请求校验_长度与国家代码() {
    let mut req = minimal_request("gw.example.com");
    assert!(validate_generate_request(&req).is_ok());

    // CN 空 / 超 64 字符
    req.common_name = "   ".to_string();
    assert!(validate_generate_request(&req).is_err(), "空 CN 应被拒绝");
    req.common_name = "C".repeat(65);
    assert!(validate_generate_request(&req).is_err(), "超长 CN 应被拒绝");
    req.common_name = "C".repeat(64);
    assert!(validate_generate_request(&req).is_ok(), "64 字符 CN 应合法");

    // 组织超 64 字符
    req.organization = Some("O".repeat(65));
    assert!(validate_generate_request(&req).is_err());
    req.organization = Some("O".repeat(64));
    assert!(validate_generate_request(&req).is_ok());

    // 国家代码 trim 后长度必须为 2（与 CA 侧统一口径）
    req.country = Some(" C ".to_string());
    assert!(
        validate_generate_request(&req).is_err(),
        "trim 后 1 位应被拒绝"
    );
    req.country = Some(" CN".to_string());
    assert!(
        validate_generate_request(&req).is_ok(),
        "trim 后 2 位应合法"
    );

    // SAN 条数与单条长度
    req.country = None;
    req.subject_alt_names = Some(vec!["a.example.com".to_string(); 101]);
    assert!(
        validate_generate_request(&req).is_err(),
        "超过 100 条 SAN 应被拒绝"
    );
    req.subject_alt_names = Some(vec!["a.example.com".to_string(); 100]);
    assert!(validate_generate_request(&req).is_ok(), "100 条 SAN 应合法");
    req.subject_alt_names = Some(vec!["s".repeat(254)]);
    assert!(
        validate_generate_request(&req).is_err(),
        "单条超 253 字符应被拒绝"
    );
    req.subject_alt_names = Some(vec!["s".repeat(253)]);
    assert!(
        validate_generate_request(&req).is_ok(),
        "单条 253 字符应合法"
    );
}

/// SAN 全部无效且 CN 不可作为 SAN 时拒绝生成（不再产出无 SAN 的废证书）
#[test]
fn 构建证书_san全部无效且cn不可用时拒绝() {
    // CN 与全部 SAN 均为非 ASCII（IA5 域名不可编码，parse_san 返回 None）
    let cn = "例えサーバー";
    let mut req = minimal_request(cn);
    req.subject_alt_names = Some(vec!["例え.jp".to_string(), "中文.example".to_string()]);
    let err = build_leaf_cert(cn, &req, 365, vec![], test_ca_material())
        .err()
        .unwrap_or_else(|| panic!("无可用 SAN 应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.san_invalid")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

/// 真实独占写入路径遇到证书或私钥冲突时，使用 cert_stem_for 追加序号，
/// 并清理冲突尝试中已创建的另一半文件。
#[test]
fn 证书对写入_冲突时通过真实函数追加序号() {
    let dir = std::env::temp_dir().join(format!(
        "foims_x509_stem_test_{}_{}",
        std::process::id(),
        uuid_like_test_suffix()
    ));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
    let dir_str = dir.to_string_lossy().to_string();
    let timestamp = 1_761_234_567_890i64;
    TEST_TIMESTAMP.with(|value| value.set(Some(timestamp)));
    let prefix = "nginx_";
    let first_stem = crate::cert_stem_for(prefix, timestamp, 0);
    let second_stem = crate::cert_stem_for(prefix, timestamp, 1);

    // 预占首个私钥，真实写入函数应跳过该 stem 并使用序号 1。
    std::fs::write(dir.join(format!("{first_stem}.key")), b"old-key")
        .unwrap_or_else(|e| panic!("占位私钥写入失败: {e}"));

    let first_path = with_runtime(write_cert_pair_exclusive(
        &dir_str, prefix, "CERT-A", "KEY-A",
    ))
    .unwrap_or_else(|e| panic!("首次真实写入失败: {e}"));
    assert_eq!(
        first_path.file_stem().and_then(|name| name.to_str()),
        Some(second_stem.as_str())
    );
    assert_eq!(
        std::fs::read_to_string(first_path.with_extension("key"))
            .unwrap_or_else(|e| panic!("读取第一把私钥失败: {e}")),
        "KEY-A"
    );

    // 同时间戳再次写入时序号 1 已占用，应重试到序号 2 且不覆盖旧物料。
    let second_path = with_runtime(write_cert_pair_exclusive(
        &dir_str, prefix, "CERT-B", "KEY-B",
    ))
    .unwrap_or_else(|e| panic!("第二次真实写入失败: {e}"));
    assert_ne!(first_path, second_path);
    assert_eq!(
        std::fs::read_to_string(first_path.with_extension("key"))
            .unwrap_or_else(|e| panic!("重读第一把私钥失败: {e}")),
        "KEY-A"
    );
    assert_eq!(
        std::fs::read_to_string(second_path.with_extension("key"))
            .unwrap_or_else(|e| panic!("读取第二把私钥失败: {e}")),
        "KEY-B"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(format!("{first_stem}.key")))
            .unwrap_or_else(|e| panic!("读取占位私钥失败: {e}")),
        "old-key",
        "冲突文件不得被覆盖"
    );

    TEST_TIMESTAMP.with(|value| value.set(None));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 测试目录唯一后缀，避免并行测试线程 ID 复用造成互相干扰。
fn uuid_like_test_suffix() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    nanos + u128::from(SEQ.fetch_add(1, Ordering::Relaxed))
}

#[test]
fn 生成请求_serde缺省字段为none() {
    let req: GenerateCertRequest = serde_json::from_str(r#"{"common_name": "only.example.com"}"#)
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(req.common_name, "only.example.com");
    assert!(req.organization.is_none());
    assert!(req.validity_days.is_none());
    assert!(req.subject_alt_names.is_none());
    assert!(req.ca_id.is_none(), "ca_id 缺省为 None");
    assert_eq!(req.purpose, CertPurpose::Nginx, "purpose 缺省为 nginx");
}

/// EKU 按用途签发：nginx → ServerAuth，agent → ClientAuth
#[test]
fn 构建证书_eku随用途变化() {
    let extract_eku = |cert_pem: &str| -> (bool, bool) {
        let pems = pem::parse_many(cert_pem.as_bytes()).unwrap_or_default();
        let block = pems
            .iter()
            .find(|p| p.tag() == "CERTIFICATE")
            .unwrap_or_else(|| panic!("应包含证书块"));
        let (_, cert) = x509_parser::parse_x509_certificate(block.contents())
            .unwrap_or_else(|e| panic!("证书解析失败: {e}"));
        let eku = cert
            .extended_key_usage()
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("应含 EKU 扩展"));
        (eku.value.server_auth, eku.value.client_auth)
    };

    let req = minimal_request("web.example.com");
    let out = build_leaf_cert("web.example.com", &req, 365, vec![], test_ca_material())
        .unwrap_or_else(|e| panic!("构建证书失败: {e}"));
    let (server_auth, client_auth) = extract_eku(&out.cert_pem);
    assert!(server_auth, "nginx 用途应含 ServerAuth EKU");
    assert!(!client_auth, "nginx 用途不应含 ClientAuth EKU");

    let mut req = minimal_request("agent.example.com");
    req.purpose = CertPurpose::Agent;
    let out = build_leaf_cert("agent.example.com", &req, 365, vec![], test_ca_material())
        .unwrap_or_else(|e| panic!("构建证书失败: {e}"));
    let (server_auth, client_auth) = extract_eku(&out.cert_pem);
    assert!(!server_auth, "agent 用途不应含 ServerAuth EKU");
    assert!(client_auth, "agent 用途应含 ClientAuth EKU");
}

/// CA 签发路径：叶子证书的签发者应为 CA 的 CN
#[test]
fn 构建证书_ca签发叶子() {
    let (ca_cert_pem, ca_key_pem) = test_ca_material();

    let req = minimal_request("leaf.example.com");
    let out = build_leaf_cert(
        "leaf.example.com",
        &req,
        365,
        vec![],
        (ca_cert_pem, ca_key_pem),
    )
    .unwrap_or_else(|e| panic!("构建证书失败: {e}"));

    let Some(meta) = crate::listing::parse_cert_metadata(out.cert_pem.as_bytes()) else {
        panic!("生成的证书应可解析");
    };
    assert_eq!(meta.subject_cn.as_deref(), Some("leaf.example.com"));
    assert_eq!(
        meta.issuer_cn.as_deref(),
        Some("FOIMS Test Root CA"),
        "叶子证书应由 CA 签发"
    );
}
