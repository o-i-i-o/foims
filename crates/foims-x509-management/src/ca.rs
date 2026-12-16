//! 站点根 CA 与导入 CA 池管理：生成、导入、状态查询与导出。
//!
//! CA 存储分两处：
//! - 站点根 CA：`/etc/ssl/foims-ca/`（ca.pem + 可选 ca.key），由"生成CA"写入，
//!   是程序 HTTPS 与终端信任的默认签发 CA；
//! - 导入 CA 池：`/etc/ssl/foims-import-cas/{id}/`（ca.pem + ca.key），
//!   由"导入CA"写入，仅作为证书签发的备选 CA，不改变站点根 CA。
//!
//! 证书生成强制由 CA 签发（根 CA 或导入 CA 池中任选，无 CA 时拒绝生成），
//! 不再提供自签名回退。
//!
//! CA 证书本身是公开数据，私钥绝不允许通过任何接口外发。

mod sync;
#[cfg(test)]
mod tests;
mod validation;

pub(crate) use validation::{
    build_dn_fields, ensure_key_matches_with_message, validate_ca, validate_dn_fields,
    validate_generate_ca_request,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use foims_common::msg;
use serde::{Deserialize, Serialize};

use crate::error::CertManagerError;
use crate::generate::write_key_file;

/// 站点 CA 存储目录
pub const CA_DIR: &str = "/etc/ssl/foims-ca";
/// 导入 CA 池目录（每个 CA 独立子目录：ca.pem + ca.key）
pub const IMPORT_CA_DIR: &str = "/etc/ssl/foims-import-cas";
/// 站点根 CA 在 CA 列表中的固定标识
pub const ROOT_CA_ID: &str = "root";

const CA_CERT_FILE: &str = "ca.pem";
const CA_KEY_FILE: &str = "ca.key";

const DEFAULT_CA_VALIDITY_DAYS: i64 = 7300;
const MAX_CA_VALIDITY_DAYS: i64 = 36500;

/// 导入 CA 目录名冲突重试上限（毫秒时间戳下冲突概率极低，仅作有界保护）
const MAX_DIR_NAME_RETRIES: u64 = 100;

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct GenerateCaRequest {
    pub common_name: String,
    pub organization: Option<String>,
    pub organizational_unit: Option<String>,
    pub country: Option<String>,
    pub state: Option<String>,
    pub locality: Option<String>,
    /// 有效期（天），缺省 7300（约 20 年）
    pub validity_days: Option<i32>,
}

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct CaStatus {
    pub available: bool,
    /// 私钥是否在本机（决定能否签发证书）
    pub has_key: bool,
    pub subject_cn: Option<String>,
    pub issuer_cn: Option<String>,
    pub not_before: Option<chrono::DateTime<chrono::Utc>>,
    pub not_after: Option<chrono::DateTime<chrono::Utc>>,
    pub days_remaining: Option<i64>,
}

/// CA 列表项（证书生成弹窗的 CA 下拉框数据源）
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct CaInfo {
    /// CA 标识：根 CA 固定为 "root"，导入 CA 为其目录名
    pub id: String,
    /// CA 主题 CN
    pub name: Option<String>,
    /// 来源："root"（自生成根 CA）/ "imported"（导入 CA）
    pub source: String,
    /// 私钥是否在本机（无私钥的 CA 不能签发）
    pub has_key: bool,
    pub not_before: Option<chrono::DateTime<chrono::Utc>>,
    pub not_after: Option<chrono::DateTime<chrono::Utc>>,
    pub days_remaining: Option<i64>,
}

pub(crate) fn root_ca_cert_path() -> PathBuf {
    Path::new(CA_DIR).join(CA_CERT_FILE)
}

/// 生成路径专用：create_new 独占写入目标文件。
/// 不走临时文件 + rename——rename 是覆盖语义，两个并发生成会以
/// 「B 证书 + A 私钥」错配收场；create_new 使后到者直接 Conflict，
/// 且任何时刻都不可能出现被覆盖一半的证书文件。
async fn write_ca_cert_exclusive(target: &Path, cert_pem: &[u8]) -> Result<(), CertManagerError> {
    use tokio::io::AsyncWriteExt;

    let mut file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .await
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(CertManagerError::Conflict(msg(
                "server.certificate.ca_already_exists",
            )));
        }
        Err(e) => {
            return Err(CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e),
            ));
        }
    };

    let write_result: std::io::Result<()> = async {
        file.write_all(cert_pem).await?;
        file.sync_all().await
    }
    .await;
    write_result.map_err(|e| {
        CertManagerError::Internal(msg("server.certificate.write_failed").with("error", e))
    })
}

