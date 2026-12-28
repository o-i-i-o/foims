//! 进程内共享配置槽与变更通知。

use super::Config;

/// 进程内共享配置槽：启动时装入初始配置，各「写盘」端点成功落盘后
/// 调用 `store` 刷新，读取方经 `load` / `load_full` 始终拿到最新快照，
/// 消除「启动内存快照与磁盘配置脱节」问题。
///
/// `ArcSwap` 经本模块再导出，主程序 crate 无需声明 arc-swap 直接依赖
/// 即可使用该类型（跨 crate 复用类型按规范统一放 foims-common）。
pub type SharedConfig = std::sync::Arc<ArcSwap<Config>>;

pub use arc_swap::ArcSwap;

/// 配置变更通知器。
///
/// [`SharedConfig`] 只保证「新值可即时读取」，不提供变更订阅能力；Trap
/// `NotificationReceiver`、Agent `quinn::Endpoint` 这类启动时一次性构建的
/// 资源需要显式信号才会重建。计数器只承担唤醒语义，值本身无业务含义。
///
/// 仅覆盖进程内保存路径（`AppState::store_config`）；直接改库不经 API 不会
/// 触发重载（当前单实例架构，多实例时再引入 DB 轮询或 LISTEN/NOTIFY）。
#[derive(Clone)]
pub struct ConfigNotifier {
    tx: tokio::sync::watch::Sender<u64>,
}

impl ConfigNotifier {
    #[must_use]
    pub fn new() -> Self {
        // 保留一个接收端没有意义，Sender 允许无接收者时继续 send_modify
        let (tx, _rx) = tokio::sync::watch::channel(0u64);
        Self { tx }
    }

    /// 订阅变更：每次 `bump` 后接收端 `changed()` 被唤醒。
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.tx.subscribe()
    }

    /// 标记配置已刷新。
    pub fn bump(&self) {
        self.tx.send_modify(|value| *value = value.wrapping_add(1));
    }
}

impl Default for ConfigNotifier {
    fn default() -> Self {
        Self::new()
    }
}
