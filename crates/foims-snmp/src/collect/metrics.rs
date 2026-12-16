//! SNMP 趋势指标：资源映射、流量/负载编排、事件检测与上报 JSON。
//!
//! 具体职责分列于 `types`、`resources`、`trend`、`events`、`system`、
//! `summary` 与 `report`；公共类型和函数继续从本模块导出。

mod events;
mod report;
mod resources;
mod summary;
mod system;
mod trend;
mod types;

pub use crate::collect::topology::traffic::net_sums;
pub use events::{detect_link_flips, detect_reboot};
pub use report::{SnmpReportBase, build_report_json};
pub use resources::read_resources;
pub use summary::{disk_usage_pct, max_temp, mem_usage_pct};
pub use system::{hr_system_date_offset_secs, parse_linux_sysdescr};
pub use trend::collect;
pub use types::{DiskRow, SensorRow, SnmpSnapshot, SnmpState, TrendResources};

#[cfg(test)]
mod tests;