pub(crate) fn root_ca_key_path() -> PathBuf {
    Path::new(CA_DIR).join(CA_KEY_FILE)
}

fn import_ca_dir(id: &str) -> PathBuf {
    Path::new(IMPORT_CA_DIR).join(id)
}

/// CA 标识只允许出现字母数字与连字符/下划线，防止路径穿越
fn valid_ca_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 读取站点 CA 证书 PEM；仅 NotFound 表示无 CA，权限/IO 错误向上传播。
async fn read_ca_cert() -> Result<Option<Vec<u8>>, CertManagerError> {
    read_ca_cert_at(&root_ca_cert_path()).await
}

/// 按路径读取 CA 证书，供生产固定目录与临时目录测试共用。
pub(crate) async fn read_ca_cert_at(path: &Path) -> Result<Option<Vec<u8>>, CertManagerError> {
    match tokio::fs::read(path).await {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CertManagerError::Internal(
            msg("server.certificate.read_failed")
                .with("path", path.display().to_string())
                .with("error", e),
        )),
    }
}

/// 生成自签名根 CA 并写入 CA 目录，返回证书路径。
///
/// 覆盖保护：ca.pem 或 ca.key 任一已存在即返回 Conflict（站点根 CA 重建属高危
/// 操作，会使既有叶子证书与 HTTPS 信任全部失效，需先删除旧 CA 再生成）。
/// x509v3 扩展：BasicConstraints CA:TRUE（无路径长度限制）、
/// KeyUsage 含 keyCertSign/cRLSign，不含 EKU（CA 不做终端认证）。
pub async fn generate_ca(req: GenerateCaRequest) -> Result<PathBuf, CertManagerError> {
    // 统一请求校验（CN/组织/国家，country 先 trim 再判长度，与叶子证书同口径）
    validate_generate_ca_request(&req)?;

    // 与 cert-only 导入使用同一把路径锁，避免“生成检查通过后被导入覆盖”
    // 或导入删钥与生成写钥交错。
    let cert_path = root_ca_cert_path();
    let key_path = root_ca_key_path();
    let cert_lock = crate::file_lock(&cert_path)?;
    let key_lock = crate::file_lock(&key_path)?;
    let _cert_guard = cert_lock.lock().await;
    let _key_guard = key_lock.lock().await;

    // 覆盖保护（先于任何写入）：任一文件已存在即拒绝，不提供静默覆盖；
    // 存在性检查的权限/IO 失败不能被当作“不存在”后继续写入。
    let cert_exists = crate::path_exists(&cert_path).await?;
    let key_exists = crate::path_exists(&key_path).await?;
    if cert_exists || key_exists {
        return Err(CertManagerError::Conflict(msg(
            "server.certificate.ca_already_exists",
        )));
    }

    let validity_days = req
        .validity_days
        .map_or(DEFAULT_CA_VALIDITY_DAYS, i64::from)
        .clamp(1, MAX_CA_VALIDITY_DAYS);

    tokio::fs::create_dir_all(CA_DIR).await.map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", e.to_string()),
        )
    })?;

    let generation =
        tokio::task::spawn_blocking(move || sync::generate_root_ca(req, validity_days))
            .await
            .map_err(|e| {
                CertManagerError::Internal(
                    msg("server.certificate.generate_failed").with("error", e.to_string()),
                )
            })??;

    // 先写证书后写私钥：create_new 独占创建使并发生成/已存在直接
    // Conflict；私钥写失败至多留下"仅证书不可签发"的一致状态
    //（cert-only），不会出现"新 key + 旧 cert"的错配
    write_ca_cert_exclusive(&cert_path, generation.0.as_bytes()).await?;
    write_key_file(&key_path, &generation.1).await?;

    Ok(cert_path)
}

