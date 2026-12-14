//! 设备系统信息采集（sysDescr/sysObjectID/sysName → 品牌/型号/主机名）。
//!
//! 品牌识别走 [`crate::vendor::identify`]（双证据纯函数，sysObjectID
//! 企业号 + sysDescr 词边界关键词），本模块只负责取数与调用。

use async_snmp::Oid;

use foims_common::msg;

use crate::core::{SnmpError, SnmpParams, clean_snmp_text};
use crate::vendor;

/// 经 SNMP 获取的设备识别信息（识别结果推导 + sysName 主机名）。
#[derive(Debug, Clone)]
pub struct DeviceSnmpInfo {
    pub brand: String,
    pub model: String,
    /// 设备主机名（sysName），设备不支持该 OID 时为 None
    pub hostname: Option<String>,
}

/// 采集设备识别信息：一次 GET sysDescr（1.3.6.1.2.1.1.1.0）+ sysObjectID
/// （1.3.6.1.2.1.1.2.0）走 [`vendor::identify`] 推导品牌，
/// 再 GET sysName（1.3.6.1.2.1.1.5.0）取主机名。
///
/// sysDescr 缺失即整体失败；sysObjectID/sysName 部分设备不实现，
/// 异常响应容忍为单证据识别/None。
pub async fn get_device_info_via_snmp(params: &SnmpParams) -> Result<DeviceSnmpInfo, SnmpError> {
    let client = crate::core::open_session(params).await?;

    let sys_descr_oid = crate::core::oids::sys_descr();
    let sys_object_id_oid = crate::core::oids::sys_object_id();
    // SNMPv1 对任一不存在 OID 返回整包错误：逐 OID 回退，避免 sysObjectID
    // 缺失连带丢掉 sysDescr。
    let response = crate::live::get_many_tolerant(
        &client,
        &[sys_descr_oid.clone(), sys_object_id_oid.clone()],
    )
    .await;
    let sys_descr = response
        .iter()
        .find(|vb| vb.oid == sys_descr_oid)
        .filter(|vb| !vb.value.is_exception())
        .and_then(|vb| vb.value.as_str())
        .map(str::to_string)
        .ok_or_else(|| SnmpError::Message(msg("server.snmp.error.response_malformed")))?;
    // sysObjectID：少数设备不实现，缺失时单证据（sysDescr）仍可识别
    let object_id: Option<Oid> = response
        .iter()
        .find(|vb| vb.oid == sys_object_id_oid)
        .filter(|vb| !vb.value.is_exception())
        .and_then(|vb| vb.value.as_oid())
        .cloned();

    // 静态识别（台账路径不做主动探测 GET：仅 brand/展示需要，
    // 探测通道由实时探测路径负责）
    let identity = vendor::identify(object_id.as_ref(), Some(&sys_descr), None).map_err(
        |error| {
            SnmpError::Message(
                msg("server.snmp.error.config").with("detail", error.to_string()),
            )
        },
    )?;

    // sysName（1.3.6.1.2.1.1.5.0）：部分设备不实现，异常响应时容忍为 None
    let hostname = match client.get(&crate::core::oids::sys_name()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| clean_snmp_text(vb.value.as_str())),
        _ => None,
    };

    Ok(DeviceSnmpInfo {
        brand: identity.brand.to_string(),
        model: extract_model(&sys_descr),
        hostname,
    })
}

/// 型号取 sysDescr 中的型号词直接拼接（无分隔符，如「S5720 5700EI」→
/// `S57205700EI`）；无型号词时返回原描述，超 50 字符截断。
fn extract_model(sys_descr: &str) -> String {
    let model: String = sys_descr
        .split_whitespace()
        .filter(|word| is_model_token(word))
        .take(2)
        .collect();

    if model.is_empty() {
        if sys_descr.len() > 50 {
            sys_descr.chars().take(50).collect()
        } else {
            sys_descr.to_string()
        }
    } else {
        model
    }
}

/// 型号词判定：同时含字母与数字，且不含版本/路径分隔符（`.`/`_`/`/`/括号），
/// 避免把内核版本（`7.3.0-10-generic`）、架构（`x86_64`）、版本号
///（`12.2(55)SE`）误当型号。
fn is_model_token(word: &str) -> bool {
    let has_alpha = word.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    has_alpha && has_digit && !word.contains(['.', '_', '/', '(', ')'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_model_with_digits() {
        // 两个含数字词无分隔符拼接
        assert_eq!(extract_model("Huawei S5720 5700EI"), "S57205700EI");
        assert_eq!(extract_model("Cisco IOS C2960 Software"), "C2960");
    }

    #[test]
    fn test_extract_model_skips_kernel_version() {
        // Linux 主机：内核版本/架构不是型号，无型号词时回退原描述而非垃圾拼接
        let descr = "Linux 5.15.0-91-generic x86_64";
        assert_eq!(extract_model(descr), descr);
    }

    #[test]
    fn test_extract_model_without_digits() {
        assert_eq!(extract_model("Generic Switch"), "Generic Switch");
        let long_descr = "X".repeat(80);
        let model = extract_model(&long_descr);
        assert_eq!(model.len(), 50, "超长描述应截断为 50 字符");
        assert_eq!(model, "X".repeat(50));
    }
}
