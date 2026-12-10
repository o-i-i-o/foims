//! SNMP Trap 与 Agent 上报服务的配置存储面。
//!
//! 两段配置以 `system_configs` 为唯一事实源（与 SMTP/Webhook/LDAP/告警阈值
//! 等既有配置面一致），`config.toml` 仅保留一次性导入用途：
//!
//! | `config_type` | `key` | 内容 |
//! |---|---|---|
//! | `snmp_trap` | `config` | Trap 整段 JSON（USM 密码为 AES-GCM 密文） |
//! | `agent_service` | `config` | Agent 整段 JSON（不含注册令牌） |
//! | `agent_service` | `enrollment_token` | 注册令牌密文单值 |
//!
//! 令牌独立成行：配置表单保存不携带令牌，重新生成是单条 UPSERT，避免与
//! 「读-改-写整段 JSON」互相覆盖。
//!
//! 读取失败、JSON 解析失败、解密失败一律向上返回错误（启动期由调用方退出
//! 进程），不以默认值降级运行——带病运行会让监听器按错误凭据静默失效。

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use foims_common::config::{
    AgentConfig, Config, SnmpTrapCommunity, SnmpTrapConfig, SnmpTrapUsmUser,
};
use foims_common::crypto::{decrypt_password_async, encrypt_password_async};
use foims_common::net::{generate_enrollment_token, valid_enrollment_token};
use foims_common::{AppError, log_error, log_info, msg};

const TRAP_TYPE: &str = "snmp_trap";
const TRAP_KEY: &str = "config";
const AGENT_TYPE: &str = "agent_service";
const AGENT_KEY: &str = "config";
const TOKEN_KEY: &str = "enrollment_token";

/// 敏感值回显掩码（与数据库密码/JWT 密钥口径一致）。
pub const SECRET_MASK: &str = "***";

/// Trap 落库形态：USM 密码以密文保存，其余字段与 [`SnmpTrapConfig`] 同名。
#[derive(Debug, Deserialize, Serialize)]
struct StoredTrapConfig {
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
struct StoredAgentConfig {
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
    async fn from_config(config: &SnmpTrapConfig) -> Result<Self, AppError> {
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

    async fn into_config(self) -> Result<SnmpTrapConfig, AppError> {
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
    fn into_config(self) -> AgentConfig {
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

/// 敏感值加密：空串保持空串（noAuth/noPriv 与「未配置密码」无需密文）。
async fn encrypt_secret(value: &str) -> Result<String, AppError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    encrypt_password_async(value.to_string()).await
}

/// 敏感值解密：空串保持空串；密文损坏必须报错，不得以空密码降级。
async fn decrypt_secret(value: &str) -> Result<String, AppError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    decrypt_password_async(value.to_string())
        .await
        .map_err(|e| AppError::Internal(msg("server.common.decrypt_failed").with("error", e)))
}

async fn read_value(
    pool: &PgPool,
    config_type: &str,
    key: &str,
) -> Result<Option<String>, AppError> {
    sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = $1 AND key = $2",
    )
    .bind(config_type)
    .bind(key)
    .fetch_optional(pool)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))
}

async fn upsert_value(
    pool: &PgPool,
    config_type: &str,
    key: &str,
    value: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO system_configs (config_type, key, value) VALUES ($1, $2, $3)
         ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(config_type)
    .bind(key)
    .bind(value)
    .execute(pool)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?;
    Ok(())
}

/// 读取 Trap 配置（`None` 表示 DB 行尚不存在）。
async fn read_trap(pool: &PgPool) -> Result<Option<SnmpTrapConfig>, AppError> {
    let Some(raw) = read_value(pool, TRAP_TYPE, TRAP_KEY).await? else {
        return Ok(None);
    };
    let stored: StoredTrapConfig = serde_json::from_str(&raw).map_err(|e| {
        AppError::Internal(msg("server.system.config_load_failed").with("error", e))
    })?;
    Ok(Some(stored.into_config().await?))
}

