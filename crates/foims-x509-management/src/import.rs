//! 证书导入：先在内存中完成证书链、用途、主机名与私钥匹配校验，
//! 再独占写入新证书对；可选站点 CA 在全部校验通过后统一提交。
//!
//! 多文件提交不是文件系统事务：CA 原子替换与新证书创建之间若发生
//! 进程崩溃，可能只完成其中一步。实现保证任何校验失败都发生在写入前，
//! 且旧 CA 证书/私钥不会在验证成功前被删除。

use std::path::PathBuf;

use foims_common::msg;
use x509_parser::certificate::X509Certificate;
use x509_parser::extensions::GeneralName;

use crate::IMPORTED_CERTS_DIR;
use crate::error::CertManagerError;
use crate::generate::write_cert_pair_exclusive;
use crate::listing::CertPurpose;

/// 一次证书导入的完整输入。`ca_pem` 为可选的站点根 CA 证书；
/// `expected_hostnames` 非空时，nginx 证书必须覆盖其中每个名称。
#[derive(Debug)]
pub struct CertificateImportRequest {
    pub cert_pem: Vec<u8>,
    pub key_pem: Vec<u8>,
    pub ca_pem: Option<Vec<u8>>,
    pub purpose: CertPurpose,
    pub expected_hostnames: Vec<String>,
}

/// 校验 PEM 数据中包含指定标签的块。
fn has_pem_block(data: &[u8], tag_pred: fn(&str) -> bool) -> bool {
    match pem::parse_many(data) {
        Ok(pems) => pems.iter().any(|p| tag_pred(p.tag())),
        Err(_) => false,
    }
}

fn is_certificate_tag(tag: &str) -> bool {
    tag == "CERTIFICATE"
}

fn is_private_key_tag(tag: &str) -> bool {
    tag.contains("PRIVATE KEY")
}

fn invalid_cert() -> CertManagerError {
    CertManagerError::Validation(msg("server.certificate.cert_file_invalid"))
}

fn invalid_chain() -> CertManagerError {
    // 复用已有前端文案，避免底层链校验错误变成未翻译的新消息键。
    CertManagerError::Validation(
        msg("server.certificate.cert_file_invalid").with("reason", "cert_chain_invalid"),
    )
}

/// 收集 PEM 中的全部 DER 证书。第一张按叶子证书处理，其余作为中间 CA。
fn certificate_ders(pem_bytes: &[u8]) -> Result<Vec<Vec<u8>>, CertManagerError> {
    let blocks = pem::parse_many(pem_bytes).map_err(|_| invalid_cert())?;
    let ders: Vec<Vec<u8>> = blocks
        .iter()
        .filter(|block| block.tag() == "CERTIFICATE")
        .map(|block| block.contents().to_vec())
        .collect();
    if ders.is_empty() {
        return Err(invalid_cert());
    }
    for der in &ders {
        if crate::parse_certificate_der(der).is_none() {
            return Err(invalid_cert());
        }
    }
    Ok(ders)
}

/// 校验叶子不是 CA，并检查有效期、用途扩展及调用方要求的主机名。
///
/// EKU 存在时必须包含当前用途；未写 EKU 时沿用 TLS 的“不限制用途”
/// 语义。主机名由调用方按 public_url 等实际访问地址传入。
fn validate_leaf_extensions(
    cert: &X509Certificate<'_>,
    purpose: CertPurpose,
    expected_hostnames: &[String],
) -> Result<(), CertManagerError> {
    validate_validity(cert)?;
    let is_ca = cert
        .basic_constraints()
        .map_err(|_| invalid_chain())?
        .is_some_and(|extension| extension.value.ca);
    if is_ca {
        return Err(invalid_chain());
    }

    let eku = cert
        .extended_key_usage()
        .map_err(|_| invalid_chain())?
        .map(|extension| extension.value);
    let purpose_matches = match (purpose, eku) {
        // 与 webpki 的 required_if_present 语义一致：未写 EKU 不限制用途。
        (_, None) => true,
        (CertPurpose::Nginx, Some(eku)) => eku.server_auth || eku.any,
        (CertPurpose::Agent, Some(eku)) => eku.client_auth || eku.any,
    };
    if !purpose_matches {
        return Err(CertManagerError::Validation(
            msg("server.certificate.cert_file_invalid").with("reason", "purpose_mismatch"),
        ));
    }

    if purpose != CertPurpose::Nginx || expected_hostnames.is_empty() {
        return Ok(());
    }
    let san = cert
        .subject_alternative_name()
        .map_err(|_| invalid_chain())?
        .ok_or_else(|| {
            CertManagerError::Validation(
                msg("server.certificate.san_invalid").with("reason", "san_missing"),
            )
        })?
        .value;
    for expected in expected_hostnames {
        let name = expected.trim().trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let ip_expected = name.parse::<std::net::IpAddr>().ok();
        let matched = san
            .general_names
            .iter()
            .any(|general_name| match general_name {
                GeneralName::DNSName(dns) if ip_expected.is_none() => dns_matches(dns, &name),
                GeneralName::IPAddress(bytes) => {
                    ip_expected.is_some_and(|expected_ip| ip_san_matches(bytes, expected_ip))
                }
                _ => false,
            });
        if !matched {
            return Err(CertManagerError::Validation(
                msg("server.certificate.san_invalid").with("host", name),
            ));
        }
    }
    Ok(())
}

