//! 证书删除（带文件名校验，防路径穿越）。
//!
//! 说明：历史遗留的 `read_certificate`（可读私钥内容）因全仓库无调用方
//! 且属潜在误用面（私钥外发通道）已移除；私钥内容不提供任何读取接口。

use foims_common::msg;

use crate::error::CertManagerError;
use crate::listing::CertKind;

/// 校验文件基础名（不含扩展名，删除/应用操作按 stem 定位 .pem 与 .key）
pub fn validate_stem(stem: &str) -> Result<(), CertManagerError> {
    let valid = !stem.is_empty()
        && !stem.contains('/')
        && !stem.contains('\\')
        && !stem.contains("..")
        && !stem.contains('.')
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        Err(CertManagerError::Validation(msg(
            "server.certificate.filename_invalid",
        )))
    }
}

/// 删除证书对（{stem}.pem 与 {stem}.key），文件不存在视为未找到。
///
/// agent 系统物料（agent_cert / agent_client_cert，由 agent 服务自动签发
/// 与自愈维护）禁止删除——误删会导致 agent mTLS 永久失效。
pub async fn delete_certificate(kind: CertKind, file_stem: &str) -> Result<(), CertManagerError> {
    delete_certificate_from_dir(std::path::Path::new(kind.dir()), file_stem).await
}

/// 允许测试注入证书目录；生产入口固定使用 [`CertKind::dir`]。
async fn delete_certificate_from_dir(
    cert_dir: &std::path::Path,
    file_stem: &str,
) -> Result<(), CertManagerError> {
    validate_stem(file_stem)?;

    let (_, system_managed) = crate::listing::purpose_from_stem(file_stem);
    if system_managed {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.delete_system_managed",
        )));
    }

    let cert_path = cert_dir.join(format!("{file_stem}.pem"));
    let key_path = cert_dir.join(format!("{file_stem}.key"));

    let cert_exists = crate::path_exists(&cert_path).await?;
    let key_exists = crate::path_exists(&key_path).await?;
    if !cert_exists && !key_exists {
        return Err(CertManagerError::NotFound(msg(
            "server.certificate.not_found",
        )));
    }
    crate::nginx::ensure_not_referenced_by_nginx(&cert_path, &key_path).await?;

    let delete_err = |e: std::io::Error| {
        CertManagerError::Internal(
            msg("server.certificate.delete_failed").with("error", e.to_string()),
        )
    };
    // 先删私钥（敏感残留优先清除）；删除幂等可重试，中途失败留下的
    // 一侧由下次删除按未完成对继续清理
    if key_exists {
        tokio::fs::remove_file(&key_path)
            .await
            .map_err(delete_err)?;
    }
    if cert_exists {
        tokio::fs::remove_file(&cert_path)
            .await
            .map_err(delete_err)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests;
