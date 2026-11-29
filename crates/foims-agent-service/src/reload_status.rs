//! 配置热重载状态：供 `GET /api/system/config` 只读展示「已生效监听/重载结果」。
//!
//! 状态由 Trap / Agent 监督任务写入，API 只读；写入为单点低频操作，读取仅用于
//! 展示，因此用普通 `RwLock`（无锁竞争压力），锁中毒时恢复内部值继续读写，
//! 不让展示面故障影响监听主循环。

use std::sync::RwLock;

/// 监听未启用（配置 enabled=false）
pub const RELOAD_DISABLED: &str = "disabled";
/// 监听已按当前配置生效
pub const RELOAD_OK: &str = "ok";
/// 重建失败，保留最后一次可用监听并等待重试
pub const RELOAD_PENDING_RETRY: &str = "pending_retry";

/// 单个服务的重载快照（GET 配置响应中的只读字段）。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ReloadSnapshot {
    /// 当前实际生效的监听地址（未启用/无可用监听时为空）
    pub effective_bind: Option<String>,
    /// disabled / ok / pending_retry
    pub reload_status: String,
}

#[derive(Debug, Default)]
pub struct ReloadStatus {
    inner: RwLock<ReloadSnapshot>,
}

impl ReloadStatus {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(ReloadSnapshot {
                effective_bind: None,
                reload_status: RELOAD_DISABLED.to_string(),
            }),
        }
    }

    /// 更新状态；`bind` 为当前实际监听地址（无可用监听时传 `None`）。
    pub fn set(&self, state: &str, bind: Option<String>) {
        let mut guard = match self.inner.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.reload_status = state.to_string();
        guard.effective_bind = bind;
    }

    #[must_use]
    pub fn snapshot(&self) -> ReloadSnapshot {
        let guard = match self.inner.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.clone()
    }
}

/// Trap 与 Agent 两个服务的重载状态集合（AppState 持有并共享给监督任务）。
#[derive(Debug, Default)]
pub struct ServiceReloadStatus {
    pub trap: ReloadStatus,
    pub agent: ReloadStatus,
}

impl ServiceReloadStatus {
    #[must_use]
    pub fn new() -> Self {
        Self {
            trap: ReloadStatus::new(),
            agent: ReloadStatus::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 初始为未启用() {
        let status = ReloadStatus::new();
        let snapshot = status.snapshot();
        assert_eq!(snapshot.reload_status, RELOAD_DISABLED);
        assert!(snapshot.effective_bind.is_none());
    }

    #[test]
    fn 写入后快照可读() {
        let status = ReloadStatus::new();
        status.set(RELOAD_OK, Some("0.0.0.0:162".to_string()));
        let snapshot = status.snapshot();
        assert_eq!(snapshot.reload_status, RELOAD_OK);
        assert_eq!(snapshot.effective_bind.as_deref(), Some("0.0.0.0:162"));
    }
}
