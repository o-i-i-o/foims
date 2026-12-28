use super::*;
use rcgen::{BasicConstraints, DnType, IsCa};

/// 构造最小 CA 生成请求
fn ca_request(cn: &str) -> GenerateCaRequest {
    GenerateCaRequest {
        common_name: cn.to_string(),
        organization: None,
        organizational_unit: None,
        country: None,
        state: None,
        locality: None,
        validity_days: Some(30),
    }
}

#[test]
fn ca请求_serde缺省字段为none() {
    let req: GenerateCaRequest = serde_json::from_str(r#"{"common_name": "FOIMS Root CA"}"#)
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(req.common_name, "FOIMS Root CA");
    assert!(req.validity_days.is_none());
}

/// CA 属性校验：叶子证书（无 BasicConstraints CA:TRUE）应被拒绝
#[test]
fn ca校验_非ca证书被拒绝() {
    let key_pair = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "leaf.example.com");
    params.distinguished_name = dn;
    let leaf = params
        .self_signed(&key_pair)
        .unwrap_or_else(|e| panic!("生成证书失败: {e}"));

    assert!(
        validate_ca(leaf.pem().as_bytes(), None).is_err(),
        "叶子证书不应通过 CA 校验"
    );
}

/// CA 属性校验：显式 CA:TRUE 证书应通过
#[test]
fn ca校验_ca证书通过() {
    let key_pair = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "Test Root CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = params
        .self_signed(&key_pair)
        .unwrap_or_else(|e| panic!("生成证书失败: {e}"));

    assert!(validate_ca(ca.pem().as_bytes(), None).is_ok());
}

/// CA 有效期校验：已过期的 CA 应被拒绝
#[test]
fn ca校验_过期ca被拒绝() {
    let key_pair = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "Expired Root CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(10);
    params.not_after = now - time::Duration::days(1);
    let ca = params
        .self_signed(&key_pair)
        .unwrap_or_else(|e| panic!("生成证书失败: {e}"));

    let err = validate_ca(ca.pem().as_bytes(), None)
        .err()
        .unwrap_or_else(|| panic!("过期 CA 应被拒绝"));
    match err {
        CertManagerError::Validation(m) => assert_eq!(m.key(), "server.certificate.ca_invalid"),
        other => panic!("应为校验错误，实际 {other}"),
    }
}

/// CA 请求校验：CN 长度、组织长度、国家代码 trim 后判长度
#[test]
fn ca请求校验_长度与国家代码() {
    let mut req = ca_request("FOIMS Root CA");
    assert!(validate_generate_ca_request(&req).is_ok());

    req.common_name = "C".repeat(65);
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "超长 CN 应被拒绝"
    );
    req.common_name = "C".repeat(64);
    assert!(validate_generate_ca_request(&req).is_ok());

    req.organization = Some("O".repeat(65));
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "超长组织应被拒绝"
    );
    req.organization = Some("O".repeat(64));
    assert!(validate_generate_ca_request(&req).is_ok());

    // OU / state / locality 同样限 64 字符
    req.organizational_unit = Some("OU".repeat(33));
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "超长 OU 应被拒绝"
    );
    req.organizational_unit = Some("OU".repeat(32));
    assert!(
        validate_generate_ca_request(&req).is_ok(),
        "64 字符 OU 应合法"
    );

    req.state = Some("S".repeat(65));
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "超长州/省应被拒绝"
    );
    req.state = Some("S".repeat(64));
    assert!(validate_generate_ca_request(&req).is_ok());

    req.locality = Some("L".repeat(65));
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "超长城市应被拒绝"
    );
    req.locality = Some("L".repeat(64));
    assert!(validate_generate_ca_request(&req).is_ok());

    // country 先 trim 再判长度（与 generate.rs 统一口径）
    req.country = Some(" C ".to_string());
    assert!(
        validate_generate_ca_request(&req).is_err(),
        "trim 后 1 位应被拒绝"
    );
    req.country = Some("CN ".to_string());
    assert!(
        validate_generate_ca_request(&req).is_ok(),
        "trim 后 2 位应合法"
    );
}

