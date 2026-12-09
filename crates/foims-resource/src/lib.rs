//! 业务资源模块（子网/空间/设备/链路/IP 等）。

// sqlx 宏 + 泛型 handler 的 async fn body 布局计算深度超过默认 128 层
//（device::sync_lldp_from_snmp），提高递归上限
#![recursion_limit = "256"]
// 测试代码与全仓其他 crate 同口径放行 unwrap/expect（生产代码仍被 lint 拦截）
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod cabinets;
pub mod cable_link;
pub mod device;
pub mod helpers;
pub mod ip;
pub mod net_outlet;
pub mod network;
pub mod network_region;
pub mod options;
pub mod patch_panel;
pub mod position;
pub mod room;
pub mod workstation;
pub mod workstation_notify;

pub use cabinets::*;
pub use cable_link::*;
pub use device::*;
pub use ip::*;
pub use net_outlet::*;
pub use network::*;
pub use network_region::*;
pub use options::*;
pub use patch_panel::*;
pub use position::*;
pub use room::*;
pub use workstation::*;
