//! 加密密钥生成、主备恢复、权限收紧与进程级缓存。

use rand::RngExt;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use crate::{log_error, log_info, log_warn};

/// 加密密钥加载/保存失败原因。
///
/// 动态参数统一为 String（io::Error 不可克隆）：错误值需存入
/// `OnceLock<Result<_, _>>` 供后续调用方映射，因此派生 Clone。
#[derive(Debug, Clone, thiserror::Error)]
pub enum CryptoKeyError {
    #[error("无法获取加密密钥目录的父目录: {0}")]
    KeyDirInvalid(String),
    #[error("创建加密密钥目录失败: {0}")]
    KeyDirCreateFailed(String),
    #[error("加密密钥文件长度不正确（期望32字节，实际{0}字节），请重新生成密钥")]
    KeyLengthInvalid(usize),
    #[error("读取加密密钥文件失败: {0}")]
    KeyReadFailed(String),
    #[error(
        "备份密钥长度也不正确（期望32字节，实际{0}字节）。为避免生成新密钥覆盖唯一备份、导致存量密文永久不可解密，拒绝启动；请手工恢复 /etc/foims/encryption.key 后重试"
    )]
    BackupKeyLengthInvalid(usize),
    #[error(
        "读取备份密钥也失败: {0}。为避免生成新密钥覆盖唯一备份、导致存量密文永久不可解密，拒绝启动；请手工恢复 /etc/foims/encryption.key 后重试"
    )]
    BackupKeyReadFailed(String),
    #[error(
        "主密钥 {key_path} 与现有备份 {backup_path} 不一致，已停止覆盖备份并保留两个文件；请人工核对并确认正确密钥后再启动"
    )]
    BackupKeyMismatch {
        key_path: String,
        backup_path: String,
    },
    #[error("同步备份前读取现有备份失败: {0}；为避免覆盖可能唯一的正确备份，已停止启动")]
    BackupSyncReadFailed(String),
    #[error("保存加密密钥失败: {0}")]
    KeyWriteFailed(String),
    #[error("创建或同步备份密钥失败: {0}；为避免唯一密钥副本未受保护，拒绝继续启动")]
    BackupKeyWriteFailed(String),
    #[error("收紧加密密钥文件权限失败: {0}")]
    KeyPermissionFailed(String),
}

/// 进程级加密密钥：`Result` 入锁，加载失败在使用处映射为错误而非 panic。
static ENCRYPTION_KEY: OnceLock<Result<Vec<u8>, CryptoKeyError>> = OnceLock::new();

/// Unix 上将已存在的常规密钥文件权限收紧为 0600。
/// 目录等非普通文件交给后续读取流程报错，不在此修改其权限。
#[cfg(unix)]
fn tighten_existing_key_permissions(path: &str) -> Result<(), CryptoKeyError> {
    if Path::new(path).is_file() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| CryptoKeyError::KeyPermissionFailed(e.to_string()))?;
    }
    Ok(())
}

/// 以 0600 权限写入密钥文件（覆盖已存在内容）。
/// OpenOptions 的 mode 只约束新建文件，因此打开后再通过文件描述符
/// 设置权限，确保既有宽权限文件也会被收紧（security-review I-6）。
fn write_key_file(path: &str, key: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(key)
}

/// 备份是密钥恢复的最后手段，创建/同步失败必须由启动流程 fail-closed。
fn write_key_backup(path: &str, key: &[u8]) -> Result<(), CryptoKeyError> {
    write_key_file(path, key).map_err(|e| CryptoKeyError::BackupKeyWriteFailed(e.to_string()))?;
    log_info!("log.crypto.key_backed_up", path = path);
    Ok(())
}

/// 由主密钥文件路径推导备份文件路径（同名 + `.backup` 后缀）。
pub(super) fn backup_path_for(key_path: &str) -> String {
    format!("{key_path}.backup")
}

/// 生产密钥文件路径：`(主密钥, 备份密钥)`，主密钥固定 /etc/foims/encryption.key，
/// 备份名按 [`backup_path_for`] 规则派生。
fn get_key_paths() -> (String, String) {
    let app_name = "foims";
    let key_path = format!("/etc/{app_name}/encryption.key");
    let key_backup_path = backup_path_for(&key_path);
    (key_path, key_backup_path)
}

/// 生成 32 字节（AES-256）随机密钥。
fn generate_key_material() -> Vec<u8> {
    let mut key = vec![0u8; 32];
    rand::rng().fill(&mut key);
    key
}