/// 私钥与证书公钥匹配校验：另一把钥匙应被拒绝
#[test]
fn 私钥匹配_错配私钥被拒绝() {
    let ca_key = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "Match Root CA");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = params
        .self_signed(&ca_key)
        .unwrap_or_else(|e| panic!("生成证书失败: {e}"));
    let ca_pem = ca.pem();

    assert!(validate_ca(ca_pem.as_bytes(), Some(&ca_key.serialize_pem())).is_ok());

    let other_key = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    assert!(validate_ca(ca_pem.as_bytes(), Some(&other_key.serialize_pem())).is_err());
}

/// 构造临时 CA 目标与所在目录。
fn temp_ca_path(tag: &str) -> (PathBuf, PathBuf) {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "foims_x509_ca_{tag}_{}_{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("建临时 CA 目录失败: {e}"));
    (dir.join("missing-ca.pem"), dir)
}

#[tokio::test]
async fn ca读取_not_found与io错误分类() {
    let (missing, dir) = temp_ca_path("read-classify");
    let result = read_ca_cert_at(&missing)
        .await
        .unwrap_or_else(|e| panic!("NotFound 应映射为 Ok(None): {e}"));
    assert!(result.is_none());

    // 路径是目录时读取返回 IsADirectory，属于非 NotFound 的 IO 故障。
    let io_error = read_ca_cert_at(&dir).await;
    match io_error {
        Err(CertManagerError::Internal(message)) => {
            assert_eq!(message.key(), "server.certificate.read_failed");
        }
        other => panic!("IO 错误必须返回 Internal，实际 {other:?}"),
    }
    std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理目录失败: {e}"));
}

#[tokio::test]
async fn ca提交_原子写成功且失败清理临时文件() {
    let (target, dir) = temp_ca_path("atomic-write");
    std::fs::write(&target, b"old").unwrap_or_else(|e| panic!("写旧 CA 失败: {e}"));
    crate::write_atomic_file(
        target.clone(),
        b"new".to_vec(),
        "server.certificate.write_failed",
    )
    .await
    .unwrap_or_else(|e| panic!("原子写成功路径失败: {e}"));
    assert_eq!(
        std::fs::read(&target).unwrap_or_else(|e| panic!("重读 CA 失败: {e}")),
        b"new"
    );

    // 目标为目录时 rename 必然失败，common 应清理本次临时文件。
    let failed_target = dir.join("target-is-dir");
    std::fs::create_dir(&failed_target).unwrap_or_else(|e| panic!("建目录失败: {e}"));
    let result = crate::write_atomic_file(
        failed_target,
        b"payload".to_vec(),
        "server.certificate.write_failed",
    )
    .await;
    assert!(result.is_err());
    let temp_files = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("扫描临时目录失败: {e}"))
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .count();
    assert_eq!(temp_files, 0, "失败后不得残留临时文件");
    std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理目录失败: {e}"));
}

#[test]
fn dn组装_六字段trim并过滤空白() {
    let dn = build_dn_fields(
        "  CN  ",
        Some("  Org  "),
        Some("   "),
        Some(" CN "),
        Some(" State "),
        Some(""),
    );
    let values: Vec<(DnType, String)> = dn
        .iter()
        .map(|(dn_type, value)| (dn_type.clone(), format!("{value:?}")))
        .collect();
    assert_eq!(values.len(), 4, "空白 OU 与 locality 不应写入: {values:?}");
    assert!(values.iter().any(|(kind, value)| {
        *kind == DnType::CommonName && value.contains("CN") && !value.contains("  CN")
    }));
    assert!(
        values
            .iter()
            .any(|(kind, value)| { *kind == DnType::OrganizationName && value.contains("Org") })
    );
    assert!(
        !values
            .iter()
            .any(|(kind, _)| *kind == DnType::OrganizationalUnitName)
    );
    assert!(!values.iter().any(|(kind, _)| *kind == DnType::LocalityName));
}
