//! 证书导入：先在内存中完成证书链、用途、主机名与私钥匹配校验，
//! 再独占写入新证书对；可选站点 CA 在全部校验通过后统一提交。
//!
//! 多文件提交不是文件系统事务：CA 原子替换与新证书创建之间若发生
//! 进程崩溃，可能只完成其中一步。实现保证任何校验失败都发生在写入前，
//! 且旧 CA 证书/私钥不会在验证成功前被删除。

use std::path::PathBuf;

use crate::IMPORTED_CERTS_DIR;
use crate::error::CertManagerError;
use crate::generate::write_cert_pair_exclusive;
use crate::listing::CertPurpose;
use foims_common::msg;

#[cfg(test)]
mod tests;
mod validate;

use validate::{
    has_pem_block, invalid_cert, is_certificate_tag, is_private_key_tag, validate_import,
};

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
            crate::ca::commit_ca_files(ca_cert_path, ca_key_path, ca_pem.to_vec()).await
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