/// 密钥材料加载核心：全部路径参数化，不落进程级缓存，供生产装配与
/// 单元测试（临时目录）共用同一实现，避免测试依赖真实 /etc 密钥文件。
///
/// 返回值第二项标记「本次是否新生成密钥」；分支语义与
/// [`load_encryption_key`] 完全一致（fail-closed 规则见该函数注释）。
fn load_key_material(
    key_path: &str,
    key_backup_path: &str,
) -> Result<(Vec<u8>, bool), CryptoKeyError> {
    // 复用既有主/备密钥时不会都经过 write_key_file，必须在读取前收紧
    // 旧文件权限；chmod 失败按 fail-closed 处理，避免继续放宽暴露。
    #[cfg(unix)]
    {
        tighten_existing_key_permissions(key_path)?;
        tighten_existing_key_permissions(key_backup_path)?;
    }

    if Path::new(key_path).exists() {
        match fs::read(key_path) {
            Ok(key) if key.len() == 32 => {
                // 主密钥长度合法不等于内容正确。覆盖备份前必须比对现有备份：
                // 不一致时两个文件都可能是唯一正确副本，禁止任何一方覆盖另一方。
                let backup_matches = match fs::read(key_backup_path) {
                    Ok(backup) if backup == key => true,
                    Ok(_) => {
                        log_error!(
                            "log.crypto.backup_mismatch_refuse_overwrite",
                            main_path = key_path,
                            backup_path = key_backup_path
                        );
                        return Err(CryptoKeyError::BackupKeyMismatch {
                            key_path: key_path.to_string(),
                            backup_path: key_backup_path.to_string(),
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                    Err(e) => return Err(CryptoKeyError::BackupSyncReadFailed(e.to_string())),
                };
                // 已一致的备份无需重写；缺失备份必须成功补齐，不能只告警。
                if !backup_matches {
                    write_key_backup(key_backup_path, &key)?;
                }
                return Ok((key, false));
            }
            Ok(key) => {
                return Err(CryptoKeyError::KeyLengthInvalid(key.len()));
            }
            Err(e) => {
                log_error!("log.crypto.key_read_failed", error = e);
                if Path::new(key_backup_path).exists() {
                    log_warn!("log.crypto.restore_from_backup");
                    match fs::read(key_backup_path) {
                        Ok(key) if key.len() == 32 => {
                            log_info!("log.crypto.key_restored");
                            write_key_file(key_path, &key).map_err(|e| {
                                CryptoKeyError::KeyWriteFailed(e.to_string())
                            })?;
                            return Ok((key, false));
                        }
                        Ok(key) => {
                            return Err(CryptoKeyError::BackupKeyLengthInvalid(key.len()));
                        }
                        Err(e) => {
                            return Err(CryptoKeyError::BackupKeyReadFailed(e.to_string()));
                        }
                    }
                }
                return Err(CryptoKeyError::KeyReadFailed(e.to_string()));
            }
        }
    }

    if Path::new(key_backup_path).exists() {
        log_warn!("log.crypto.backup_only_detected");
        match fs::read(key_backup_path) {
            Ok(key) if key.len() == 32 => {
                log_info!("log.crypto.key_restored");
                write_key_file(key_path, &key)
                    .map_err(|e| CryptoKeyError::KeyWriteFailed(e.to_string()))?;
                return Ok((key, false));
            }
            // fail-closed：主密钥缺失且备份不可用（读取失败/长度非法）时
            // 必须拒绝启动，绝不生成新密钥覆盖备份——旧密钥唯一残存副本被
            // 销毁后，SMTP/SNMP 等存量 AES-GCM 密文将永久不可解密
            Ok(key) => {
                return Err(CryptoKeyError::BackupKeyLengthInvalid(key.len()));
            }
            Err(e) => {
                return Err(CryptoKeyError::BackupKeyReadFailed(e.to_string()));
            }
        }
    }

    log_info!("log.crypto.key_generating", path = key_path);
    let key = generate_key_material();

    // 新密钥必须成功落盘：否则下次启动会再生成新密钥，历史密文全部无法解密
    write_key_file(key_path, &key).map_err(|e| CryptoKeyError::KeyWriteFailed(e.to_string()))?;
    write_key_backup(key_backup_path, &key)?;

    log_info!("log.crypto.key_generated", path = key_path);
    Ok((key, true))
}

/// 加载（必要时生成）加密密钥。
///
/// 生产路径禁止 panic：所有失败分支均以 `CryptoKeyError` 返回，
/// 由调用方决定退出或报错。
fn load_encryption_key() -> Result<Vec<u8>, CryptoKeyError> {
    let (key_path, key_backup_path) = get_key_paths();

    let Some(key_dir) = Path::new(&key_path).parent() else {
        return Err(CryptoKeyError::KeyDirInvalid(key_path.clone()));
    };
    if !key_dir.exists()
        && let Err(e) = fs::create_dir_all(key_dir)
    {
        return Err(CryptoKeyError::KeyDirCreateFailed(e.to_string()));
    }

    load_key_material(&key_path, &key_backup_path).map(|(key, _generated)| key)
}

/// 获取进程级加密密钥（首次调用时加载，之后复用缓存结果）。
///
/// 加载失败时返回错误：调用方（加解密/完整性检查）据此向上传递错误，
/// 主程序启动路径据此以 Err 退出，不再 panic。
pub fn ensure_encryption_key() -> Result<&'static [u8], CryptoKeyError> {
    let initialized = ENCRYPTION_KEY.get_or_init(load_encryption_key);
    initialized.as_deref().map_err(std::clone::Clone::clone)
}

/// 密钥完整性自检（供启动期调用）：主密钥长度非法返回 Err；
/// 备份缺失/不可读/与主密钥不一致仅记告警、不阻断启动。
pub fn check_key_integrity() -> Result<(), String> {
    let key = ensure_encryption_key().map_err(|e| e.to_string())?;
    if key.len() != 32 {
        return Err(format!("密钥长度不正确: {}字节（期望32字节）", key.len()));
    }

    let (key_path, backup_path) = get_key_paths();
    log_info!("log.crypto.integrity_check_passed");
    log_info!("log.crypto.main_key_path", path = key_path);
    log_info!("log.crypto.backup_key_path", path = backup_path);

    if Path::new(&backup_path).exists() {
        match fs::read(&backup_path) {
            Ok(backup_key) if backup_key == key => {
                log_info!("log.crypto.backup_integrity_passed");
            }
            Ok(_) => {
                log_warn!("log.crypto.backup_mismatch");
                log_warn!("log.crypto.backup_mismatch_recent");
                log_warn!("log.crypto.backup_mismatch_corruption");
            }
            Err(e) => {
                log_warn!("log.crypto.backup_read_failed", error = e);
            }
        }
    } else {
        log_warn!("log.crypto.backup_missing");
    }

    Ok(())
}

#[cfg(test)]
mod tests;