/// 读取 Agent 配置（`None` 表示 DB 行尚不存在；不含注册令牌）。
async fn read_agent(pool: &PgPool) -> Result<Option<AgentConfig>, AppError> {
    let Some(raw) = read_value(pool, AGENT_TYPE, AGENT_KEY).await? else {
        return Ok(None);
    };
    let stored: StoredAgentConfig = serde_json::from_str(&raw).map_err(|e| {
        AppError::Internal(msg("server.system.config_load_failed").with("error", e))
    })?;
    Ok(Some(stored.into_config()))
}

/// 保存 Trap 配置：先把回传的掩码密码按用户名还原为 DB 现值，再加密落库。
///
/// 返回还原后的明文配置——调用方随后要刷新共享配置槽，若直接使用请求体
/// （密码为 `***`）会让运行中的监听器按掩码串重建认证凭据。
pub async fn save_trap(pool: &PgPool, config: &SnmpTrapConfig) -> Result<SnmpTrapConfig, AppError> {
    let mut resolved = config.clone();
    if let Some(current) = read_trap(pool).await? {
        restore_trap_secrets(&mut resolved.users, &current.users);
    }

    // 通信凭据还原后必须完整：掩码未命中（改名/删除后新增）会留下空密码
    // 或空团体字，落库后监听器只能跳过该条目，必须在写库前拒绝
    ensure_trap_secrets_resolved(&resolved)?;

    let stored = StoredTrapConfig::from_config(&resolved).await?;
    let value = serde_json::to_string(&stored)
        .map_err(|e| AppError::Internal(msg("server.system.serialize_failed").with("error", e)))?;
    upsert_value(pool, TRAP_TYPE, TRAP_KEY, &value).await?;
    Ok(resolved)
}

/// 校验还原后的 Trap 凭据可用于构建监听器（无残留掩码/空必需值）。
fn ensure_trap_secrets_resolved(config: &SnmpTrapConfig) -> Result<(), AppError> {
    for community in &config.communities {
        if community.community.is_empty() || community.community == SECRET_MASK {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.communities.community"),
            ));
        }
    }
    for user in &config.users {
        if !user.auth_protocol.is_empty()
            && (user.auth_password.is_empty() || user.auth_password == SECRET_MASK)
        {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.users.auth_password"),
            ));
        }
        if !user.priv_protocol.is_empty()
            && (user.priv_password.is_empty() || user.priv_password == SECRET_MASK)
        {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "snmp.trap.users.priv_password"),
            ));
        }
    }
    Ok(())
}

/// 保存 Agent 配置（注册令牌不在本行，重新生成走 [`regenerate_enrollment_token`]）。
pub async fn save_agent(pool: &PgPool, config: &AgentConfig) -> Result<(), AppError> {
    let value = serde_json::to_string(&StoredAgentConfig::from(config))
        .map_err(|e| AppError::Internal(msg("server.system.serialize_failed").with("error", e)))?;
    upsert_value(pool, AGENT_TYPE, AGENT_KEY, &value).await
}

async fn save_token(pool: &PgPool, token: &str) -> Result<(), AppError> {
    let encrypted = encrypt_password_async(token.to_string()).await?;
    upsert_value(pool, AGENT_TYPE, TOKEN_KEY, &encrypted).await
}

