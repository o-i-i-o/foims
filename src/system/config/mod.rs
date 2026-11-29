//! 系统配置接口（SMTP/通知/超时/备份等）。
//!
//! 子模块按职责划分：
//! - [`runtime`]：进程启动时刻记录与运行时长口径；
//! - store：配置文件读写、落盘校验与生效状态注入等内部助手；
//! - [`basic`]：系统信息、配置读写、初始化模式关闭与配置备份恢复；
//! - [`enrollment`]：agent 共享注册令牌查看与重新生成；
//! - [`timeout`]：会话超时与页面超时配置；
//! - [`language`]：日志语言设置与受支持语言列表；
//! - [`recipients`]：通知邮件收件人及其订阅；
//! - [`smtp`]：SMTP 配置与系统邮件发送；
//! - [`webhook`]：Webhook 通知目标配置与测试；
//! - [`password_policy`]：等保密码策略读写；
//! - [`dashboard`]：仪表盘统计聚合。

pub mod basic;
pub mod dashboard;
pub mod enrollment;
pub mod language;
pub mod password_policy;
pub mod recipients;
pub mod runtime;
pub mod smtp;
mod store;
pub mod timeout;
pub mod webhook;

pub use basic::*;
pub use dashboard::*;
pub use enrollment::*;
pub use language::*;
pub use password_policy::*;
pub use recipients::*;
pub use runtime::*;
pub use smtp::*;
pub use timeout::*;
pub use webhook::*;