/// 导入已有 CA（证书 + 私钥），写入导入 CA 池的独立子目录，返回该目录。
///
/// 校验：证书可解析、BasicConstraints CA:TRUE、私钥可解析且与证书公钥匹配。
/// 导入 CA 不覆盖站点根 CA；目录以 `import_{毫秒时间戳}` 命名，并用
/// `create_dir` 原子独占创建（已存在即失败），冲突时按序号重试（有界），
/// 消除"预检-创建"之间的 check-then-act 竞态窗口。
pub async fn import_ca(cert_pem: Vec<u8>, key_pem: Vec<u8>) -> Result<PathBuf, CertManagerError> {
    if cert_pem.is_empty() || key_pem.is_empty() {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.ca_key_required",
        )));
    }
    let key_pem = String::from_utf8_lossy(&key_pem).to_string();
    // 解析与匹配校验移入阻塞线程（KeyPair::from_pem 涉及密钥计算）
    let validated = {
        let cert_for_check = cert_pem.clone();
        let key_for_check = key_pem.clone();
        tokio::task::spawn_blocking(move || validate_ca(&cert_for_check, Some(&key_for_check)))
            .await
            .map_err(|e| {
                CertManagerError::Internal(
                    msg("server.certificate.generate_failed").with("error", e.to_string()),
                )
            })?
    };
    validated?;

    tokio::fs::create_dir_all(IMPORT_CA_DIR)
        .await
        .map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", e.to_string()),
            )
        })?;

    // 目录名：import_{毫秒时间戳}，create_dir 独占创建，冲突时递增序号重试，
    // 保证并发/双击导入互不覆盖、也不交错写同一目录
    let timestamp = chrono::Utc::now().timestamp_millis();
    let mut seq: u64 = 0;
    let target_dir = loop {
        let id = match seq {
            0 => format!("import_{timestamp}"),
            n => format!("import_{timestamp}_{n}"),
        };
        match tokio::fs::create_dir(import_ca_dir(&id)).await {
            Ok(()) => break import_ca_dir(&id),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                seq += 1;
                if seq > MAX_DIR_NAME_RETRIES {
                    return Err(CertManagerError::Internal(
                        msg("server.certificate.write_failed")
                            .with("error", format!("目录名冲突重试耗尽: import_{timestamp}")),
                    ));
                }
            }
            Err(e) => {
                return Err(CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", e.to_string()),
                ));
            }
        }
    };

    // 证书与私钥成对写入，避免新旧错配；证书走临时文件 + rename 原子写
    //（list_cas 会并发清点该目录，不能让读者看到半截 PEM）。
    // 证书写失败时清空本目录：目录由本流程独占创建、仅含本次物料，
    // 不清理会留下无证书的孤儿私钥；清理失败仅记 warn，不掩盖原错误
    write_key_file(&target_dir.join(CA_KEY_FILE), &key_pem).await?;
    if let Err(e) = crate::write_atomic_file(
        target_dir.join(CA_CERT_FILE),
        cert_pem,
        "server.certificate.write_failed",
    )
    .await
    {
        if let Err(cleanup_err) = tokio::fs::remove_dir_all(&target_dir).await {
            foims_common::log_warn!(
                "log.certificate.import_ca_cleanup_failed",
                path = target_dir.display(),
                error = cleanup_err
            );
        }
        return Err(e);
    }

    Ok(target_dir)
}

/// 可指定 CA 文件路径的提交实现，临时目录故障注入测试也走同一生产路径。
pub(crate) async fn commit_ca_files(
    cert_path: PathBuf,
    key_path: PathBuf,
    cert_pem: Vec<u8>,
) -> Result<(), CertManagerError> {
    let cert_lock = crate::file_lock(&cert_path)?;
    let key_lock = crate::file_lock(&key_path)?;
    // 固定按证书、私钥顺序加锁，避免并发提交相互死锁。
    let _cert_guard = cert_lock.lock().await;
    let _key_guard = key_lock.lock().await;

    let Some(parent) = cert_path.parent() else {
        return Err(CertManagerError::Internal(msg(
            "server.certificate.write_failed",
        )));
    };
    tokio::fs::create_dir_all(parent).await.map_err(|e| {
        CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", e.to_string()),
        )
    })?;

    // 先暂存旧证书/私钥内容，任一写入或删除失败都恢复旧物料。
    let old_cert = read_ca_cert_at(&cert_path).await?;
    let old_key = match tokio::fs::read(&key_path).await {
        Ok(data) => Some(data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(CertManagerError::Internal(
                msg("server.certificate.read_failed")
                    .with("path", key_path.display().to_string())
                    .with("error", e),
            ));
        }
    };

    // 全部校验已成功，先移除旧私钥再替换证书：若进程在两步之间崩溃，
    // 至多回到“旧证书且不可签发”的一致状态，不会出现新证书配旧私钥。
    // 删除失败时尚未改动证书，直接返回即可。
    remove_key_if_exists(&key_path).await?;

    // 新 CA 证书是公开物料；common 对不存在的目标默认 0600，这里在
    // 提交后补齐 0644。已有证书仍由 common 继承原权限。
    let cert_existed = old_cert.is_some();
    let commit_result: Result<(), CertManagerError> = async {
        crate::write_atomic_file(
            cert_path.clone(),
            cert_pem,
            "server.certificate.write_failed",
        )
        .await?;
        if !cert_existed {
            set_public_cert_permissions(&cert_path).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = commit_result {
        let rollback = rollback_ca(&cert_path, &key_path, old_cert, old_key).await;
        return Err(merge_commit_error(error, rollback));
    }
    Ok(())
}

/// 新 CA 证书保持公开读取所需的 0644；非 Unix 无 POSIX 权限位可设。
async fn set_public_cert_permissions(path: &Path) -> Result<(), CertManagerError> {
    #[cfg(unix)]
    {
        tokio::fs::set_permissions(path, PermissionsExt::from_mode(0o644))
            .await
            .map_err(|error| {
                CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", error),
                )
            })?;
    }
    #[cfg(not(unix))]
    {
        // 非 Unix 没有 Unix 权限位可设置，路径在该平台无需使用。
        drop(path);
    }
    Ok(())
}

