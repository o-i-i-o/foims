//! 邻居表采集：ARP/NDP、FDB 与同步事件差异。
//!
//! 结构化条目的落库 SQL 与本机学习口归属仍由资源域调用方负责。

mod arp;
mod diff;
mod fdb;
mod oid;

pub use arp::get_neighbor_table_via_snmp;
pub use diff::{NeighborDiffMode, diff_neighbor_entries};
pub use oid::is_l3_virtual_interface;

#[cfg(test)]
mod tests;
