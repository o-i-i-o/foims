//! 系统配置、通知渠道、密码策略、备份恢复与仪表盘接口。

mod basic;
mod dashboard;
mod enrollment;
mod language;
mod password_policy;
mod recipients;
mod runtime;
mod smtp;
mod store;
mod timeout;
mod webhook;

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
