//! 拓扑与台账采集：端口/VLAN/LLDP/CDP/邻居表/PoE/LAG/物理实体 + 流量原语。
//!
//! 光模块与设备状态（电源/风扇/HA）当前无数据消费方，不在本模块采集。

pub mod cdp;
pub mod entity;
pub mod etherlike;
pub mod ips;
pub mod lag;
pub mod lldp;
pub mod neighbor_table;
pub mod poe;
pub mod ports;
pub mod stp;
pub mod traffic;
pub mod vlan;