/// 删除 CA 私钥；NotFound 是正常的 cert-only 状态。
async fn remove_key_if_exists(path: &Path) -> Result<(), CertManagerError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CertManagerError::Internal(
            msg("server.certificate.write_failed").with("error", error),
        )),
    }
}

/// 将旧 CA 证书/私钥恢复到提交前状态。恢复本身失败时把详情并入原错误。
async fn rollback_ca(
    cert_path: &Path,
    key_path: &Path,
    old_cert: Option<Vec<u8>>,
    old_key: Option<Vec<u8>>,
) -> Option<CertManagerError> {
    let mut first_error = None;
    match old_cert {
        Some(data) => {
            if let Err(error) = crate::write_atomic_file(
                cert_path.to_path_buf(),
                data,
                "server.certificate.write_failed",
            )
            .await
            {
                first_error = Some(error);
            }
        }
        None => match tokio::fs::remove_file(cert_path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                first_error = Some(CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", error),
                ));
            }
        },
    }
    let key_result = match old_key {
        Some(data) => tokio::task::spawn_blocking({
            let path = key_path.to_path_buf();
            move || sync::write_private_key_new_sync(&path, &data)
        })
        .await
        .map_err(|error| {
            CertManagerError::Internal(
                msg("server.certificate.write_failed").with("error", error.to_string()),
            )
        })
        .and_then(|join_result| {
            join_result.map_err(|error| {
                CertManagerError::Internal(
                    msg("server.certificate.write_failed").with("error", error),
                )
            })
        }),
        None => remove_key_if_exists(key_path).await,
    };
    if let Err(error) = key_result {
        return Some(merge_rollback_errors(first_error, error));
    }
    first_error
}

fn merge_rollback_errors(
    first: Option<CertManagerError>,
    second: CertManagerError,
) -> CertManagerError {
    let Some(first) = first else {
        return second;
    };
    CertManagerError::Internal(
        msg("server.certificate.write_failed")
            .with("reason", "rollback_partial")
            .with("first", first)
            .with("second", second),
    )
}

fn merge_commit_error(
    original: CertManagerError,
    rollback: Option<CertManagerError>,
) -> CertManagerError {
    let Some(rollback) = rollback else {
        return original;
    };
    CertManagerError::Internal(
        msg("server.certificate.write_failed")
            .with("reason", "ca_rollback_failed")
            .with("original", original)
            .with("rollback", rollback),
    )
}

/// 查询 CA 状态（证书不存在时 available=false；IO 故障向上传播）。
pub async fn ca_status() -> Result<CaStatus, CertManagerError> {
    let mut status = CaStatus {
        available: false,
        has_key: false,
        subject_cn: None,
        issuer_cn: None,
        not_before: None,
        not_after: None,
        days_remaining: None,
    };
    let Some(cert_pem) = read_ca_cert().await? else {
        return Ok(status);
    };
    let Some(meta) = crate::listing::parse_cert_metadata(&cert_pem) else {
        return Ok(status);
    };
    status.available = true;
    status.has_key = crate::path_exists(&root_ca_key_path()).await?;
    status.days_remaining = meta
        .not_after
        .map(|na| (na - chrono::Utc::now()).num_days());
    status.subject_cn = meta.subject_cn;
    status.issuer_cn = meta.issuer_cn;
    status.not_before = meta.not_before;
    status.not_after = meta.not_after;
    Ok(status)
}

/// 读取 CA 证书 PEM（导出用，仅站点根 CA）；不存在返回 NotFound。
pub async fn read_ca_cert_pem() -> Result<Vec<u8>, CertManagerError> {
    read_ca_cert()
        .await?
        .ok_or_else(|| CertManagerError::NotFound(msg("server.certificate.ca_not_found")))
}

