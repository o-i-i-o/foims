//! SNMP 协议参数层：设备凭据、探测组装、鉴权会话、错误文案与文本归一。

pub mod config;
pub mod counter;
pub mod oids;
pub mod reader;
pub mod speed;

mod device;
mod params;
mod probe;
mod session;
mod text;
mod tuning;

pub use device::{DecryptedSnmpCredentials, DeviceForSnmp};
pub use params::SnmpParams;
pub use probe::build_probe_params;
pub use reader::{SnmpGetError, SnmpReader, get_many_tolerant, probe_oid_values};
pub use session::{
    build_auth, format_snmp_error, open_session, open_session_with, parse_auth_protocol,
    parse_priv_protocol, snmp_target, test_snmp,
};
pub use text::{
    INTERFACE_NAME_MAX_CHARS, clean_snmp_text, is_exception_literal, truncate_opt_to_column_width,
    truncate_to_column_width,
};
pub use tuning::{
    DEFAULT_PORT, DEFAULT_VERSION, PROBE_TIMEOUT_SECS, SnmpTuning, build_retry, set_snmp_tuning,
    snmp_tuning,
};

pub use config::get_device_snmp_config;

use async_snmp::Error;
use thiserror::Error;

use foims_common::{AppError, AppMessage, msg};

/// SNMP 域错误：内层 [`AppMessage`]（i18n key + 参数），Display 仅输出 key。
///
/// 严禁以中文字符串构造本类型——面向用户文案一律由前端按 key 渲染，
/// 服务端日志诊断用 [`AppMessage::log_string`]。
#[derive(Error, Debug)]
pub enum SnmpError {
    #[error("{0}")]
    Message(AppMessage),
}

impl SnmpError {
    /// 取内层 i18n 消息（handler 注入 `error` 参数与日志诊断统一入口）。
    pub fn message(&self) -> &AppMessage {
        match self {
            SnmpError::Message(m) => m,
        }
    }
}

impl From<AppError> for SnmpError {
    fn from(e: AppError) -> Self {
        // 保留原 AppError 内的 AppMessage（key + 参数），不降级为字符串
        SnmpError::Message(e.message().clone())
    }
}

/// 把 `async_snmp` 错误包装为「主 key + detail 诊断串」的 SNMP 错误。
///
/// detail 取 [`format_snmp_error`] 结果的 `log_string()`（key(k=v) 形式），
/// 属诊断串而非文案，与会话/请求失败键的参数口径保持一致。
pub(crate) fn wrap_snmp_error(key: &'static str, e: Box<Error>) -> SnmpError {
    SnmpError::Message(msg(key).with("detail", format_snmp_error(e).log_string()))
}

#[cfg(test)]
mod tests;
