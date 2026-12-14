//! 证书生成（rcgen）：强制由所选 CA（站点根 CA 或导入 CA）签发叶子证书。
//!
//! 证书用途（[`CertPurpose`]）决定文件名前缀（nginx_ / agent_，列表据此
//! 回读用途）与 EKU：nginx → ServerAuth（站点 HTTPS），agent → ClientAuth
//! （agent mTLS 及后续客户端接入）。

use std::path::PathBuf;

use foims_common::msg;
use serde::{Deserialize, Serialize};

use self::sync::build_leaf_cert;
use crate::listing::CertPurpose;
use crate::{GENERATED_CERTS_DIR, error::CertManagerError};

mod sync;
#[cfg(test)]
mod tests;

const DEFAULT_VALIDITY_DAYS: i64 = 3650;
const MAX_VALIDITY_DAYS: i64 = 36500;

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct GenerateCertRequest {
    pub common_name: String,
    pub organization: Option<String>,
    pub organizational_unit: Option<String>,
    pub country: Option<String>,
    pub state: Option<String>,
    pub locality: Option<String>,
    /// 有效期（天），缺省 3650
    pub validity_days: Option<i32>,
    /// 主题备用名称（IP 或域名）
    pub subject_alt_names: Option<Vec<String>>,
    /// 签发 CA 标识：缺省或 "root" 为站点根 CA，否则为导入 CA 池中的目录名。
    /// 证书强制由所选 CA 签发，不再提供自签名回退。
    #[serde(default)]
    pub ca_id: Option<String>,
    /// 证书用途：nginx（站点 HTTPS，缺省）/ agent（agent mTLS 客户端接入）。
    /// 用途决定文件名前缀与 EKU，见模块头。
    #[serde(default)]
    pub purpose: CertPurpose,
}

/// 请求参数校验（等价 Validate 派生：本 crate 未依赖 validator，手写实现）：
/// DN 字段与 CA 请求共用同一套口径（CN 1..=64、org/ou/state/locality ≤64、
/// country trim 后 2 字符），SAN ≤100 条且单条 ≤253 字符（DNS 名称长度上限）。
fn validate_generate_request(req: &GenerateCertRequest) -> Result<(), CertManagerError> {
    crate::ca::validate_dn_fields(
        &req.common_name,
        req.organization.as_deref(),
        req.organizational_unit.as_deref(),
        req.country.as_deref(),
        req.state.as_deref(),
        req.locality.as_deref(),
    )?;

    let validation = |key: &'static str| CertManagerError::Validation(msg(key));
    if let Some(sans) = &req.subject_alt_names {
        if sans.len() > 100 {
            return Err(validation("server.certificate.san_invalid"));
        }
        if sans.iter().any(|s| s.trim().chars().count() > 253) {
            return Err(validation("server.certificate.san_invalid"));
        }
    }
    Ok(())
}

/// 生成证书的写入结果：文件路径 + 被丢弃的 SAN 条目数。
///
/// `dropped_san_count > 0` 表示请求中存在无法解析（非 IP、非合法 IA5 域名）
/// 而被丢弃的 SAN 条目，证书仍照常签发，但调用方应在成功响应中提示用户
/// 其请求的主机名可能不在 SAN 中（配合 message 键区分成功文案）。
#[derive(Debug)]
pub struct GeneratedCert {
    /// 证书文件路径
    pub cert_path: PathBuf,
    /// 因无法解析而被丢弃的 SAN 条目数
    pub dropped_san_count: usize,
}

