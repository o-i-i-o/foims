//! `system_configs` 中 Trap/Agent JSON 的持久化结构与运行期配置转换。
//! 字段名保持不变；Trap USM 密码在落库前加密，Agent 令牌独立成行。

use foims_common::AppError;
use foims_common::config::{AgentConfig, SnmpTrapCommunity, SnmpTrapConfig, SnmpTrapUsmUser};
use serde::{Deserialize, Serialize};

use super::{decrypt_secret, encrypt_secret};

/// Trap 落库形态：USM 密码以密文保存，其余字段与 [`SnmpTrapConfig`] 同名。
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct StoredTrapConfig {
    enabled: bool,
    bind_addr: String,
    port: u16,
    communities: Vec<SnmpTrapCommunity>,
    users: Vec<StoredTrapUser>,
    cooldown_secs: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredTrapUser {
    username: String,
    auth_protocol: String,
    auth_password_enc: String,
    priv_protocol: String,
    priv_password_enc: String,
}

/// Agent 落库形态：注册令牌不在本 JSON 内（独立成行）。
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct StoredAgentConfig {
    enabled: bool,
    bind_addr: String,
    port: u16,
    max_report_bytes: usize,
    archive_retention_days: u32,
    rollup_retention_days: u32,
    snmp_event_retention_days: u32,
    offline_factor: u32,
    use_public_url: bool,
    report_url_override: String,
}

impl StoredTrapConfig {
    pub(super) async fn from_config(config: &SnmpTrapConfig) -> Result<Self, AppError> {
        let mut users = Vec::with_capacity(config.users.len());
        for user in &config.users {
            users.push(StoredTrapUser {
                username: user.username.clone(),
                auth_protocol: user.auth_protocol.clone(),
                auth_password_enc: encrypt_secret(&user.auth_password).await?,
                priv_protocol: user.priv_protocol.clone(),
                priv_password_enc: encrypt_secret(&user.priv_password).await?,
            });
        }
        Ok(Self {
            enabled: config.enabled,
            bind_addr: config.bind_addr.clone(),
            port: config.port,
            communities: config.communities.clone(),
            users,
            cooldown_secs: config.cooldown_secs,
        })
    }

    pub(super) async fn into_config(self) -> Result<SnmpTrapConfig, AppError> {
        let mut users = Vec::with_capacity(self.users.len());
        for user in self.users {
            users.push(SnmpTrapUsmUser {
                username: user.username,
                auth_protocol: user.auth_protocol,
                auth_password: decrypt_secret(&user.auth_password_enc).await?,
                priv_protocol: user.priv_protocol,
                priv_password: decrypt_secret(&user.priv_password_enc).await?,
            });
        }
        Ok(SnmpTrapConfig {
            enabled: self.enabled,
            bind_addr: self.bind_addr,
            port: self.port,
            communities: self.communities,
            users,
            cooldown_secs: self.cooldown_secs,
        })
    }
}

impl From<&AgentConfig> for StoredAgentConfig {
    fn from(config: &AgentConfig) -> Self {
        Self {
            enabled: config.enabled,
            bind_addr: config.bind_addr.clone(),
            port: config.port,
            max_report_bytes: config.max_report_bytes,
            archive_retention_days: config.archive_retention_days,
            rollup_retention_days: config.rollup_retention_days,
            snmp_event_retention_days: config.snmp_event_retention_days,
            offline_factor: config.offline_factor,
            use_public_url: config.use_public_url,
            report_url_override: config.report_url_override.clone(),
        }
    }
}

impl StoredAgentConfig {
    /// 还原为运行期配置；注册令牌由 [`load_into`] 单独填充。
    pub(super) fn into_config(self) -> AgentConfig {
        AgentConfig {
            enrollment_token: String::new(),
            enabled: self.enabled,
            bind_addr: self.bind_addr,
            port: self.port,
            max_report_bytes: self.max_report_bytes,
            archive_retention_days: self.archive_retention_days,
            rollup_retention_days: self.rollup_retention_days,
            snmp_event_retention_days: self.snmp_event_retention_days,
            offline_factor: self.offline_factor,
            use_public_url: self.use_public_url,
            report_url_override: self.report_url_override,
        }
    }
}
