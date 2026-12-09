//! 拓扑与台账采集（docs/SNMP模块重构方案.md §5.7：原 collect/*.rs 平移，
//! 逻辑不变）：端口/VLAN/LLDP/CDP/邻居表/PoE/LAG/物理实体 + 流量原语。
//!
//! 方案偏差记录：transceiver.rs / device_state.rs 未新建——光模块与设备
//! 状态（电源/风扇/HA）当前无数据消费方，按 §4.5 不背无对应设备的能力，
//! 待有消费需求时按 §4.3 吸收清单单独落地。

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
