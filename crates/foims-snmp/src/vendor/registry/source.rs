//! 现场 profile 覆盖目录读取；I/O 失败不得伪装成“没有配置”。

use std::fs;
use std::io;
use std::sync::Arc;

use super::error::RegistryError;

pub(super) const PROFILE_DIRS: [&str; 2] = ["/etc/foims/snmp-profiles.d", "./snmp-profiles.d"];

/// 已读取的现场 TOML 文件；path 同时用于覆盖日志与结构化错误。
pub(super) struct SiteFile {
    pub path: std::path::PathBuf,
    pub text: String,
}

/// 读取现场覆盖目录（首个存在路径；均不存在表示未部署覆盖配置）。
///
/// 元数据/目录项/文件读取失败均向上返回，不能把权限或 I/O 故障误当成
/// “没有现场配置”。
pub(super) fn load_site_files() -> Result<Vec<SiteFile>, RegistryError> {
    let mut selected_dir: Option<std::path::PathBuf> = None;
    for dir in PROFILE_DIRS {
        let path = std::path::PathBuf::from(dir);
        match fs::metadata(&path) {
            Ok(_) => {
                selected_dir = Some(path);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(RegistryError::ReadDir {
                    path,
                    source: Arc::new(source),
                });
            }
        }
    }
    let Some(path) = selected_dir else {
        return Ok(Vec::new());
    };

    let entries = fs::read_dir(&path).map_err(|source| RegistryError::ReadDir {
        path: path.clone(),
        source: Arc::new(source),
    })?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| RegistryError::ReadDir {
            path: path.clone(),
            source: Arc::new(source),
        })?;
        let entry_path = entry.path();
        if entry_path.extension().is_some_and(|ext| ext == "toml") {
            paths.push(entry_path);
        }
    }
    paths.sort();

    let mut files = Vec::with_capacity(paths.len());
    for file_path in paths {
        let text = fs::read_to_string(&file_path).map_err(|source| RegistryError::ReadFile {
            path: file_path.clone(),
            source: Arc::new(source),
        })?;
        files.push(SiteFile {
            path: file_path,
            text,
        });
    }
    Ok(files)
}