/// DNS SAN 大小写不敏感；仅允许最左侧单个 `*.` 通配符匹配一个标签。
fn dns_matches(pattern: &str, expected: &str) -> bool {
    let pattern = pattern.trim_end_matches('.').to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix("*.") {
        let Some((first, rest)) = expected.split_once('.') else {
            return false;
        };
        !first.is_empty() && rest == suffix
    } else {
        pattern == expected
    }
}

/// IP SAN 的 DER 内容按 IPv4/IPv6 字节比较，不允许用 DNS 名称替代。
fn ip_san_matches(bytes: &[u8], expected: std::net::IpAddr) -> bool {
    match (bytes.len(), expected) {
        (4, std::net::IpAddr::V4(expected)) => {
            let actual: [u8; 4] = match bytes.try_into() {
                Ok(actual) => actual,
                Err(_) => return false,
            };
            actual == expected.octets()
        }
        (16, std::net::IpAddr::V6(expected)) => {
            let actual: [u8; 16] = match bytes.try_into() {
                Ok(actual) => actual,
                Err(_) => return false,
            };
            actual == expected.octets()
        }
        _ => false,
    }
}

/// 校验单张证书的有效期；过期或尚未生效的叶子/中间 CA 均不能导入。
fn validate_validity(cert: &X509Certificate<'_>) -> Result<(), CertManagerError> {
    let now = chrono::Utc::now().timestamp();
    let validity = &cert.tbs_certificate.validity;
    if validity.not_before.timestamp() > now || validity.not_after.timestamp() < now {
        return Err(invalid_chain());
    }
    Ok(())
}

/// 验证 child 由 issuer 签发，并检查 issuer 的 CA 约束与密钥用途。
fn verify_issued_by(
    child: &X509Certificate<'_>,
    issuer: &X509Certificate<'_>,
) -> Result<(), CertManagerError> {
    if child.issuer() != issuer.subject() {
        return Err(invalid_chain());
    }
    let basic = issuer
        .basic_constraints()
        .map_err(|_| invalid_chain())?
        .ok_or_else(invalid_chain)?;
    if !basic.value.ca {
        return Err(invalid_chain());
    }
    if let Some(key_usage) = issuer.key_usage().map_err(|_| invalid_chain())?
        && !key_usage.value.key_cert_sign()
    {
        return Err(invalid_chain());
    }
    child
        .verify_signature(Some(issuer.public_key()))
        .map_err(|_| invalid_chain())
}

