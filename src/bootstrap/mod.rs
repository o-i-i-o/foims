//! 主程序启动装配：同步 UDS 操作、采集/调度任务与 HTTP 生命周期。
//!
//! 本模块只服务二进制入口；路由 handler 与业务状态仍位于库 crate，
//! 便于集成测试复用。

pub(super) mod collect;
pub(super) mod middleware;
pub(super) mod server;
pub(super) mod tasks;
pub(super) mod uds;