/// 生成证书并写入生成目录，返回写入结果（含被丢弃的 SAN 条目数）。
///
/// 强制由所选 CA 签发（`req.ca_id` 缺省视为站点根 CA）：
/// CA 不存在、无私钥或有效期不足（已过期或剩余不足 1 天）时直接报错。
///
/// `extra_sans` 为调用方注入的额外 SAN（如服务器 public_url 的主机名），
/// 与请求中的 SAN 合并；两者均为空时回退使用 common_name。
pub async fn generate_certificate(
    req: GenerateCertRequest,
    extra_sans: Vec<String>,
) -> Result<GeneratedCert, CertManagerError> {
    // 统一请求校验（CN/组织/国家/SAN 条数与长度）
    validate_generate_request(&req)?;
    let common_name = req.common_name.trim().to_string();

    let validity_days = req
        .validity_days
        .map_or(DEFAULT_VALIDITY_DAYS, i64::from)
        .clamp(1, MAX_VALIDITY_DAYS);

    // CA 物料在阻塞线程外读取，避免阻塞异步运行时；缺失即拒绝生成
    let ca_material = match crate::ca::load_ca_material_by_id(req.ca_id.as_deref()).await? {
        Some(material) => material,
        None => {
            // 区分"CA 不存在"与"CA 无私钥"给出准确错误；IO 错误已向上传播。
            if crate::ca::ca_cert_exists(req.ca_id.as_deref()).await? {
                return Err(CertManagerError::Validation(msg(
                    "server.certificate.ca_key_missing",
                )));
            }
            return Err(CertManagerError::NotFound(msg(
                "server.certificate.ca_not_found",
            )));
        }
    };

    // 签发前校验所选 CA 有效期：CA 已过期或剩余不足 1 天时拒绝签发——
    // 叶子证书有效期不得超过签发 CA 的 not_after，否则链提前断裂，
    // 不再以 max(1) 硬签出必然无效的证书
    let validity_days = {
        let ca_remaining = crate::listing::parse_cert_metadata(ca_material.0.as_bytes())
            .and_then(|meta| meta.not_after)
            .map(|not_after| (not_after - chrono::Utc::now()).num_days());
        match ca_remaining {
            Some(remaining) if remaining < 1 => {
                return Err(CertManagerError::Validation(msg(
                    "server.certificate.ca_expired",
                )));
            }
            Some(remaining) => validity_days.min(remaining),
            None => validity_days,
        }
    };

    tokio::fs::create_dir_all(GENERATED_CERTS_DIR)
        .await
        .map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e.to_string()),
            )
        })?;

    // 用途在闭包 move req 之前取出（文件名前缀与 EKU 共同由其决定）
    let purpose = req.purpose;
    let generation = tokio::task::spawn_blocking(move || {
        build_leaf_cert(&common_name, &req, validity_days, extra_sans, ca_material)
    })
    .await
    .map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.generate_failed").with("error", e.to_string()),
        )
    })??;

    // 毫秒时间戳候选名 + create_new 独占创建：并发抢占以 AlreadyExists
    // 递增序号重试（有界）并清理半成品，杜绝"证书 A + 私钥 B"的错配对；
    // 文件名前缀即用途载体（nginx_ / agent_），列表据此回读用途
    let cert_path = write_cert_pair_exclusive(
        GENERATED_CERTS_DIR,
        purpose.stem_prefix(),
        &generation.cert_pem,
        &generation.key_pem,
    )
    .await?;

    Ok(GeneratedCert {
        cert_path,
        dropped_san_count: generation.dropped_san_count,
    })
}

/// 文件名冲突重试上限（毫秒时间戳下冲突概率极低，仅作有界保护）
const MAX_FILENAME_RETRIES: u64 = 100;

