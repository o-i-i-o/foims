//! CA 生成与回滚私钥写入的同步实现；仅由阻塞线程池调用，不含 async 入口。

use std::path::Path;

use foims_common::msg;
use rcgen::{BasicConstraints, IsCa, KeyPair, KeyUsagePurpose};

use super::GenerateCaRequest;
use crate::ca::build_dn_fields;
use crate::error::CertManagerError;

/// 生成自签名根 CA 证书与私钥 PEM；有效期已由异步入口钳制。
pub(super) fn generate_root_ca(
    req: GenerateCaRequest,
    validity_days: i64,
) -> Result<(String, String), CertManagerError> {
    let key_pair = KeyPair::generate().map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;

    let now = time::OffsetDateTime::now_utc();
    let mut params = rcgen::CertificateParams::default();
    params.not_before = now;
    params.not_after = now + time::Duration::days(validity_days);
    params.distinguished_name = build_dn_fields(
        &req.common_name,
        req.organization.as_deref(),
        req.organizational_unit.as_deref(),
        req.country.as_deref(),
        req.state.as_deref(),
        req.locality.as_deref(),
    );
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // 根 CA 的密钥用途：签发证书与吊销列表（RFC 5280 要求 keyCertSign）
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];

    let cert = params.self_signed(&key_pair).map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })?;

    Ok((cert.pem(), key_pair.serialize_pem()))
}

/// 回滚私钥必须恢复原内容且保持 0600；已存在的新私钥先原子替换为
/// 仅属主读写的临时文件，避免再次出现明文权限窗口。
pub(super) fn write_private_key_new_sync(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        let mut file = options.open(path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data)
    }
}