/// 验证 PEM 中按叶子→中间 CA 顺序排列的证书链。
///
/// `trust_roots` 为调用方额外提供/站点现有根证书；链尾也可以是自签名
/// 根。此实现不加载系统信任库：公网证书应随附中间链及根，或由调用方
/// 明确提供信任锚，避免因本机信任库差异造成不可解释的导入结果。
fn verify_certificate_chain(
    ders: &[Vec<u8>],
    trust_roots: &[Vec<u8>],
    allow_self_contained_root: bool,
) -> Result<(), CertManagerError> {
    let mut certs = Vec::with_capacity(ders.len());
    for der in ders {
        let cert = crate::parse_certificate_der(der).ok_or_else(invalid_chain)?;
        validate_validity(&cert)?;
        certs.push(cert);
    }
    for pair in certs.windows(2) {
        verify_issued_by(&pair[0], &pair[1])?;
    }

    let last = certs.last().ok_or_else(invalid_chain)?;
    let last_self_signed =
        last.subject() == last.issuer() && last.verify_signature(Some(last.public_key())).is_ok();
    if allow_self_contained_root && ders.len() > 1 && last_self_signed {
        return Ok(());
    }

    for root_der in trust_roots {
        let root = crate::parse_certificate_der(root_der).ok_or_else(invalid_chain)?;
        validate_validity(&root)?;
        if verify_issued_by(last, &root).is_ok() {
            return Ok(());
        }
    }

    // 单张自签名叶子是常见测试/内部部署物料；没有签发者时仅允许这一
    // 明确形态，不能把普通未知 issuer 当成合法自签名证书。
    if ders.len() == 1 && last_self_signed {
        return Ok(());
    }
    Err(CertManagerError::Validation(
        msg("server.certificate.cert_file_invalid").with("reason", "untrusted_or_incomplete_chain"),
    ))
}

/// 使用调用方提供的根 CA 验证证书链；附带 CA 必须显式具备 CA:TRUE。
fn verify_chain_with_ca(ders: &[Vec<u8>], ca_pem: &[u8]) -> Result<(), CertManagerError> {
    let ca_ders = certificate_ders(ca_pem)?;
    let ca_der = ca_ders.first().ok_or_else(invalid_chain)?;
    let ca_cert = crate::parse_certificate_der(ca_der).ok_or_else(invalid_chain)?;
    let is_ca = ca_cert
        .basic_constraints()
        .map_err(|_| invalid_chain())?
        .is_some_and(|extension| extension.value.ca);
    if !is_ca {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.ca_invalid",
        )));
    }
    verify_certificate_chain(ders, &ca_ders, false)
}

/// 无附带 CA 时以站点现有 CA 为额外信任锚；链内自签名根可直接作为锚。
fn verify_chain_without_ca(
    ders: &[Vec<u8>],
    existing_root_ca: Option<&[u8]>,
) -> Result<(), CertManagerError> {
    let roots = match existing_root_ca {
        Some(root_ca) => certificate_ders(root_ca)?,
        None => Vec::new(),
    };
    verify_certificate_chain(ders, &roots, true)
}

/// 阻塞执行全部导入校验，返回规范化后的 PEM 文本与 DER 列表。
fn validate_import(
    request: &CertificateImportRequest,
    existing_root_ca: Option<Vec<u8>>,
) -> Result<(String, String), CertManagerError> {
    let key_pem = String::from_utf8_lossy(&request.key_pem).into_owned();
    let ders = certificate_ders(&request.cert_pem)?;
    let leaf = crate::parse_certificate_der(&ders[0]).ok_or_else(invalid_cert)?;
    crate::ca::ensure_key_matches_with_message(
        &leaf,
        &key_pem,
        "server.certificate.cert_file_invalid",
    )?;
    validate_leaf_extensions(&leaf, request.purpose, &request.expected_hostnames)?;

    if let Some(ca_pem) = &request.ca_pem {
        verify_chain_with_ca(&ders, ca_pem)?;
    } else {
        verify_chain_without_ca(&ders, existing_root_ca.as_deref())?;
    }

    let cert_pem = String::from_utf8_lossy(&request.cert_pem).into_owned();
    Ok((cert_pem, key_pem))
}

/// 在写入前完成全部校验。`existing_root_ca` 由异步层读取，避免在
/// 阻塞线程中执行文件 IO。
async fn prepare_import(
    request: &CertificateImportRequest,
    existing_ca_cert_path: &std::path::Path,
) -> Result<(String, String), CertManagerError> {
    let existing_root_ca = if request.ca_pem.is_none() {
        crate::ca::read_ca_cert_at(existing_ca_cert_path).await?
    } else {
        None
    };
    let request_for_check = CertificateImportRequest {
        cert_pem: request.cert_pem.clone(),
        key_pem: request.key_pem.clone(),
        ca_pem: request.ca_pem.clone(),
        purpose: request.purpose,
        expected_hostnames: request.expected_hostnames.clone(),
    };
    tokio::task::spawn_blocking(move || validate_import(&request_for_check, existing_root_ca))
        .await
        .map_err(|error| {
            CertManagerError::Internal(
                msg("server.certificate.generate_failed").with("error", error.to_string()),
            )
        })?
}