#[cfg(test)]
thread_local! {
    // 测试可在线程内固定时间戳，避免全局时钟修改影响其他并行用例。
    static TEST_TIMESTAMP: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

fn current_timestamp_millis() -> i64 {
    #[cfg(test)]
    if let Some(timestamp) = TEST_TIMESTAMP.with(|value| value.get()) {
        return timestamp;
    }
    chrono::Utc::now().timestamp_millis()
}

/// 以毫秒时间戳候选名独占创建证书/私钥文件对（生成与导入共用）。
///
/// 私钥先以 create_new(0600) 独占创建；证书再以 create_new 写入。
/// 任一步因同名冲突（AlreadyExists）失败时清理已创建的文件并换下一序号；
/// 证书写失败（非冲突）时清理私钥后报错，避免残留孤儿私钥。
pub(crate) async fn write_cert_pair_exclusive(
    dir: &str,
    prefix: &str,
    cert_pem: &str,
    key_pem: &str,
) -> Result<PathBuf, CertManagerError> {
    let timestamp = current_timestamp_millis();
    let mut seq: u64 = 0;
    loop {
        let stem = crate::cert_stem_for(prefix, timestamp, seq);
        let cert_path = PathBuf::from(dir).join(format!("{stem}.pem"));
        let key_path = PathBuf::from(dir).join(format!("{stem}.key"));

        match create_key_file_new(&key_path, key_pem).await {
            Ok(()) => match create_cert_file_new(&cert_path, cert_pem).await {
                Ok(()) => return Ok(cert_path),
                // 证书同名冲突：清理刚创建的私钥后换名重试
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Err(remove_err) = tokio::fs::remove_file(&key_path).await {
                        return Err(CertManagerError::Internal(
                            msg("server.certificate.write_failed")
                                .with("error", remove_err.to_string()),
                        ));
                    }
                }
                // 证书写失败（非冲突）：清理私钥，避免残留孤儿私钥
                Err(e) => {
                    if let Err(remove_err) = tokio::fs::remove_file(&key_path).await {
                        return Err(CertManagerError::Internal(
                            msg("server.certificate.write_failed")
                                .with("error", remove_err.to_string()),
                        ));
                    }
                    return Err(CertManagerError::Internal(
                        msg("server.certificate.write_failed").with("error", e.to_string()),
                    ));
                }
            },
            // 私钥同名冲突：直接换名重试
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", e.to_string()),
                ));
            }
        }

        seq += 1;
        if seq > MAX_FILENAME_RETRIES {
            return Err(CertManagerError::Internal(
                msg("server.certificate.write_failed")
                    .with("error", format!("文件名冲突重试耗尽: {prefix}_{timestamp}")),
            ));
        }
    }
}

/// 以 `create_new` 独占创建私钥文件并写入内容（unix 下 0600 权限）。
///
/// 目标已存在时返回 `ErrorKind::AlreadyExists`，由调用方换名重试；
/// 不复用 [`write_key_file`] 的"先删后建"覆盖语义。
async fn create_key_file_new(path: &PathBuf, content: &str) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// 以 `create_new` 独占创建证书文件并写入内容（默认 0644 权限，
/// 证书为公开物料）。冲突语义同 [`create_key_file_new`]。
async fn create_cert_file_new(path: &PathBuf, content: &str) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// 写入私钥文件并保证 0600 权限（仅属主可读写）。
///
/// unix 平台以 `OpenOptions::create_new + mode(0o600)` 创建后写入，消除
/// "先写后 chmod"窗口期内其他用户可读（0644）的私钥泄露面；已存在的旧
/// 文件先删除（仅 CA 重生成需要覆盖语义），保证新建时一定套用 0600。
/// 非 unix 平台无 POSIX 权限位语义，保持直接写入。
pub(crate) async fn write_key_file(path: &PathBuf, content: &str) -> Result<(), CertManagerError> {
    // 先移除既有文件（NotFound 容忍），确保后续 create_new 以 0600 新建
    if let Err(e) = tokio::fs::remove_file(path).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", e.to_string()),
        ));
    }

    #[cfg(unix)]
    {
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .await
            .map_err(|e| {
                CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", e.to_string()),
                )
            })?;
        file.write_all(content.as_bytes()).await.map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e.to_string()),
            )
        })?;
        // tokio File 的写入先进内部缓冲，必须显式 flush 确保落盘
        file.flush().await.map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e.to_string()),
            )
        })?;
    }

    #[cfg(not(unix))]
    {
        tokio::fs::write(path, content).await.map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e.to_string()),
            )
        })?;
    }

    Ok(())
}
