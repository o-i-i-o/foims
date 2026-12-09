//! FOIMS X.509 证书管理。
//!
//! 目录约定：
//! - 生成的证书（由站点根 CA 或导入 CA 签发）：`/etc/ssl/foims-certs/`
//!   （{用途前缀}_{ts}_cert.pem/.key，nginx_ / agent_；另含 agent 服务自动
//!   签发的系统物料 agent_cert* / agent_client_cert*，删除/应用被拒绝）
//! - 导入的证书：`/etc/ssl/foims-import-certs/`（{用途前缀}_{ts}_cert.pem/.key）
//! - 站点根 CA：`/etc/ssl/foims-ca/`（ca.pem + 可选 ca.key）
//! - 导入 CA 池：`/etc/ssl/foims-import-cas/{id}/`（ca.pem + ca.key）
//!
//! 证书用途（[`CertPurpose`]：nginx / agent）随文件名前缀持久化，决定
//! 签发 EKU 与可用操作：nginx 用途可应用到 nginx 配置（ServerAuth），
//! agent 用途为 ClientAuth、不参与 nginx 配置；历史命名（create_ / import_
//! 前缀）按 nginx 用途兜底。
//!
//! 本 crate 只提供库函数（文件系统 + 解析），HTTP 提取与操作日志由
//! 主 crate 的 handler 层负责，与 foims-visualization 的分工方式一致。

mod ca;
mod error;
mod generate;
mod import;
mod listing;
mod nginx;
mod transfer;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use foims_common::msg;
use tokio::sync::Mutex as AsyncMutex;
use x509_parser::certificate::X509Certificate;

pub use ca::{
    CA_DIR, CaInfo, CaStatus, GenerateCaRequest, IMPORT_CA_DIR, ROOT_CA_ID, ca_status, generate_ca,
    import_ca, list_cas, read_ca_cert_pem, set_ca_cert_only,
};
pub use error::CertManagerError;
pub use generate::{GenerateCertRequest, generate_certificate};
pub use import::{CertificateImportRequest, import_certificate_with_ca};
pub use listing::{CertFileInfo, CertKind, CertPurpose, CertificateInventory, list_certificates};
pub use nginx::apply_certificate_to_nginx;
pub use transfer::delete_certificate;

/// 生成的自签名证书目录
pub const GENERATED_CERTS_DIR: &str = "/etc/ssl/foims-certs";
/// 导入的证书目录
pub const IMPORTED_CERTS_DIR: &str = "/etc/ssl/foims-import-certs";

/// 由时间戳与冲突序号构造证书文件基础名：seq 为 0 时不带序号后缀，
/// 否则追加 `_seq`。生产写入与冲突测试共用此命名口径。
pub(crate) fn cert_stem_for(prefix: &str, timestamp: i64, seq: u64) -> String {
    if seq == 0 {
        format!("{prefix}{timestamp}_cert")
    } else {
        format!("{prefix}{timestamp}_{seq}_cert")
    }
}

/// 取 PEM 中首张证书的 DER。PEM 块由 pem 库持有，因此返回自有 DER，
/// 调用方再用 [`parse_certificate_der`] 按各自错误语义解析。
pub(crate) fn first_certificate_der(pem_bytes: &[u8]) -> Result<Vec<u8>, pem::PemError> {
    let pems = pem::parse_many(pem_bytes)?;
    let Some(block) = pems.iter().find(|p| p.tag() == "CERTIFICATE") else {
        return Err(pem::PemError::MissingData);
    };
    Ok(block.contents().to_vec())
}

/// 解析 DER 证书；失败时由调用方决定校验拒绝或列表降级。
pub(crate) fn parse_certificate_der(der: &[u8]) -> Option<X509Certificate<'_>> {
    x509_parser::parse_x509_certificate(der)
        .ok()
        .map(|(_, cert)| cert)
}

/// 非 NotFound 的文件存在性检查失败必须保留为内部错误，不能把权限故障
/// 当作“文件不存在”。
pub(crate) async fn path_exists(path: &Path) -> Result<bool, CertManagerError> {
    match tokio::fs::try_exists(path).await {
        Ok(exists) => Ok(exists),
        Err(error) => Err(CertManagerError::Internal(
            msg("server.certificate.read_failed")
                .with("path", path.display().to_string())
                .with("error", error),
        )),
    }
}

/// 使用 common 的同步原子写实现，并在阻塞线程池执行，避免卡住异步运行时。
/// 临时文件清理、fsync、权限继承和 rename 均由 common 统一负责。
pub(crate) async fn write_atomic_file(
    path: PathBuf,
    contents: Vec<u8>,
    error_key: &'static str,
) -> Result<(), CertManagerError> {
    tokio::task::spawn_blocking(move || foims_common::write_atomic(&path, &contents))
        .await
        .map_err(|error| {
            CertManagerError::Internal(msg(error_key).with("error", error.to_string()))
        })?
        .map_err(|error| CertManagerError::Internal(msg(error_key).with("error", error)))
}

/// 同一目标文件的读改写与覆盖提交共享一把进程内异步锁。
/// 锁表只随证书/配置路径数量增长，规模有界；不引入文件锁依赖。
static FILE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn file_lock(path: &Path) -> Result<Arc<AsyncMutex<()>>, CertManagerError> {
    let mut locks = FILE_LOCKS.lock().map_err(|_| {
        CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", "file lock state corrupted"),
        )
    })?;
    Ok(locks
        .entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone())
}
