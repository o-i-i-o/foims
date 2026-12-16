use super::*;
use crate::crypto::decrypt_credential_async;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// 构造一次性临时目录；纳秒时戳避免同进程多线程测试撞名。
fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "foims-crypto-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    match fs::remove_dir_all(&base) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("清理旧临时密钥目录 {} 失败: {error}", base.display()),
    }
    if let Err(error) = fs::create_dir_all(&base) {
        panic!("创建临时密钥目录 {} 失败: {error}", base.display());
    }
    base
}

/// 临时目录内的主/备密钥路径（与生产同名规则）。
fn key_paths_in(base: &Path) -> (String, String) {
    let key_path = base.join("encryption.key").to_string_lossy().into_owned();
    let backup_path = backup_path_for(&key_path);
    (key_path, backup_path)
}

#[test]
fn test_load_key_material_generates_and_persists() {
    // 主/备均缺失：新生成 32 字节密钥，以 0600 落盘并同步写备份
    let base = temp_dir("gen");
    let (key_path, backup_path) = key_paths_in(&base);
    let (key, generated) = load_key_material(&key_path, &backup_path)
        .unwrap_or_else(|e| panic!("首次加载应生成密钥: {e}"));
    assert!(generated, "应标记为新生成");
    assert_eq!(key.len(), 32, "加密密钥应为 32 字节");
    assert_eq!(fs::read(&key_path).unwrap_or_default(), key);
    assert_eq!(fs::read(&backup_path).unwrap_or_default(), key);
    let mode = fs::metadata(&key_path).map(|m| m.permissions().mode()).ok();
    assert_eq!(mode.map(|m| m & 0o777), Some(0o600), "密钥文件应为 0600");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_load_key_material_reuses_existing_key() {
    // 主密钥已存在且长度合法：直接复用，不重新生成
    let base = temp_dir("reuse");
    let (key_path, backup_path) = key_paths_in(&base);
    let existing = vec![0x11u8; 32];
    write_key_file(&key_path, &existing).unwrap_or_else(|e| panic!("预置主密钥失败: {e}"));
    let (key, generated) = load_key_material(&key_path, &backup_path)
        .unwrap_or_else(|e| panic!("已有密钥加载应成功: {e}"));
    assert!(!generated, "复用既有密钥不应标记新生成");
    assert_eq!(key, existing);
    // 加载成功后备份应被同步刷新；再次加载已一致的主备副本也应正常。
    assert_eq!(fs::read(&backup_path).unwrap_or_default(), existing);
    let (again, generated_again) = load_key_material(&key_path, &backup_path)
        .unwrap_or_else(|e| panic!("主备一致时再次加载应成功: {e}"));
    assert!(!generated_again);
    assert_eq!(again, existing);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_load_key_material_refuses_to_overwrite_mismatched_backup() {
    // 等长但错误的主密钥不得覆盖可能正确的备份；两个文件都必须原样保留。
    let base = temp_dir("mismatch");
    let (key_path, backup_path) = key_paths_in(&base);
    let main_key = vec![0x11u8; 32];
    let backup_key = vec![0x22u8; 32];
    write_key_file(&key_path, &main_key).unwrap_or_else(|e| panic!("预置主密钥失败: {e}"));
    write_key_file(&backup_path, &backup_key).unwrap_or_else(|e| panic!("预制备份密钥失败: {e}"));

    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::BackupKeyMismatch {
            key_path: error_key_path,
            backup_path: error_backup_path,
        }) => {
            assert_eq!(error_key_path, key_path);
            assert_eq!(error_backup_path, backup_path);
        }
        other => panic!("主备不一致应 fail-closed，实际: {other:?}"),
    }
    assert_eq!(fs::read(&key_path).unwrap_or_default(), main_key);
    assert_eq!(fs::read(&backup_path).unwrap_or_default(), backup_key);
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn test_existing_key_fails_closed_when_missing_backup_cannot_be_created() {
    use std::os::unix::fs::symlink;

    let base = temp_dir("backup-create-fail");
    let (key_path, backup_path) = key_paths_in(&base);
    let existing = vec![0x44u8; 32];
    write_key_file(&key_path, &existing).unwrap_or_else(|e| panic!("预置主密钥失败: {e}"));
    // 悬空符号链接使 fs::read 得到 NotFound，但创建/截断备份因目标父目录
    // 不存在而失败；不依赖 chmod，root 下结果同样确定。
    symlink(base.join("missing-parent/key"), &backup_path)
        .unwrap_or_else(|e| panic!("构造悬空备份链接失败: {e}"));

    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::BackupKeyWriteFailed(_)) => {}
        other => panic!("备份不存在且创建失败必须拒绝启动，实际: {other:?}"),
    }
    assert_eq!(fs::read(&key_path).unwrap_or_default(), existing);
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn test_new_key_fails_when_backup_write_fails() {
    use std::os::unix::fs::symlink;

    let base = temp_dir("new-backup-fail");
    let (key_path, backup_path) = key_paths_in(&base);
    symlink(base.join("missing-parent/key"), &backup_path)
        .unwrap_or_else(|e| panic!("构造悬空备份链接失败: {e}"));

    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::BackupKeyWriteFailed(_)) => {}
        other => panic!("新密钥备份失败必须返回启动错误，实际: {other:?}"),
    }
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn test_load_key_material_tightens_existing_wide_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let base = temp_dir("tighten-mode");
    let (key_path, backup_path) = key_paths_in(&base);
    let existing = vec![0x33u8; 32];
    fs::write(&key_path, &existing).unwrap_or_else(|e| panic!("预置主密钥失败: {e}"));
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644))
        .unwrap_or_else(|e| panic!("设置宽权限失败: {e}"));

    let (key, generated) = load_key_material(&key_path, &backup_path)
        .unwrap_or_else(|e| panic!("加载宽权限密钥应成功并收紧权限: {e}"));
    assert!(!generated);
    assert_eq!(key, existing);

    let mode = fs::metadata(&key_path)
        .unwrap_or_else(|e| panic!("读取主密钥元数据失败: {e}"))
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "既有主密钥必须收紧为 0600");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_load_key_material_restores_from_backup_only() {
    // 仅备份存在：恢复密钥并回写主文件
    let base = temp_dir("restore");
    let (key_path, backup_path) = key_paths_in(&base);
    let backup_key = vec![0x22u8; 32];
    write_key_file(&backup_path, &backup_key).unwrap_or_else(|e| panic!("预制备份密钥失败: {e}"));
    let (key, generated) = load_key_material(&key_path, &backup_path)
        .unwrap_or_else(|e| panic!("备份恢复应成功: {e}"));
    assert!(!generated, "备份恢复不是新生成");
    assert_eq!(key, backup_key);
    assert_eq!(
        fs::read(&key_path).unwrap_or_default(),
        backup_key,
        "应回写主文件"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_load_key_material_rejects_bad_lengths() {
    // 主密钥长度非法/仅备份且备份长度非法：均拒绝，绝不生成新密钥覆盖备份
    let base = temp_dir("length");
    let (key_path, backup_path) = key_paths_in(&base);

    fs::write(&key_path, b"too-short").unwrap_or_else(|e| panic!("写入短密钥失败: {e}"));
    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::KeyLengthInvalid(len)) => assert_eq!(len, 9),
        other => panic!("应报主密钥长度非法，实际: {other:?}"),
    }
    let _ = fs::remove_file(&key_path);

    fs::write(&backup_path, vec![0u8; 31]).unwrap_or_else(|e| panic!("写入短备份失败: {e}"));
    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::BackupKeyLengthInvalid(len)) => assert_eq!(len, 31),
        other => panic!("应报备份密钥长度非法，实际: {other:?}"),
    }
    // fail-closed：备份内容不得被新密钥覆盖
    assert_eq!(
        fs::read(&backup_path).unwrap_or_default(),
        vec![0u8; 31],
        "拒绝启动路径不应碰备份文件"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_load_key_material_fail_closed_on_unreadable_backup() {
    // 仅备份存在但不可读：返回 BackupKeyReadFailed，绝不生成新密钥覆盖
    let base = temp_dir("unreadable");
    let (key_path, backup_path) = key_paths_in(&base);
    // 用同名目录冒充备份文件：非特权下 fs::read 必失败（不依赖 chmod，root 也读不了）
    fs::create_dir_all(&backup_path).unwrap_or_else(|e| panic!("构造不可读备份失败: {e}"));
    match load_key_material(&key_path, &backup_path) {
        Err(CryptoKeyError::BackupKeyReadFailed(_)) => {}
        other => panic!("应报备份读取失败，实际: {other:?}"),
    }
    assert!(!Path::new(&key_path).exists(), "不应生成新主密钥文件");
    let _ = fs::remove_dir_all(&base);
}

// 真实 /etc 密钥链路（环境不满足时跳过，不断言）

/// 真实密钥目录是否可正常加载（CI/非 root 开发机下不可写，此时
/// 上面的临时目录测试已覆盖全部失败分支，这里仅验证生产装配）
fn real_key_available() -> bool {
    ensure_encryption_key().is_ok()
}

#[test]
fn test_get_encryption_key_shape_and_stability() {
    // 密钥可用时：长度必须为 32 字节（AES-256），OnceLock 保证多次获取一致
    if !real_key_available() {
        return;
    }
    let key1 = ensure_encryption_key().unwrap_or_default();
    let key2 = ensure_encryption_key().unwrap_or_default();
    assert_eq!(key1.len(), 32, "加密密钥应为 32 字节");
    assert_eq!(key1, key2, "同一进程内密钥应保持稳定");
}

#[test]
fn test_check_key_integrity_returns_ok() {
    // 密钥可用时完整性检查应通过（长度校验 + 备份比对仅记日志）
    if !real_key_available() {
        return;
    }
    let result = check_key_integrity();
    assert!(result.is_ok(), "密钥完整性检查应通过");
}

#[tokio::test]
async fn test_decrypt_credential_async_none_passthrough() {
    // None 输入直接透传，不触发加解密（无密钥依赖，任何环境可跑）
    let result = decrypt_credential_async(None).await;
    assert!(result.is_ok(), "None 输入应成功透传");
    assert_eq!(result.ok().flatten(), None);
}

#[tokio::test]
async fn test_decrypt_credential_async_invalid_value() {
    // 非法密文经异步链路返回错误（公开链路，需真实密钥；环境不满足时跳过）
    if !real_key_available() {
        return;
    }
    let result = decrypt_credential_async(Some("!!!bad-base64!!!")).await;
    assert!(result.is_err(), "非法密文应返回错误");
}
