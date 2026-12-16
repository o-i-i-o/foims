//! 设备子模块（CRUD/统一端口接口/网卡/MAC/LLDP/SNMP/模板/通知，
//! 以及第二层网络侧台账 ENTITY/VLAN/CDP/LAG/PoE）。

mod cdp;
mod crud;
mod entity;
mod host_monitor;
mod interface;
mod lag;
mod lldp;
mod mac;
mod management;
mod nic;
mod notify;
mod poe;
mod quality;
mod snmp_status;
mod stp;
mod sync;
mod template;
mod vlan;

pub use cdp::*;
pub use crud::*;
pub use entity::*;
pub use host_monitor::sync_snmp_host_ip;
pub use interface::*;
pub use lag::*;
pub use lldp::*;
pub use mac::*;
pub use management::*;
pub use nic::*;
pub use poe::*;
pub use quality::*;
pub use snmp_status::*;
pub use stp::*;
pub use sync::{ManualInterfaceWrite, SyncCounts, lock_manual_interface_write};
pub use template::*;
pub use vlan::*;

use foims_common::{AppError, msg};

/// 设备类型白名单复用 models 既有校验，资源侧不再维护第二份列表。
/// 请求字段通常已由 validator 拦截；此处复核模板派生的最终类型。
fn validate_device_type(device_type: &str) -> Result<(), AppError> {
    foims_models::validate_device_type_string(device_type)
        .map_err(|_| AppError::Validation(msg("server.device.validation.type_invalid")))
}

/// 将 u32 列表构造为 JSONB 数组值（ifIndex/成员端口，无需 Result 路径）。
fn u32_array_json(values: &[u32]) -> serde_json::Value {
    serde_json::Value::Array(
        values
            .iter()
            .map(|v| serde_json::Value::from(u64::from(*v)))
            .collect(),
    )
}
