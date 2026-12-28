//! 设备领域模型：设备与网卡/接口行模型、SNMP 与 LLDP/邻居表采集结果、
//! 设备模板，及对应的创建/更新/同步请求。
//!
//! 子模块按职责划分：
//! - nic：设备网卡模型与创建/更新请求；
//! - interface：统一端口/网口模型与创建/更新请求；
//! - snmp：SNMP/IPMI 探测请求、MIB 对照、邻居（ARP/NDP）/LLDP 观测与行模型；
//! - template：设备模板模型与更新请求；
//! - entity：设备行模型与 JOIN 派生行模型；
//! - create：设备创建请求；
//! - update：设备更新请求。

mod create;
mod entity;
mod interface;
mod management;
mod nic;
mod snmp;
mod template;
mod update;

pub use create::*;
pub use entity::*;
pub use interface::*;
pub use management::*;
pub use nic::*;
pub use snmp::*;
pub use template::*;
pub use update::*;

use validator::ValidationError;

// DeviceUpdate 新增双层 Option 文本字段的长度校验。
// validator 对 Option<Option<String>> 自动解包后按 &&String 传入。
fn validate_device_text_length(
    value: &str,
    max_chars: usize,
    key: &'static str,
) -> Result<(), ValidationError> {
    if value.chars().count() > max_chars {
        Err(ValidationError::new(key))
    } else {
        Ok(())
    }
}

pub fn validate_brand_opt(value: &&String) -> Result<(), ValidationError> {
    validate_device_text_length(value, 50, "server.device.validation.brand_length")
}

pub fn validate_model_opt(value: &&String) -> Result<(), ValidationError> {
    validate_device_text_length(value, 100, "server.device.validation.model_length")
}

pub fn validate_serial_number_opt(value: &&String) -> Result<(), ValidationError> {
    validate_device_text_length(value, 100, "server.device.validation.serial_number_length")
}

pub fn validate_seller_opt(value: &&String) -> Result<(), ValidationError> {
    validate_device_text_length(value, 50, "server.device.validation.seller_length")
}

#[cfg(test)]
mod tests_device;
#[cfg(test)]
mod tests_interface;
