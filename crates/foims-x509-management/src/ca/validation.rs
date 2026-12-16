//! CA 与 DN 的纯同步校验；不包含异步入口和文件 I/O。

use foims_common::msg;
use rcgen::{DistinguishedName, DnType, KeyPair};

use super::GenerateCaRequest;
use crate::error::CertManagerError;

/// 校验证书是 CA（BasicConstraints CA:TRUE）、处于有效期内；
/// 提供私钥时一并校验与证书公钥匹配（防止导入错配的证书/私钥对）
pub(crate) fn validate_ca(cert_pem: &[u8], key_pem: Option<&str>) -> Result<(), CertManagerError> {
    let invalid = || CertManagerError::Validation(msg("server.certificate.ca_invalid"));
    let unparsable = || CertManagerError::Validation(msg("server.certificate.cert_file_invalid"));

    let der = crate::first_certificate_der(cert_pem).map_err(|_| unparsable())?;
    let cert = crate::parse_certificate_der(&der).ok_or_else(unparsable)?;

    let is_ca = cert
        .basic_constraints()
        .map_err(|_| invalid())?
        .is_some_and(|ext| ext.value.ca);
    if !is_ca {
        return Err(invalid());
    }

    // 有效期校验：当前时间不在 [not_before, not_after] 内的 CA 视为无效
    // （过期 CA 导入后签出的全部叶子证书都不可信）
    let now = chrono::Utc::now().timestamp();
    let validity = &cert.tbs_certificate.validity;
    if validity.not_before.timestamp() > now || validity.not_after.timestamp() < now {
        return Err(invalid());
    }

    if let Some(key_pem) = key_pem {
        ensure_key_matches(&cert, key_pem)?;
    }
    Ok(())
}

/// 校验私钥可解析且其公钥与证书公钥匹配（CA 与叶子证书导入共用）
pub(crate) fn ensure_key_matches(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    key_pem: &str,
) -> Result<(), CertManagerError> {
    ensure_key_matches_with_message(cert, key_pem, "server.certificate.ca_invalid")
}

/// 按调用场景返回 CA 或证书文件错误，避免叶子私钥错配被误报为 CA 无效。
pub(crate) fn ensure_key_matches_with_message(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    key_pem: &str,
    error_key: &'static str,
) -> Result<(), CertManagerError> {
    let invalid = || CertManagerError::Validation(msg(error_key));
    let key_pair = KeyPair::from_pem(key_pem).map_err(|_| invalid())?;
    let cert_key: &[u8] = cert
        .tbs_certificate
        .subject_pki
        .subject_public_key
        .data
        .as_ref();
    if cert_key != key_pair.public_key_raw() {
        return Err(invalid());
    }
    Ok(())
}

/// 请求参数校验（等价 Validate 派生：本 crate 未依赖 validator，手写实现）：
/// common_name trim 后 1..=64 字符、organization/organizational_unit/state/
/// locality ≤64 字符、country trim 后为 2 字符。
pub(crate) fn validate_generate_ca_request(
    req: &GenerateCaRequest,
) -> Result<(), CertManagerError> {
    validate_dn_fields(
        &req.common_name,
        req.organization.as_deref(),
        req.organizational_unit.as_deref(),
        req.country.as_deref(),
        req.state.as_deref(),
        req.locality.as_deref(),
    )
}

/// DN 字段统一校验（CA 与叶子证书共用同一套口径）：
/// CN trim 后 1..=64、org/ou/state/locality ≤64、country trim 后必须为 2 字符。
pub(crate) fn validate_dn_fields(
    common_name: &str,
    organization: Option<&str>,
    organizational_unit: Option<&str>,
    country: Option<&str>,
    state: Option<&str>,
    locality: Option<&str>,
) -> Result<(), CertManagerError> {
    let validation = |key: &'static str| CertManagerError::Validation(msg(key));

    let cn_len = common_name.trim().chars().count();
    if cn_len == 0 {
        return Err(validation("server.certificate.common_name_required"));
    }
    if cn_len > 64 {
        return Err(validation("server.certificate.common_name_length"));
    }
    if let Some(org) = organization
        && org.trim().chars().count() > 64
    {
        return Err(validation("server.certificate.organization_length"));
    }
    if let Some(ou) = organizational_unit
        && ou.trim().chars().count() > 64
    {
        return Err(validation("server.certificate.organizational_unit_length"));
    }
    if let Some(state) = state
        && state.trim().chars().count() > 64
    {
        return Err(validation("server.certificate.state_length"));
    }
    if let Some(locality) = locality
        && locality.trim().chars().count() > 64
    {
        return Err(validation("server.certificate.locality_length"));
    }
    if let Some(country) = country
        && country.trim().len() != 2
    {
        return Err(validation("server.certificate.country_invalid"));
    }
    Ok(())
}

/// 六个 DN 字段统一 trim、过滤空白项并按固定顺序写入。
/// CA 与叶子证书生成共用，避免两侧的字段规范化口径漂移。
pub(crate) fn build_dn_fields(
    common_name: &str,
    organization: Option<&str>,
    organizational_unit: Option<&str>,
    country: Option<&str>,
    state: Option<&str>,
    locality: Option<&str>,
) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    let fields = [
        (DnType::CommonName, Some(common_name)),
        (DnType::OrganizationName, organization),
        (DnType::OrganizationalUnitName, organizational_unit),
        (DnType::CountryName, country),
        (DnType::StateOrProvinceName, state),
        (DnType::LocalityName, locality),
    ];
    for (dn_type, value) in fields {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            dn.push(dn_type, value);
        }
    }
    dn
}
