//! 连通性探测参数：请求字段优先，设备库配置与解密凭据兜底。

use foims_common::AppError;

use super::device::DeviceForSnmp;
use super::{
    DEFAULT_PORT, DEFAULT_VERSION, DecryptedSnmpCredentials, PROBE_TIMEOUT_SECS, SnmpParams,
    snmp_tuning,
};

/// 探测参数组装：请求字段优先、设备行兜底，凭据解密与版本/端口默认值
/// 与 [`DeviceForSnmp::to_snmp_params_async`] 同源；探测超时固定
/// [`PROBE_TIMEOUT_SECS`]、重试沿用全局 `[snmp].retries`。
///
/// `device` 为 `None` 时按请求字段直连（缺失凭据即匿名）；目标 IP 由调用方
/// 校验后使用。返回的 `ip` 可能为空串，由调用方给出「IP 必填」错误。
pub async fn build_probe_params(
    req: &foims_models::SnmpTestRequest,
    device: Option<&(DeviceForSnmp, Option<String>)>,
) -> Result<SnmpParams, AppError> {
    let switch = device.map(|(switch, _)| switch);
    let db_ip = device.and_then(|(_, ip)| ip.as_deref());
    // 即使请求已提供凭据也保持原有解密流程，避免设备密文损坏被探测请求掩盖。
    let creds = match switch {
        Some(switch) => Some(DecryptedSnmpCredentials::from_device_snmp_async(switch).await?),
        None => None,
    };
    let (community, auth_pass, priv_pass) = match creds {
        Some(creds) => (creds.community, creds.auth_password, creds.priv_password),
        None => (None, None, None),
    };

    Ok(SnmpParams {
        ip: req
            .ip_address
            .as_deref()
            .or(db_ip)
            .unwrap_or_default()
            .to_string(),
        port: req
            .snmp_port
            .or_else(|| switch.and_then(|switch| switch.snmp_port))
            .unwrap_or(DEFAULT_PORT),
        version: req
            .snmp_version
            .as_deref()
            .or_else(|| switch.and_then(|switch| switch.snmp_version.as_deref()))
            .unwrap_or(DEFAULT_VERSION)
            .to_string(),
        community: preferred_secret(&req.snmp_community, community),
        username: preferred_text(
            &req.snmp_username,
            switch.and_then(|switch| switch.snmp_username.as_deref()),
        ),
        auth_proto: preferred_text(
            &req.snmp_auth_protocol,
            switch.and_then(|switch| switch.snmp_auth_protocol.as_deref()),
        ),
        auth_pass: preferred_secret(&req.snmp_auth_password, auth_pass),
        priv_proto: preferred_text(
            &req.snmp_priv_protocol,
            switch.and_then(|switch| switch.snmp_priv_protocol.as_deref()),
        ),
        priv_pass: preferred_secret(&req.snmp_priv_password, priv_pass),
        timeout_secs: PROBE_TIMEOUT_SECS,
        retries: snmp_tuning().retries,
    })
}

/// 普通配置按“请求优先、设备兜底”复制为调用方拥有的连接参数。
fn preferred_text(request: &Option<String>, device: Option<&str>) -> Option<String> {
    request.as_deref().or(device).map(str::to_string)
}

/// 凭据仅在请求未提供时取得解密结果的所有权，避免额外复制密码。
fn preferred_secret(request: &Option<String>, decrypted: Option<String>) -> Option<String> {
    request
        .as_deref()
        .map(str::to_string)
        .or(decrypted)
}