/// 读取注册令牌；行缺失时一次性导入 TOML 旧值（合法才用），否则生成新令牌。
pub async fn load_or_init_enrollment_token(pool: &PgPool) -> Result<String, AppError> {
    if let Some(encrypted) = read_value(pool, AGENT_TYPE, TOKEN_KEY).await? {
        return decrypt_secret(&encrypted).await;
    }

    let legacy = legacy_section("agent")?
        .and_then(|agent| {
            agent
                .get("enrollment_token")
                .and_then(toml::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let legacy = legacy.trim().to_string();
    let imported = valid_enrollment_token(&legacy);
    let token = if imported {
        legacy
    } else {
        generate_enrollment_token()
    };

    save_token(pool, &token).await?;
    if imported {
        log_info!("system.enrollment_token_imported");
    } else {
        log_info!("system.enrollment_token_generated");
    }
    Ok(token)
}

/// 重新生成注册令牌（单条 UPSERT，旧令牌即刻失效）。
pub async fn regenerate_enrollment_token(pool: &PgPool) -> Result<String, AppError> {
    let token = generate_enrollment_token();
    save_token(pool, &token).await?;
    log_info!("system.enrollment_token_regenerated");
    Ok(token)
}

/// 启动/写盘前的合并读取：文件配置 + DB 覆盖 + 运行时校验。
///
/// `pool = None`（初始化模式）时只读文件，不做 DB 覆盖。
pub async fn load_effective(pool: Option<&PgPool>) -> Result<Config, AppError> {
    let mut config = tokio::task::spawn_blocking(Config::load)
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.system.config_load_task_failed").with("error", e))
        })?
        .map_err(|e| {
            AppError::Internal(msg("server.system.config_load_failed").with("error", e))
        })?;

    // pool = None（初始化模式）时 `Config::load` 内部已含同口径运行时校验，
    // 不做 DB 覆盖也不重复校验；pool = Some 时 DB 值覆盖 trap/agent 后
    // 必须重新校验（数据库为唯一事实源，手工改库可能引入非法监听参数）
    if let Some(pool) = pool {
        load_into(&mut config, pool).await?;
    }
    Ok(config)
}

/// 用 DB 值覆盖配置中的 `snmp.trap` / `agent`，并补齐注册令牌。
///
/// DB 行不存在时执行一次性导入：TOML 仍保留对应段则加密写入 DB，否则写入
/// 默认值（Trap/Agent 关闭）。此后 DB 为唯一事实源，不再回退读 TOML。
pub async fn load_into(config: &mut Config, pool: &PgPool) -> Result<(), AppError> {
    config.snmp.trap = load_or_import_trap(pool).await?;
    config.agent = load_or_import_agent(pool).await?;
    config.agent.enrollment_token = load_or_init_enrollment_token(pool).await?;
    config.validate_runtime().map_err(|e| {
        AppError::Internal(msg("server.system.config_load_failed").with("error", e))
    })?;
    Ok(())
}

async fn load_or_import_trap(pool: &PgPool) -> Result<SnmpTrapConfig, AppError> {
    if let Some(trap) = read_trap(pool).await? {
        return Ok(trap);
    }
    let legacy = legacy_trap_section()?;
    let trap = legacy.clone().unwrap_or_default();
    let saved = save_trap(pool, &trap).await?;
    if legacy.is_some() {
        log_info!("system.config_imported_from_file", section = "snmp.trap");
    }
    Ok(saved)
}

async fn load_or_import_agent(pool: &PgPool) -> Result<AgentConfig, AppError> {
    if let Some(agent) = read_agent(pool).await? {
        return Ok(agent);
    }
    let legacy = legacy_agent_section()?;
    let agent = legacy.clone().unwrap_or_default();
    save_agent(pool, &agent).await?;
    if legacy.is_some() {
        log_info!("system.config_imported_from_file", section = "agent");
    }
    Ok(agent)
}

/// 读取配置文件中的旧段（仅一次性导入使用）。
///
/// 直接解析 TOML 文件而不经 `Config::load`：需要区分「段存在」与「段缺省
/// 后反序列化为默认值」，后者会把默认值误判为待导入配置。环境变量覆盖不
/// 参与导入（旧部署的 trap/agent 段本就只写在文件里）。
fn legacy_section(section: &str) -> Result<Option<toml::Value>, AppError> {
    let path = foims_common::config::get_config_file_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            log_error!("system.config_load_failed", error = e);
            return Err(AppError::Internal(
                msg("server.system.config_load_failed").with("error", e),
            ));
        }
    };
    let value: toml::Value = toml::from_str(&text).map_err(|e| {
        AppError::Internal(msg("server.system.config_load_failed").with("error", e))
    })?;
    Ok(value.get(section).cloned())
}

fn legacy_trap_section() -> Result<Option<SnmpTrapConfig>, AppError> {
    let Some(snmp) = legacy_section("snmp")? else {
        return Ok(None);
    };
    let Some(trap) = snmp.get("trap").cloned() else {
        return Ok(None);
    };
    trap.try_into()
        .map(Some)
        .map_err(|e| AppError::Internal(msg("server.system.config_load_failed").with("error", e)))
}

fn legacy_agent_section() -> Result<Option<AgentConfig>, AppError> {
    let Some(agent) = legacy_section("agent")? else {
        return Ok(None);
    };
    agent
        .try_into()
        .map(Some)
        .map_err(|e| AppError::Internal(msg("server.system.config_load_failed").with("error", e)))
}

