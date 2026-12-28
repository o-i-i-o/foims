//! 设备库 SNMP 行到连接参数的转换与凭据解密。

use uuid::Uuid;

use foims_common::AppError;
use foims_common::crypto::decrypt_credential_async;

use super::{DEFAULT_PORT, DEFAULT_VERSION, SnmpParams, snmp_tuning};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceForSnmp {
    pub id: Uuid,
    pub name: String,
    // snmp_version/snmp_port 数据库列可空（仅带 DEFAULT），按可空声明（M-1）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
}

impl DeviceForSnmp {
    /// 设备行转 SNMP 连接参数：community 类凭据解密后注入，`snmp_port`
    /// 缺省 161、`snmp_version` 缺省 v2c。
    pub async fn to_snmp_params_async(&self, ip_address: &str) -> Result<SnmpParams, AppError> {
        let creds = DecryptedSnmpCredentials::from_device_snmp_async(self).await?;
        // 超时/重试统一取进程级配置，设备侧不再各写常量
        let tuning = snmp_tuning();
        Ok(SnmpParams {
            ip: ip_address.to_string(),
            port: self.snmp_port.unwrap_or(DEFAULT_PORT),
            version: self
                .snmp_version
                .clone()
                .unwrap_or_else(|| DEFAULT_VERSION.to_string()),
            community: creds.community,
            username: self.snmp_username.clone(),
            auth_proto: self.snmp_auth_protocol.clone(),
            auth_pass: creds.auth_password,
            priv_proto: self.snmp_priv_protocol.clone(),
            priv_pass: creds.priv_password,
            timeout_secs: tuning.timeout_secs,
            retries: tuning.retries,
        })
    }
}

#[derive(Debug, Clone)]
pub struct DecryptedSnmpCredentials {
    pub community: Option<String>,
    pub auth_password: Option<String>,
    pub priv_password: Option<String>,
}

/// 空白凭据归一：空串/全空白视为未配置（None）。
///
/// devices 表的密文列历史上可能被写入空串，解密后得到 "" 会被
/// v1/v2c 分支当作合法 community 直接发包（空团体名绕过鉴权语义），
/// 统一归一后由「未配置」显式报错，不静默降级。
pub(crate) fn normalize_blank(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

impl DecryptedSnmpCredentials {
    pub async fn from_device_snmp_async(switch: &DeviceForSnmp) -> Result<Self, AppError> {
        let community =
            normalize_blank(decrypt_credential_async(switch.snmp_community.as_deref()).await?);
        let auth_password =
            normalize_blank(decrypt_credential_async(switch.snmp_auth_password.as_deref()).await?);
        let priv_password =
            normalize_blank(decrypt_credential_async(switch.snmp_priv_password.as_deref()).await?);
        Ok(Self {
            community,
            auth_password,
            priv_password,
        })
    }
}
