use super::validate::{certificate_ders, validate_leaf_extensions, verify_chain_with_ca};
use super::*;

fn pem_bytes(tag: &str) -> Vec<u8> {
    format!("-----BEGIN {tag}-----\nSGVsbG8=\n-----END {tag}-----\n").into_bytes()
}

#[test]
fn 证书标签判定_仅精确匹配certificate() {
    assert!(is_certificate_tag("CERTIFICATE"));
    assert!(!is_certificate_tag("certificate"), "大小写敏感");
    assert!(!is_certificate_tag("X509 CERTIFICATE"));
}

#[test]
fn 私钥标签判定_匹配各类private_key() {
    assert!(is_private_key_tag("PRIVATE KEY"));
    assert!(is_private_key_tag("RSA PRIVATE KEY"));
    assert!(is_private_key_tag("EC PRIVATE KEY"));
    assert!(is_private_key_tag("ENCRYPTED PRIVATE KEY"));
    assert!(!is_private_key_tag("PUBLIC KEY"));
}

#[test]
fn pem块检测_按标签谓词判定() {
    let cert = pem_bytes("CERTIFICATE");
    assert!(has_pem_block(&cert, is_certificate_tag));
    assert!(!has_pem_block(&cert, is_private_key_tag));

    let key = pem_bytes("RSA PRIVATE KEY");
    assert!(has_pem_block(&key, is_private_key_tag));
    assert!(!has_pem_block(&key, is_certificate_tag));
}

#[test]
fn pem块检测_非pem数据返回false() {
    assert!(!has_pem_block(b"garbage data", is_certificate_tag));
    assert!(!has_pem_block(b"", is_certificate_tag));
}

fn with_runtime<F: std::future::Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("构造测试运行时失败: {e}"));
    rt.block_on(fut)
}

/// 临时目录在测试结束后清理，唯一后缀避免并行测试冲突。
fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "foims_x509_{tag}_{}_{}",
        std::process::id(),
        uuid_like_suffix()
    ));
    std::fs::create_dir_all(&path).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
    path
}

fn uuid_like_suffix() -> u128 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        + u128::from(SEQ.fetch_add(1, Ordering::Relaxed))
}

/// 生成 CA 与由其签发的 nginx 叶子。
fn ca_and_leaf() -> (String, String, String, String) {
    let ca_key = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成 CA 密钥失败: {e}"));
    let mut ca_params = rcgen::CertificateParams::default();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    ca_params.distinguished_name =
        crate::ca::build_dn_fields("Test Root CA", None, None, None, None, None);
    let ca_cert = ca_params
        .self_signed(&ca_key)
        .unwrap_or_else(|e| panic!("生成 CA 失败: {e}"));

    let leaf_key = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成叶子密钥失败: {e}"));
    let mut leaf_params = rcgen::CertificateParams::default();
    leaf_params.distinguished_name =
        crate::ca::build_dn_fields("leaf.example.com", None, None, None, None, None);
    leaf_params.subject_alt_names = vec![rcgen::SanType::DnsName(
        "leaf.example.com"
            .try_into()
            .unwrap_or_else(|e| panic!("SAN 无效: {e}")),
    )];
    leaf_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let ca_key_pem = ca_key.serialize_pem();
    let issuer = rcgen::Issuer::from_ca_cert_pem(&ca_cert.pem(), ca_key)
        .unwrap_or_else(|e| panic!("构造签发者失败: {e}"));
    let leaf_cert = leaf_params
        .signed_by(&leaf_key, &issuer)
        .unwrap_or_else(|e| panic!("签发叶子失败: {e}"));
    (
        ca_cert.pem(),
        ca_key_pem,
        leaf_cert.pem(),
        leaf_key.serialize_pem(),
    )
}

