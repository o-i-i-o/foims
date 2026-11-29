//! 设备领域模型：设备与网卡/接口行模型、SNMP 与 LLDP/ARP 采集结果、
//! 设备模板，及对应的创建/更新/同步请求。
//!
//! 子模块按职责划分：
//! - [`nic`]：设备网卡模型与创建/更新请求；
//! - [`interface`]：统一端口/网口模型与创建/更新请求；
//! - [`snmp`]：SNMP/IPMI 探测请求、MIB 对照、ARP/LLDP 观测与行模型；
//! - [`template`]：设备模板模型与更新请求；
//! - [`entity`]：设备行模型与 JOIN 派生行模型；
//! - [`create`]：设备创建请求；
//! - [`update`]：设备更新请求。

pub mod create;
pub mod entity;
pub mod interface;
pub mod nic;
pub mod snmp;
pub mod template;
pub mod update;

pub use create::*;
pub use entity::*;
pub use interface::*;
pub use nic::*;
pub use snmp::*;
pub use template::*;
pub use update::*;

#[cfg(test)]
mod tests_device;
#[cfg(test)]
mod tests_interface;
