//! UDS 启动阶段的同步文件系统操作。
//!
//! 这些函数只在 `block_in_place` 中调用，不包含 async 入口；运行期的
//! socket 连接与删除仍由 Tokio API 处理。

use std::path::Path;

/// UDS 监听器创建失败原因。
pub(super) enum UdsBindError {
    /// socket 文件已被占用（含陈旧残留文件导致 bind 失败），
    /// 由调用方连接探测后决定退出或清理重试。
    AddressInUse,
    /// 其他 IO 错误。
    Io(std::io::Error),
}

/// 创建 UDS 监听器。
///
/// - 自动创建父目录；
/// - 先直接 bind（内核保证独占），不预删 socket 文件，避免误删活跃实例；
/// - 设置 socket 权限 0660，并尽量将属组设为反代进程组。非 root 运行
///   无法改属组时保持 0660 仅属主与同组可访问，并记录告警。
pub(super) fn create_uds_listener(
    path: &str,
    group: &str,
) -> Result<tokio::net::UnixListener, UdsBindError> {
    let socket_path = Path::new(path);

    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent).map_err(UdsBindError::Io)?;
    }

    let listener = match tokio::net::UnixListener::bind(path) {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            return Err(UdsBindError::AddressInUse);
        }
        Err(error) => return Err(UdsBindError::Io(error)),
    };

    use std::os::unix::fs::PermissionsExt;

    match lookup_group_gid(group) {
        Ok(Some(gid)) => {
            if let Err(error) = std::os::unix::fs::chown(path, None, Some(gid)) {
                tracing::warn!(
                    "设置 UDS socket 属组为 {group} 失败（非 root 运行？），保持仅属主可访问: {error}"
                );
            }
        }
        Ok(None) => {
            tracing::warn!("用户组 {group} 不存在，UDS socket 保持仅属主可访问");
        }
        Err(error) => {
            tracing::warn!("解析用户组 {group} 失败，UDS socket 保持仅属主可访问: {error}");
        }
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))
        .map_err(UdsBindError::Io)?;

    Ok(listener)
}

/// 从 /etc/group 解析组名对应的 GID（避免引入额外 crate）。
/// /etc/group 字段序为「组名:口令:GID:成员」，GID 是第 3 列。
/// 返回 Ok(None) 表示组不存在。
fn lookup_group_gid(group: &str) -> std::io::Result<Option<u32>> {
    let content = std::fs::read_to_string("/etc/group")?;
    for line in content.lines() {
        let mut fields = line.split(':');
        if fields.next() == Some(group)
            && let Some(gid) = fields.nth(1)
            && let Ok(gid) = gid.parse::<u32>()
        {
            return Ok(Some(gid));
        }
    }
    Ok(None)
}