async fn import_without_site_ca(
    request: CertificateImportRequest,
) -> Result<PathBuf, CertManagerError> {
    let dir = temp_dir("validation-isolated");
    let cert_dir = dir.join("certs");
    let result =
        import_certificate_to_paths(request, &cert_dir, dir.join("ca.pem"), dir.join("ca.key"))
            .await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn request(cert_pem: Vec<u8>, key_pem: Vec<u8>) -> CertificateImportRequest {
    CertificateImportRequest {
        cert_pem,
        key_pem,
        ca_pem: None,
        purpose: CertPurpose::Nginx,
        expected_hostnames: Vec::new(),
    }
}

#[test]
fn 导入_空输入返回校验错误() {
    let err = with_runtime(import_without_site_ca(request(vec![], vec![])))
        .err()
        .unwrap_or_else(|| panic!("空输入应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.cert_file_missing")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

#[test]
fn 导入_私钥格式非法返回校验错误() {
    let cert = pem_bytes("CERTIFICATE");
    let bad_key = pem_bytes("NOTE");
    let err = with_runtime(import_without_site_ca(request(cert, bad_key)))
        .err()
        .unwrap_or_else(|| panic!("非法私钥应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.cert_file_invalid")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

#[test]
fn 导入_证书不可解析返回校验错误() {
    let cert = pem_bytes("CERTIFICATE");
    let key = pem_bytes("PRIVATE KEY");
    let err = with_runtime(import_without_site_ca(request(cert, key)))
        .err()
        .unwrap_or_else(|| panic!("不可解析证书应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.cert_file_invalid")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

fn real_cert_pem() -> (String, String) {
    let key_pair = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let mut params = rcgen::CertificateParams::default();
    let mut dn = rcgen::DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "import.example.com");
    params.distinguished_name = dn;
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params
        .self_signed(&key_pair)
        .unwrap_or_else(|e| panic!("生成证书失败: {e}"));
    (cert.pem(), key_pair.serialize_pem())
}

#[test]
fn 导入_假私钥被拒绝() {
    let (cert, _) = real_cert_pem();
    let fake_key = pem_bytes("PRIVATE KEY");
    let err = with_runtime(import_without_site_ca(request(cert.into_bytes(), fake_key)))
        .err()
        .unwrap_or_else(|| panic!("假私钥应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.cert_file_invalid")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

#[test]
fn 导入_私钥与证书公钥不匹配被拒绝() {
    let (cert, _) = real_cert_pem();
    let other_key = rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成密钥失败: {e}"));
    let err = with_runtime(import_without_site_ca(request(
        cert.into_bytes(),
        other_key.serialize_pem().into_bytes(),
    )))
    .err()
    .unwrap_or_else(|| panic!("错配私钥应被拒绝"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.cert_file_invalid")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

#[test]
fn 导入_校验失败保持旧ca与旧证书不变() {
    with_runtime(async {
        let dir = temp_dir("validate-atomic");
        let cert_dir = dir.join("certs");
        let ca_dir = dir.join("ca");
        std::fs::create_dir_all(&cert_dir).unwrap_or_else(|e| panic!("建证书目录失败: {e}"));
        std::fs::create_dir_all(&ca_dir).unwrap_or_else(|e| panic!("建 CA 目录失败: {e}"));
        let ca_cert_path = ca_dir.join("ca.pem");
        let ca_key_path = ca_dir.join("ca.key");
        std::fs::write(&ca_cert_path, b"OLD-CA-CERT")
            .unwrap_or_else(|e| panic!("写旧 CA 证书失败: {e}"));
        std::fs::write(&ca_key_path, b"OLD-CA-KEY")
            .unwrap_or_else(|e| panic!("写旧 CA 私钥失败: {e}"));
        let old_leaf = cert_dir.join("nginx_old_cert.pem");
        let old_leaf_key = cert_dir.join("nginx_old_cert.key");
        std::fs::write(&old_leaf, b"OLD-LEAF-CERT")
            .unwrap_or_else(|e| panic!("写旧叶子证书失败: {e}"));
        std::fs::write(&old_leaf_key, b"OLD-LEAF-KEY")
            .unwrap_or_else(|e| panic!("写旧叶子私钥失败: {e}"));

        let (new_ca, _, leaf, _) = ca_and_leaf();
        let wrong_key = rcgen::KeyPair::generate()
            .unwrap_or_else(|e| panic!("生成错配私钥失败: {e}"))
            .serialize_pem();
        let request = CertificateImportRequest {
            cert_pem: leaf.into_bytes(),
            key_pem: wrong_key.into_bytes(),
            ca_pem: Some(new_ca.into_bytes()),
            purpose: CertPurpose::Nginx,
            expected_hostnames: vec!["leaf.example.com".to_string()],
        };
        let result = import_certificate_to_paths(
            request,
            &cert_dir,
            ca_cert_path.clone(),
            ca_key_path.clone(),
        )
        .await;
        assert!(result.is_err(), "错配私钥必须在校验阶段拒绝");

        assert_eq!(
            std::fs::read(&ca_cert_path).unwrap_or_else(|e| panic!("重读 CA 失败: {e}")),
            b"OLD-CA-CERT"
        );
        assert_eq!(
            std::fs::read(&ca_key_path).unwrap_or_else(|e| panic!("重读 CA 私钥失败: {e}")),
            b"OLD-CA-KEY",
            "校验成功前不得删除旧 CA 私钥"
        );
        assert_eq!(
            std::fs::read(&old_leaf).unwrap_or_else(|e| panic!("重读旧叶子失败: {e}")),
            b"OLD-LEAF-CERT"
        );
        assert_eq!(
            std::fs::read(&old_leaf_key).unwrap_or_else(|e| panic!("重读旧叶子私钥失败: {e}")),
            b"OLD-LEAF-KEY"
        );
        let files = std::fs::read_dir(&cert_dir)
            .unwrap_or_else(|e| panic!("扫描证书目录失败: {e}"))
            .count();
        assert_eq!(files, 2, "失败导入不得留下新证书或新私钥");

        std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理临时目录失败: {e}"));
    });
}

#[test]
fn 链校验_附带错误ca时拒绝且不得被包内root绕过() {
    let (ca_pem, _, leaf, _) = ca_and_leaf();
    let (wrong_ca, _, _, _) = ca_and_leaf();
    let mut chain_with_root = leaf.into_bytes();
    chain_with_root.extend_from_slice(ca_pem.as_bytes());
    let ders =
        certificate_ders(&chain_with_root).unwrap_or_else(|e| panic!("解析证书链失败: {e:?}"));
    assert!(
        verify_chain_with_ca(&ders, wrong_ca.as_bytes()).is_err(),
        "附带 CA 与叶子签发者不一致时必须拒绝"
    );
    // 正确 CA 可作为信任锚；私钥匹配与用途在完整导入中另行检查。
    assert!(verify_chain_with_ca(&ders, ca_pem.as_bytes()).is_ok());
}

#[test]
fn 导入_成功后才替换ca并删除旧ca私钥() {
    with_runtime(async {
        let dir = temp_dir("commit-success");
        let cert_dir = dir.join("certs");
        let ca_dir = dir.join("ca");
        std::fs::create_dir_all(&cert_dir).unwrap_or_else(|e| panic!("建证书目录失败: {e}"));
        std::fs::create_dir_all(&ca_dir).unwrap_or_else(|e| panic!("建 CA 目录失败: {e}"));
        let ca_cert_path = ca_dir.join("ca.pem");
        let ca_key_path = ca_dir.join("ca.key");
        std::fs::write(&ca_cert_path, b"OLD-CA-CERT")
            .unwrap_or_else(|e| panic!("写旧 CA 证书失败: {e}"));
        std::fs::write(&ca_key_path, b"OLD-CA-KEY")
            .unwrap_or_else(|e| panic!("写旧 CA 私钥失败: {e}"));

        let (new_ca, _, leaf, leaf_key) = ca_and_leaf();
        let request = CertificateImportRequest {
            cert_pem: leaf.clone().into_bytes(),
            key_pem: leaf_key.into_bytes(),
            ca_pem: Some(new_ca.clone().into_bytes()),
            purpose: CertPurpose::Nginx,
            expected_hostnames: vec!["leaf.example.com".to_string()],
        };
        let cert_path = import_certificate_to_paths(
            request,
            &cert_dir,
            ca_cert_path.clone(),
            ca_key_path.clone(),
        )
        .await
        .unwrap_or_else(|e| panic!("合法导入应成功: {e}"));
        assert_eq!(
            std::fs::read(&ca_cert_path).unwrap_or_else(|e| panic!("重读 CA 失败: {e}")),
            new_ca.as_bytes()
        );
        assert!(!ca_key_path.exists(), "cert-only CA 不得残留旧私钥");
        assert_eq!(
            std::fs::read(&cert_path).unwrap_or_else(|e| panic!("重读叶子失败: {e}")),
            leaf.as_bytes()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(cert_path.with_extension("key"))
                .unwrap_or_else(|e| panic!("读私钥权限失败: {e}"))
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理临时目录失败: {e}"));
    });
}

#[test]
fn 用途与主机名_不符合时拒绝() {
    let (cert, key) = real_cert_pem();
    let der = crate::first_certificate_der(cert.as_bytes())
        .unwrap_or_else(|e| panic!("提取证书失败: {e}"));
    let parsed = crate::parse_certificate_der(&der).unwrap_or_else(|| panic!("解析证书失败"));
    assert!(validate_leaf_extensions(&parsed, CertPurpose::Agent, &[]).is_err());
    assert!(
        validate_leaf_extensions(
            &parsed,
            CertPurpose::Nginx,
            &["other.example.com".to_string()]
        )
        .is_err()
    );
    assert!(
        validate_leaf_extensions(
            &parsed,
            CertPurpose::Nginx,
            &["import.example.com".to_string()]
        )
        .is_err(),
        "仅 CN 不能替代 SAN 主机名"
    );
    drop(key);
}
