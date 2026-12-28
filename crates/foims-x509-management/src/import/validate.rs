//! 导入证书的 PEM、用途、主机名、有效期、链与私钥匹配校验。
//! 本模块没有异步入口，可整体置于阻塞线程池执行。

use foims_common::msg;
use x509_parser::certificate::X509Certificate;
use x509_parser::extensions::GeneralName;

use super::CertificateImportRequest;
use crate::error::CertManagerError;
use crate::listing::CertPurpose;

/// 校验 PEM 数据中包含指定标签的块。
pub(super) fn has_pem_block(data: &[u8], tag_pred: fn(&str) -> bool) -> bool {
    match pem::parse_many(data) {
        Ok(pems) => pems.iter().any(|p| tag_pred(p.tag())),
        Err(_) => false,
    }
}

pub(super) fn is_certificate_tag(tag: &str) -> bool {
    tag == "CERTIFICATE"
}

pub(super) fn is_private_key_tag(tag: &str) -> bool {
    tag.contains("PRIVATE KEY")
}

pub(super) fn invalid_cert() -> CertManagerError {
    CertManagerError::Validation(msg("server.certificate.cert_file_invalid"))
}

fn invalid_chain() -> CertManagerError {
    // 复用已有前端文案，避免底层链校验错误变成未翻译的新消息键。
    CertManagerError::Validation(
        msg("server.certificate.cert_file_invalid").with("reason", "cert_chain_invalid"),
    )
}

/// 收集 PEM 中的全部 DER 证书。第一张按叶子证书处理，其余作为中间 CA。
pub(super) fn certificate_ders(pem_bytes: &[u8]) -> Result<Vec<Vec<u8>>, CertManagerError> {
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
pub(super) fn validate_leaf_extensions(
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

/// 链尾自签名根的信任策略：附带 CA 导入必须由外部信任锚签发，
/// 使用站点现有 CA 时才允许直接信任 PEM 链自带的自签名根。
#[derive(Clone, Copy, PartialEq, Eq)]
enum EmbeddedRootPolicy {
    TrustChainTail,
    RequireExternalTrustAnchor,
}

/// 验证 PEM 中按叶子→中间 CA 顺序排列的证书链。
///
/// `trust_roots` 为调用方额外提供/站点现有根证书；链尾也可以是自签名
/// 根。此实现不加载系统信任库：公网证书应随附中间链及根，或由调用方
/// 明确提供信任锚，避免因本机信任库差异造成不可解释的导入结果。
fn verify_certificate_chain(
    ders: &[Vec<u8>],
    trust_roots: &[Vec<u8>],
    embedded_root_policy: EmbeddedRootPolicy,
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
    if embedded_root_policy == EmbeddedRootPolicy::TrustChainTail
        && ders.len() > 1
        && last_self_signed
    {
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
pub(super) fn verify_chain_with_ca(
    ders: &[Vec<u8>],
    ca_pem: &[u8],
) -> Result<(), CertManagerError> {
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
    verify_certificate_chain(
        ders,
        &ca_ders,
        EmbeddedRootPolicy::RequireExternalTrustAnchor,
    )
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
    verify_certificate_chain(ders, &roots, EmbeddedRootPolicy::TrustChainTail)
}

/// 阻塞执行全部导入校验，返回规范化后的 PEM 文本与 DER 列表。
pub(super) fn validate_import(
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
