//! 站点 CA 签发叶子证书的纯同步实现。
//!
//! 由证书编排层通过 `spawn_blocking` 调用，不在异步 worker 上执行 rcgen。

use std::net::IpAddr;

use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SanType,
};

use super::{AGENT_CERT_VALIDITY_DAYS, sort_ips_loopback_last};

/// server 证书 SAN 列表：本机 IP（去重排序，调用方传入的 collect_local_sans
/// 结果已含回环项）+ localhost 域名。
pub(super) fn server_sans(ips: Vec<IpAddr>) -> Vec<SanType> {
    let mut sans: Vec<SanType> = sort_ips_loopback_last(ips)
        .into_iter()
        .map(SanType::IpAddress)
        .collect();
    if let Ok(dns) = "localhost".try_into() {
        sans.push(SanType::DnsName(dns));
    }
    sans
}

/// ensure_agent_certs 的同步核心：由站点 CA 一次性签发 server/client 证书，
/// 返回 (server 证书 PEM, server 私钥 PEM, client 证书 PEM, client 私钥 PEM)。
///
/// 供 `spawn_blocking` 调用，避免 rcgen 阻塞异步运行时。
pub(super) fn material(
    ca_cert_pem: &str,
    ca_key_pem: &str,
    local_ips: Vec<IpAddr>,
) -> Result<(String, String, String, String), String> {
    let gen_error = |e: rcgen::Error| format!("rcgen 签发失败: {e}");

    let ca_key = KeyPair::from_pem(ca_key_pem).map_err(|e| format!("站点 CA 私钥解析失败: {e}"))?;
    let issuer = rcgen::Issuer::from_ca_cert_pem(ca_cert_pem, ca_key).map_err(gen_error)?;

    let server_key = KeyPair::generate().map_err(gen_error)?;
    let mut server_params = CertificateParams::default();
    server_params.distinguished_name = leaf_dn("foims-agent-server");
    server_params.subject_alt_names = server_sans(local_ips);
    fill_leaf_extensions(&mut server_params, &[ExtendedKeyUsagePurpose::ServerAuth]);
    let server_cert = server_params
        .signed_by(&server_key, &issuer)
        .map_err(gen_error)?;

    let client_key = KeyPair::generate().map_err(gen_error)?;
    let mut client_params = CertificateParams::default();
    client_params.distinguished_name = leaf_dn("foims-agent-client");
    fill_leaf_extensions(&mut client_params, &[ExtendedKeyUsagePurpose::ClientAuth]);
    let client_cert = client_params
        .signed_by(&client_key, &issuer)
        .map_err(gen_error)?;

    Ok((
        server_cert.pem(),
        server_key.serialize_pem(),
        client_cert.pem(),
        client_key.serialize_pem(),
    ))
}

/// 叶子证书主题：仅 CN（组织信息沿用站点 CA，不在叶子重复）。
pub(super) fn leaf_dn(common_name: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, common_name);
    dn
}

/// 叶子证书公共扩展：CA:FALSE、DigitalSignature KeyUsage、指定 EKU 与有效期。
fn fill_leaf_extensions(params: &mut CertificateParams, ekus: &[ExtendedKeyUsagePurpose]) {
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now;
    params.not_after = now + time::Duration::days(AGENT_CERT_VALIDITY_DAYS);
    params.is_ca = IsCa::ExplicitNoCa;
    params.extended_key_usages = ekus.to_vec();
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
}

/// 为 agent 签发新 client 证书（续期用）：leaf_dn("foims-agent-client") +
/// clientAuth EKU，与 [`issue_material`] 的 client 证书同构。
/// 返回 (证书 PEM, 私钥 PEM, 失效时刻 UNIX 秒)；供 `spawn_blocking` 调用。
pub(super) fn client_material(
    ca_cert_pem: &str,
    ca_key_pem: &str,
) -> Result<(String, String, i64), String> {
    let gen_error = |e: rcgen::Error| format!("rcgen 签发失败: {e}");

    let ca_key = KeyPair::from_pem(ca_key_pem).map_err(|e| format!("站点 CA 私钥解析失败: {e}"))?;
    let issuer = rcgen::Issuer::from_ca_cert_pem(ca_cert_pem, ca_key).map_err(gen_error)?;

    let client_key = KeyPair::generate().map_err(gen_error)?;
    let mut client_params = CertificateParams::default();
    client_params.distinguished_name = leaf_dn("foims-agent-client");
    fill_leaf_extensions(&mut client_params, &[ExtendedKeyUsagePurpose::ClientAuth]);
    let not_after_unix = client_params.not_after.unix_timestamp();
    let client_cert = client_params
        .signed_by(&client_key, &issuer)
        .map_err(gen_error)?;

    Ok((
        client_cert.pem(),
        client_key.serialize_pem(),
        not_after_unix,
    ))
}
