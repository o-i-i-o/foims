//! 崩溃安全的原子文件写入助手。

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use uuid::Uuid;

/// 临时文件创建冲突时的最大重试次数。
const CREATE_TEMP_RETRIES: u32 = 16;

/// 在目标文件同目录创建唯一临时文件，并以 0600 作为新文件默认权限。
fn create_temp_file(target: &Path) -> io::Result<(PathBuf, File)> {
    let Some(file_name) = target.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目标路径缺少文件名，无法创建同目录临时文件",
        ));
    };

    for _ in 0..CREATE_TEMP_RETRIES {
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".{}.tmp", Uuid::new_v4()));
        let temp_path = target.with_file_name(temp_name);

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        match options.open(&temp_path) {
            Ok(file) => return Ok((temp_path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "多次尝试后仍无法创建唯一临时文件",
    ))
}

/// Unix 下让临时文件继承目标既有权限；目标不存在时保留创建时的 0600。
#[cfg(unix)]
fn inherit_target_permissions(file: &File, target: &Path) -> io::Result<()> {
    match fs::metadata(target) {
        Ok(metadata) => file.set_permissions(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// 清理失败的临时文件；若清理也失败，则在原错误中补充清理错误。
fn cleanup_temp_file(temp_path: &Path, original: io::Error) -> io::Error {
    match fs::remove_file(temp_path) {
        Ok(()) => original,
        Err(cleanup_error) if cleanup_error.kind() == io::ErrorKind::NotFound => original,
        Err(cleanup_error) => io::Error::new(
            original.kind(),
            format!(
                "{original}；清理临时文件 {} 失败: {cleanup_error}",
                temp_path.display()
            ),
        ),
    }
}

/// 取得可打开的父目录；单段相对路径的 `parent()` 为空，需归一为 `.`。
fn sync_parent_dir(target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let parent = match target.parent() {
            Some(path) if !path.as_os_str().is_empty() => path,
            _ => Path::new("."),
        };
        let dir = File::open(parent)?;
        dir.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = target;
    }
    Ok(())
}

/// 完整写入并同步临时文件后，通过同文件系统 rename 原子替换目标。
///
/// 新文件在 Unix 上使用 0600；目标已存在时继承其权限，避免替换后改变
/// 原有访问控制。写入、同步、权限设置或 rename 失败时清理临时文件，
/// 不会截断目标旧文件。
pub fn write_atomic(path: impl AsRef<Path>, contents: &[u8]) -> io::Result<()> {
    let target = path.as_ref();
    let (temp_path, mut file) = create_temp_file(target)?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(contents)?;
        #[cfg(unix)]
        inherit_target_permissions(&file, target)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(error) = write_result {
        return Err(cleanup_temp_file(&temp_path, error));
    }
    drop(file);

    if let Err(error) = fs::rename(&temp_path, target) {
        return Err(cleanup_temp_file(&temp_path, error));
    }

    // 持久化 rename 本身：文件内容 fsync 只保证 inode 数据，掉电后目录项
    // 仍可能回到旧状态。Unix 上对父目录 fsync 完成最后的崩溃一致性。
    sync_parent_dir(target)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "foims-common-fs-{tag}-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        fs::create_dir_all(&path).unwrap_or_else(|e| panic!("创建测试目录失败: {e}"));
        path
    }

    #[test]
    fn 原子写入_完整替换旧内容() {
        let dir = test_dir("content");
        let target = dir.join("app.toml");
        fs::write(&target, b"old").unwrap_or_else(|e| panic!("写入旧文件失败: {e}"));

        write_atomic(&target, b"new-content").unwrap_or_else(|e| panic!("原子写入失败: {e}"));

        assert_eq!(
            fs::read(&target).unwrap_or_else(|e| panic!("读取目标文件失败: {e}")),
            b"new-content"
        );
        let entries = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读取测试目录失败: {e}"))
            .count();
        assert_eq!(entries, 1, "成功 rename 后不应残留临时文件");
        fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理测试目录失败: {e}"));
    }

    #[cfg(unix)]
    #[test]
    fn 原子写入_新文件为0600且保留目标既有权限() {
        use std::os::unix::fs::PermissionsExt;

        let dir = test_dir("mode");
        let new_target = dir.join("new.key");
        write_atomic(&new_target, b"secret").unwrap_or_else(|e| panic!("写入新文件失败: {e}"));
        let new_mode = fs::metadata(&new_target)
            .unwrap_or_else(|e| panic!("读取新文件权限失败: {e}"))
            .permissions()
            .mode();
        assert_eq!(new_mode & 0o777, 0o600);

        let existing = dir.join("existing.conf");
        fs::write(&existing, b"old").unwrap_or_else(|e| panic!("写入旧配置失败: {e}"));
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o640))
            .unwrap_or_else(|e| panic!("设置旧配置权限失败: {e}"));
        write_atomic(&existing, b"new").unwrap_or_else(|e| panic!("替换旧配置失败: {e}"));
        let existing_mode = fs::metadata(&existing)
            .unwrap_or_else(|e| panic!("读取替换后权限失败: {e}"))
            .permissions()
            .mode();
        assert_eq!(existing_mode & 0o777, 0o640);

        fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理测试目录失败: {e}"));
    }

    #[test]
    fn 原子写入_单段相对路径的父目录归一为当前目录() {
        // 复现 config.toml 这类单段相对路径：Path::parent() 返回 Some("")，
        // 同步前必须归一为 "."，否则 rename 成功后会误报失败。
        let target = Path::new("config.toml");
        sync_parent_dir(target).unwrap_or_else(|e| panic!("同步当前目录失败: {e}"));
    }

    #[test]
    fn 原子写入_rename失败时清理临时文件() {
        let dir = test_dir("cleanup");
        // 目标为目录会使文件到目录的 rename 失败，用于确定性地验证清理分支。
        let target = dir.join("target-is-dir");
        fs::create_dir(&target).unwrap_or_else(|e| panic!("创建目标目录失败: {e}"));

        let result = write_atomic(&target, b"payload");
        assert!(result.is_err(), "rename 到目录应返回错误");

        let temp_entries: Vec<_> = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读取测试目录失败: {e}"))
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(temp_entries.is_empty(), "失败后不应残留临时文件");
        fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("清理测试目录失败: {e}"));
    }
}
