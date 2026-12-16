//! 叶子证书的同步密码学构建，由 `spawn_blocking` 调用。

use foims_common::msg;
use rcgen::{CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, SanType};

use super::GenerateCertRequest;
use crate::error::CertManagerError;
use crate::listing::CertPurpose;

/// 解析 SAN 条目：IP 地址优先，否则按 DNS 名称
pub(super) fn parse_san(entry: &str) -> Option<SanType> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Some(SanType::IpAddress(ip));
    }
    if let Ok(dns_name) = trimmed.try_into() {
        return Some(SanType::DnsName(dns_name));
    }
    None
}

pub(super) struct GeneratedPem {
    pub(super) cert_pem: String,
    pub(super) key_pem: String,
    /// 因无法解析而被丢弃（未进入证书）的 SAN 条目数
    pub(super) dropped_san_count: usize,
}

pub(super) fn build_leaf_cert(
    common_name: &str,
    req: &GenerateCertRequest,
    validity_days: i64,
    extra_sans: Vec<String>,
    ca_material: (String, String),
) -> Result<GeneratedPem, CertManagerError> {
    let key_pair = KeyPair::generate().map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;

    let now = time::OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.not_before = now;
    params.not_after = now + time::Duration::days(validity_days);

    params.distinguished_name = crate::ca::build_dn_fields(
        common_name,
        req.organization.as_deref(),
        req.organizational_unit.as_deref(),
        req.country.as_deref(),
        req.state.as_deref(),
        req.locality.as_deref(),
    );

    // SAN：请求条目 + 调用方注入（public_url 主机），去重；均为空时回退 CN。
    // 现代浏览器（含 HTTP/3 over QUIC 的 RFC 9525 主机名匹配）只认 SAN、忽略 CN，
    // 因此 SAN 是服务器证书的必备 x509v3 扩展。
    let mut san_entries: Vec<String> = req.subject_alt_names.clone().unwrap_or_default();
    san_entries.extend(extra_sans);
    let mut sans: Vec<SanType> = Vec::new();
    let mut invalid_san_count = 0usize;
    for entry in &san_entries {
        match parse_san(entry) {
            Some(san) => {
                if !sans.contains(&san) {
                    sans.push(san);
                }
            }
            // 无法解析的条目（非 IP、非合法 IA5 域名）计数告警，不再静默丢弃
            None => invalid_san_count += 1,
        }
    }
    if invalid_san_count > 0 {
        foims_common::log_warn!(
            "log.certificate.san_parse_failed",
            count = invalid_san_count
        );
    }
    if sans.is_empty()
        && let Some(san) = parse_san(common_name)
    {
        sans.push(san);
    }
    // 全部 SAN 条目无效且 CN 不可作为 SAN 时拒绝生成：
    // 无 SAN 的服务器证书在浏览器侧不可用，不能报成功
    if sans.is_empty() {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.san_invalid",
        )));
    }
    params.subject_alt_names = sans;

    // x509v3 扩展：显式 CA:FALSE（叶子证书最佳实践）、
    // KeyUsage DigitalSignature（ECDSA P-256 密钥协商仅依赖签名）、
    // EKU 按用途：nginx → ServerAuth（覆盖 TLS TCP 与 QUIC/HTTP3 的服务器认证），
    // agent → ClientAuth（agent mTLS 客户端接入，与 agent 系统物料同构）
    params.is_ca = IsCa::ExplicitNoCa;
    params.extended_key_usages = match req.purpose {
        CertPurpose::Nginx => vec![ExtendedKeyUsagePurpose::ServerAuth],
        CertPurpose::Agent => vec![ExtendedKeyUsagePurpose::ClientAuth],
    };
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];

    // 强制 CA 签发（物料已在异步层校验存在）
    let (ca_cert_pem, ca_key_pem) = ca_material;
    let ca_key = KeyPair::from_pem(&ca_key_pem).map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;
    let issuer = rcgen::Issuer::from_ca_cert_pem(&ca_cert_pem, ca_key).map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;
    let cert = params.signed_by(&key_pair, &issuer).map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;

    Ok(GeneratedPem {
        cert_pem: cert.pem(),
        key_pem: key_pair.serialize_pem(),
        dropped_san_count: invalid_san_count,
    })
}