/// 统一提交：先创建新证书/私钥对，再提交可选 CA。
///
/// 叶子/私钥创建失败时 CA 完全不变；CA 提交失败时删除本次新建且路径
/// 已知的证书对，旧证书对从不覆盖或删除。CA 自身写入/删钥失败会尽力
/// 恢复旧证书和旧私钥，并在错误中报告回滚是否成功。
async fn commit_import(
    cert_pem: &str,
    key_pem: &str,
    purpose: CertPurpose,
    ca_pem: Option<&[u8]>,
    cert_dir: &std::path::Path,
    ca_cert_path: PathBuf,
    ca_key_path: PathBuf,
) -> Result<PathBuf, CertManagerError> {
    let Some(cert_dir_text) = cert_dir.to_str() else {
        return Err(CertManagerError::Internal(msg(
            "server.certificate.write_failed",
        )));
    };
    tokio::fs::create_dir_all(cert_dir).await.map_err(|error| {
        CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", error.to_string()),
        )
    })?;
    let cert_path =
        write_cert_pair_exclusive(cert_dir_text, purpose.stem_prefix(), cert_pem, key_pem).await?;

    if let Some(ca_pem) = ca_pem
        && let Err(error) =
            crate::ca::commit_ca_files(ca_cert_path, ca_key_path, ca_pem.to_vec(), true).await
    {
        cleanup_new_cert_pair(&cert_path).await;
        return Err(error);
    }
    Ok(cert_path)
}

/// 清理本次新建的证书对；清理失败只记录告警，不掩盖原始提交错误。
async fn cleanup_new_cert_pair(cert_path: &std::path::Path) {
    let key_path = cert_path.with_extension("key");
    for path in [&key_path, cert_path] {
        if let Err(error) = tokio::fs::remove_file(path).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            foims_common::log_warn!(
                "log.certificate.import_cleanup_failed",
                path = path.display().to_string(),
                error = error
            );
        }
    }
}

/// 完整校验并导入证书；可选 CA 在叶子证书、私钥、用途、主机名和链
/// 全部验证成功后才替换站点 CA。
pub async fn import_certificate_with_ca(
    request: CertificateImportRequest,
) -> Result<PathBuf, CertManagerError> {
    import_certificate_to_paths(
        request,
        std::path::Path::new(IMPORTED_CERTS_DIR),
        crate::ca::root_ca_cert_path(),
        crate::ca::root_ca_key_path(),
    )
    .await
}

/// 允许测试注入临时目录的完整导入；生产入口使用固定系统路径。
async fn import_certificate_to_paths(
    request: CertificateImportRequest,
    cert_dir: &std::path::Path,
    ca_cert_path: PathBuf,
    ca_key_path: PathBuf,
) -> Result<PathBuf, CertManagerError> {
    if request.cert_pem.is_empty() || request.key_pem.is_empty() {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.cert_file_missing",
        )));
    }
    if !has_pem_block(&request.cert_pem, is_certificate_tag)
        || !has_pem_block(&request.key_pem, is_private_key_tag)
    {
        return Err(invalid_cert());
    }
    if let Some(ca_pem) = &request.ca_pem
        && ca_pem.is_empty()
    {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.ca_invalid",
        )));
    }

    let (cert_pem, key_pem) = prepare_import(&request, &ca_cert_path).await?;
    commit_import(
        &cert_pem,
        &key_pem,
        request.purpose,
        request.ca_pem.as_deref(),
        cert_dir,
        ca_cert_path,
        ca_key_path,
    )
    .await
}

#[cfg(test)]
mod tests {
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

        let leaf_key =
            rcgen::KeyPair::generate().unwrap_or_else(|e| panic!("生成叶子密钥失败: {e}"));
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
}