/// 脱敏 Trap USM 密码（非空替换为掩码，空保持空），用于配置读取/备份响应。
/// v1/v2c 团体字不脱敏：它在 UI 中同时承担通道标识，且掩码后无法在编辑/
/// 删除/重排时可靠还原（备注可空），误还原会把 A 通道写成 B 的团体字。
pub fn mask_trap_secrets(config: &mut Config) {
    for user in &mut config.snmp.trap.users {
        if !user.auth_password.is_empty() {
            user.auth_password = SECRET_MASK.to_string();
        }
        if !user.priv_password.is_empty() {
            user.priv_password = SECRET_MASK.to_string();
        }
    }
}

/// 将请求/备份中携带掩码的 USM 密码还原为 DB 现值（按用户名匹配）。
///
/// 只还原 `***`：空串是「该用户未配置认证/加密密码」的合法语义（noAuth/
/// noPriv），把空串也还原会让管理员无法清空已配置的密码。DB 中无同名用户
/// 时置空——新增用户不应携带掩码，由 [`ensure_trap_secrets_resolved`] 拒绝。
pub fn restore_trap_secrets(incoming: &mut [SnmpTrapUsmUser], stored: &[SnmpTrapUsmUser]) {
    for user in incoming {
        if user.auth_password == SECRET_MASK {
            user.auth_password = stored
                .iter()
                .find(|d| d.username == user.username)
                .map_or_else(String::new, |d| d.auth_password.clone());
        }
        if user.priv_password == SECRET_MASK {
            user.priv_password = stored
                .iter()
                .find(|d| d.username == user.username)
                .map_or_else(String::new, |d| d.priv_password.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str, auth: &str, priv_pass: &str) -> SnmpTrapUsmUser {
        SnmpTrapUsmUser {
            username: name.to_string(),
            auth_protocol: "sha256".to_string(),
            auth_password: auth.to_string(),
            priv_protocol: "aes128".to_string(),
            priv_password: priv_pass.to_string(),
        }
    }

    #[test]
    fn 掩码按用户名还原_未命中置空() {
        let stored = vec![user("trapuser", "authpass", "privpass")];
        let mut incoming = vec![
            user("trapuser", SECRET_MASK, SECRET_MASK),
            user("newuser", SECRET_MASK, "newpriv"),
        ];
        restore_trap_secrets(&mut incoming, &stored);
        assert_eq!(incoming[0].auth_password, "authpass");
        assert_eq!(incoming[0].priv_password, "privpass");
        assert_eq!(incoming[1].auth_password, "", "未命中的掩码应置空");
        assert_eq!(incoming[1].priv_password, "newpriv", "明文密码原样保留");
    }

    #[test]
    fn 空密码不参与还原_no_auth用户可清空() {
        let stored = vec![user("trapuser", "authpass", "privpass")];
        let mut incoming = vec![user("trapuser", "", "")];
        restore_trap_secrets(&mut incoming, &stored);
        assert_eq!(incoming[0].auth_password, "");
        assert_eq!(incoming[0].priv_password, "");
    }

    #[test]
    fn agent落库形态不含注册令牌() {
        let config = AgentConfig {
            enrollment_token: "a".repeat(64),
            ..AgentConfig::default()
        };
        let value = serde_json::to_value(StoredAgentConfig::from(&config))
            .unwrap_or_else(|e| panic!("应可序列化: {e}"));
        assert!(value.get("enrollment_token").is_none());
        assert_eq!(
            value
                .get("offline_factor")
                .and_then(serde_json::Value::as_u64),
            Some(3)
        );
    }

    #[test]
    fn agent落库形态往返一致() {
        let config = AgentConfig {
            enrollment_token: String::new(),
            enabled: true,
            bind_addr: "0.0.0.0".to_string(),
            port: 9101,
            max_report_bytes: 4096,
            archive_retention_days: 7,
            rollup_retention_days: 30,
            snmp_event_retention_days: 90,
            offline_factor: 5,
            use_public_url: true,
            report_url_override: "relay.example.com".to_string(),
        };
        let restored = StoredAgentConfig::from(&config).into_config();
        assert_eq!(restored, config);
    }
}