/// CA 列表：站点根 CA（自生成）在前，导入 CA 池按目录名在后。
/// 根 CA 不存在时列表可能只含导入 CA（或为空）；读取故障不能静默少列。
pub async fn list_cas() -> Result<Vec<CaInfo>, CertManagerError> {
    let mut list = Vec::new();

    let root = ca_status().await?;
    if root.available {
        list.push(CaInfo {
            id: ROOT_CA_ID.to_string(),
            name: root.subject_cn.clone(),
            source: "root".to_string(),
            has_key: root.has_key,
            not_before: root.not_before,
            not_after: root.not_after,
            days_remaining: root.days_remaining,
        });
    }

    let mut entries = match tokio::fs::read_dir(IMPORT_CA_DIR).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(list),
        Err(e) => {
            return Err(CertManagerError::Internal(
                msg("server.certificate.read_failed")
                    .with("path", IMPORT_CA_DIR)
                    .with("error", e),
            ));
        }
    };
    let mut imported = Vec::new();
    loop {
        let entry = match entries.next_entry().await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(e) => {
                return Err(CertManagerError::Internal(
                    msg("server.certificate.read_failed")
                        .with("path", IMPORT_CA_DIR)
                        .with("error", e),
                ));
            }
        };
        let id = entry.file_name().to_string_lossy().to_string();
        if !valid_ca_id(&id) || id == ROOT_CA_ID {
            continue;
        }
        let cert_path = import_ca_dir(&id).join(CA_CERT_FILE);
        let cert_pem = match tokio::fs::read(&cert_path).await {
            Ok(data) => data,
            // 并发删除目录时跳过已消失条目；其他 IO 错误必须返回。
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(CertManagerError::Internal(
                    msg("server.certificate.read_failed")
                        .with("path", cert_path.display().to_string())
                        .with("error", e),
                ));
            }
        };
        let Some(meta) = crate::listing::parse_cert_metadata(&cert_pem) else {
            continue;
        };
        let has_key = crate::path_exists(&import_ca_dir(&id).join(CA_KEY_FILE)).await?;
        imported.push(CaInfo {
            id,
            name: meta.subject_cn,
            source: "imported".to_string(),
            has_key,
            not_before: meta.not_before,
            not_after: meta.not_after,
            days_remaining: meta
                .not_after
                .map(|na| (na - chrono::Utc::now()).num_days()),
        });
    }
    imported.sort_by(|a, b| a.id.cmp(&b.id));
    list.extend(imported);
    Ok(list)
}

/// 按 CA 标识读取证书与私钥 PEM（签发叶子证书用）。
/// id 为空或 "root" 取站点根 CA；否则取导入 CA 池对应目录。
/// 任一文件缺失返回 Ok(None)；权限/IO 故障返回 Err。
pub(crate) async fn load_ca_material_by_id(
    id: Option<&str>,
) -> Result<Option<(String, String)>, CertManagerError> {
    let id = id.unwrap_or(ROOT_CA_ID).trim();
    let (cert_path, key_path) = if id.is_empty() || id == ROOT_CA_ID {
        (root_ca_cert_path(), root_ca_key_path())
    } else if valid_ca_id(id) {
        (
            import_ca_dir(id).join(CA_CERT_FILE),
            import_ca_dir(id).join(CA_KEY_FILE),
        )
    } else {
        return Ok(None);
    };
    let Some(cert) = read_pem_optional(&cert_path, "cert").await? else {
        return Ok(None);
    };
    let Some(key) = read_pem_optional(&key_path, "key").await? else {
        return Ok(None);
    };
    Ok(Some((cert, key)))
}

/// 读取 PEM 文件：仅 NotFound 返回 None；其他 IO 故障不得伪装成物料缺失。
async fn read_pem_optional(path: &Path, kind: &str) -> Result<Option<String>, CertManagerError> {
    match tokio::fs::read_to_string(path).await {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            foims_common::log_warn!(
                "log.certificate.ca_material_read_failed",
                kind = kind,
                path = path.display().to_string(),
                error = e
            );
            Err(CertManagerError::Internal(
                msg("server.certificate.read_failed")
                    .with("path", path.display().to_string())
                    .with("error", e),
            ))
        }
    }
}

/// 按 CA 标识检查证书文件是否存在（生成证书时区分“CA 不存在”与“无私钥”）。
pub(crate) async fn ca_cert_exists(id: Option<&str>) -> Result<bool, CertManagerError> {
    let id = id.unwrap_or(ROOT_CA_ID).trim();
    let path = if id.is_empty() || id == ROOT_CA_ID {
        root_ca_cert_path()
    } else if valid_ca_id(id) {
        import_ca_dir(id).join(CA_CERT_FILE)
    } else {
        return Ok(false);
    };
    crate::path_exists(&path).await
}
