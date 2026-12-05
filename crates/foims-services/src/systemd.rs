//! systemd 单元文件定位与 systemctl 调用封装。
//!
//! 定位规则与 systemd 单元加载优先级一致（/etc 覆盖 /run 覆盖 /usr/lib）；
//! systemctl 调用不做任何回退：命令缺失或非零退出一律返回错误。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::error::{ServicesError, ServicesResult, not_registered, op_failed, systemctl_missing};

/// systemd 单元文件搜索目录（按加载优先级从高到低）。
///
/// - `/etc/systemd/system`：运维手动部署位置
/// - `/run/systemd/system`：运行时生成的单元
/// - `/usr/lib/systemd/system`：DEB/RPM 包安装位置（scripts/build-pkgs.sh）
/// - `/lib/systemd/system`：非合并 usr 系统的发行版单元目录
/// - `/usr/local/lib/systemd/system`：本地手工安装
pub const SYSTEMD_UNIT_DIRS: [&str; 5] = [
    "/etc/systemd/system",
    "/run/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
    "/usr/local/lib/systemd/system",
];

/// 在指定目录列表中查找单元文件，返回首个命中的路径。
///
/// 目录列表可注入以便测试；探测用 `try_exists`，单个目录探测失败
/// （如权限不足）按未命中处理并继续。
pub async fn find_unit_file_in<I, P>(dirs: I, unit: &str) -> Option<PathBuf>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    for dir in dirs {
        let candidate = dir.as_ref().join(unit);
        if tokio::fs::try_exists(&candidate).await.unwrap_or(false) {
            return Some(candidate);
        }
    }
    None
}

/// 在标准 systemd 目录中查找单元文件。
pub async fn find_unit_file(unit: &str) -> Option<PathBuf> {
    find_unit_file_in(SYSTEMD_UNIT_DIRS, unit).await
}

/// 要求单元已注册并返回其路径；任何标准目录均不存在时直接报
/// 「未注册服务」错误（无回退）。
pub async fn require_unit_file(unit: &str) -> ServicesResult<PathBuf> {
    find_unit_file(unit)
        .await
        .ok_or_else(|| not_registered(unit))
}

/// 执行携带单元参数的 systemctl 子命令（如 restart nginx.service）。
pub(crate) async fn systemctl_op(op: &str, unit: &str) -> ServicesResult<()> {
    let output = Command::new("systemctl")
        .args([op, unit])
        .output()
        .await
        .map_err(|e| classify_spawn_error(e, op, unit))?;
    check_output(op, unit, &output)
}

/// 以 --no-block 提交 restart 任务并确认提交结果（本服务自重启专用）。
///
/// systemctl 客户端进程与本服务同处一个 cgroup：任务被 systemd 受理后，
/// 停止服务阶段的 cgroup 清理会将其信号终止——这代表重启已生效，不视为
/// 失败；仅当客户端正常退出且退出码非零（任务被拒绝，如权限不足）时才
/// 报告错误。为防客户端异常滞留，最多等待 2 秒。
pub(crate) async fn systemctl_restart_self(unit: &str) -> ServicesResult<()> {
    let mut child = Command::new("systemctl")
        .args(["restart", "--no-block", unit])
        .spawn()
        .map_err(|e| classify_spawn_error(e, "restart", unit))?;
    match tokio::time::timeout(std::time::Duration::from_secs(2), child.wait()).await {
        // 客户端正常退出：按退出码判定受理结果
        Ok(Ok(status)) if status.code().is_some() => {
            if status.success() {
                Ok(())
            } else {
                Err(op_failed(
                    unit,
                    "restart",
                    &format!("exit status {}", status.code().unwrap_or_default()),
                ))
            }
        }
        // 客户端被信号终止（停止服务时的 cgroup 清理，重启已生效）
        // 或超时未退出：均按任务已受理处理，进程退出兜底由调用方负责
        _ => Ok(()),
    }
}

/// 查询单元属性（systemctl show），返回标准输出原始文本（key=value 行）。
pub(crate) async fn systemctl_show(unit: &str, properties: &[&str]) -> ServicesResult<String> {
    let property_arg = properties.join(",");
    let output = Command::new("systemctl")
        .args(["show", unit, "--property", &property_arg])
        .output()
        .await
        .map_err(|e| classify_spawn_error(e, "show", unit))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(op_failed(unit, "show", &detail));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// systemctl 可执行文件缺失归类为 NotInstalled，其余 spawn 失败为内部错误。
fn classify_spawn_error(err: std::io::Error, op: &str, unit: &str) -> ServicesError {
    if err.kind() == ErrorKind::NotFound {
        return systemctl_missing();
    }
    ServicesError::Internal(
        foims_common::msg("server.services.op_failed")
            .with("unit", unit)
            .with("op", op)
            .with("detail", err),
    )
}

fn check_output(op: &str, unit: &str, output: &std::process::Output) -> ServicesResult<()> {
    if output.status.success() {
        return Ok(());
    }
    let detail = if output.stderr.is_empty() {
        format!("exit status {}", output.status.code().unwrap_or_default())
    } else {
        String::from_utf8_lossy(&output.stderr).trim().to_string()
    };
    Err(op_failed(unit, op, &detail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 构造一次性临时目录（无 tempfile 依赖）。
    fn temp_dir(tag: &str) -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("foims-services-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).ok();
        base
    }

    #[tokio::test]
    async fn 未注册单元应返回_none() {
        let base = temp_dir("missing");
        assert!(
            find_unit_file_in([&base], "foims-test-absent.service")
                .await
                .is_none()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn 注册检测应按目录优先级取首个命中() {
        let base = temp_dir("priority");
        let (etc, usr) = (base.join("etc"), base.join("usr"));
        fs::create_dir_all(&usr).ok();
        fs::write(usr.join("foims-test.service"), b"[Unit]\n").ok();
        // 仅低优先级目录存在：命中 usr
        let found = find_unit_file_in([&etc, &usr], "foims-test.service").await;
        assert_eq!(found, Some(usr.join("foims-test.service")));
        // 高优先级目录存在后：命中 etc
        fs::create_dir_all(&etc).ok();
        fs::write(etc.join("foims-test.service"), b"[Unit]\n").ok();
        let found = find_unit_file_in([&etc, &usr], "foims-test.service").await;
        assert_eq!(found, Some(etc.join("foims-test.service")));
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn 标准目录中不存在的单元应报未注册服务() {
        // 扰动后缀保证任何环境的标准目录中都不存在该单元
        let err = require_unit_file("foims-test-absent-1717.service")
            .await
            .err();
        let Some(err) = err else {
            panic!("未注册单元必须报错，不得回退");
        };
        assert!(matches!(err, ServicesError::NotRegistered(_)));
    }
}
