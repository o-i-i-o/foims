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

use sqlx::PgPool;

use foims_common::config::{AgentConfig, Config, SnmpTrapConfig};
#[cfg(test)]
use foims_common::config::SnmpTrapUsmUser;
use foims_common::crypto::{decrypt_password_async, encrypt_password_async};
use foims_common::net::{generate_enrollment_token, valid_enrollment_token};
use foims_common::{AppError, log_info, msg};

mod legacy;
mod stored;
use stored::{StoredAgentConfig, StoredTrapConfig};

const TRAP_TYPE: &str = "snmp_trap";
const TRAP_KEY: &str = "config";
const AGENT_TYPE: &str = "agent_service";
const AGENT_KEY: &str = "config";
const TOKEN_KEY: &str = "enrollment_token";

/// 敏感值回显掩码（与数据库密码/JWT 密钥口径一致）。
pub const SECRET_MASK: &str = "***";

/// 敏感值加密：空串保持空串（noAuth/noPriv 与「未配置密码」无需密文）。
pub(super) async fn encrypt_secret(value: &str) -> Result<String, AppError> {
    if value.is_empty() {
        return Ok(String::new());
    }
    encrypt_password_async(value.to_string()).await
}

/// 敏感值解密：空串保持空串；密文损坏必须报错，不得以空密码降级。
pub(super) async fn decrypt_secret(value: &str) -> Result<String, AppError> {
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
    let mut trap = stored.into_config().await?;

    // 旧 JSON 没有通道 ID：一次性补齐并回写，之后掩码始终按 ID 还原。
    if trap.communities.iter().any(|row| row.id.is_empty()) {
        for row in &mut trap.communities {
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
        }
        let stored = StoredTrapConfig::from_config(&trap).await?;
        let value = serde_json::to_string(&stored).map_err(|e| {
            AppError::Internal(msg("server.system.serialize_failed").with("error", e))
        })?;
        upsert_value(pool, TRAP_TYPE, TRAP_KEY, &value).await?;
    }
    Ok(Some(trap))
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
    for community in &mut resolved.communities {
        if community.id.is_empty() {
            community.id = uuid::Uuid::new_v4().to_string();
        }
    }
    if let Some(current) = read_trap(pool).await? {
        restore_trap_secrets(&mut resolved, &current);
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

    let legacy = spawn_legacy_read(legacy::enrollment_token).await?;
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
    let legacy = spawn_legacy_read(legacy::trap_section).await?;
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
    let legacy = spawn_legacy_read(legacy::agent_section).await?;
    let agent = legacy.clone().unwrap_or_default();
    save_agent(pool, &agent).await?;
    if legacy.is_some() {
        log_info!("system.config_imported_from_file", section = "agent");
    }
    Ok(agent)
}

/// 在专用阻塞线程池执行旧 TOML 读取；连接池初始化路径只 await 结果。
async fn spawn_legacy_read<T>(read: fn() -> Result<T, AppError>) -> Result<T, AppError>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(read).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_load_task_failed").with("error", e))
    })?
}

/// 脱敏 Trap community 与 USM 密码（非空替换为掩码，空保持空），用于配置
/// 读取/备份响应。community 所属行的稳定 ID 保留，供保存时逐行还原。
pub fn mask_trap_secrets(config: &mut Config) {
    mask_trap_secrets_in_place(&mut config.snmp.trap);
}

fn mask_trap_secrets_in_place(trap: &mut SnmpTrapConfig) {
    for community in &mut trap.communities {
        if !community.community.is_empty() {
            community.community = SECRET_MASK.to_string();
        }
    }
    for user in &mut trap.users {
        if !user.auth_password.is_empty() {
            user.auth_password = SECRET_MASK.to_string();
        }
        if !user.priv_password.is_empty() {
            user.priv_password = SECRET_MASK.to_string();
        }
    }
}

/// 将请求/备份中携带掩码的 community 与 USM 密码还原为 DB 现值。
///
/// community 按稳定行 ID、USM 按用户名匹配，避免删除/重排后通道错位。
/// 只还原 `***`：空串是 USM「未配置密码」的合法语义。未命中时置空，
/// 由 [`ensure_trap_secrets_resolved`] 拒绝，绝不把掩码写入数据库。
pub fn restore_trap_secrets(incoming: &mut SnmpTrapConfig, stored: &SnmpTrapConfig) {
    for community in &mut incoming.communities {
        if community.community == SECRET_MASK {
            community.community = stored
                .communities
                .iter()
                .find(|row| row.id == community.id)
                .map_or_else(String::new, |row| row.community.clone());
        }
    }
    for user in &mut incoming.users {
        if user.auth_password == SECRET_MASK {
            user.auth_password = stored
                .users
                .iter()
                .find(|d| d.username == user.username)
                .map_or_else(String::new, |d| d.auth_password.clone());
        }
        if user.priv_password == SECRET_MASK {
            user.priv_password = stored
                .users
                .iter()
                .find(|d| d.username == user.username)
                .map_or_else(String::new, |d| d.priv_password.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trap_with_communities(
        communities: Vec<foims_common::config::SnmpTrapCommunity>,
    ) -> SnmpTrapConfig {
        SnmpTrapConfig {
            communities,
            ..SnmpTrapConfig::default()
        }
    }

    fn trap_with_users(users: Vec<SnmpTrapUsmUser>) -> SnmpTrapConfig {
        SnmpTrapConfig {
            users,
            ..SnmpTrapConfig::default()
        }
    }

    fn community(id: &str, name: &str) -> foims_common::config::SnmpTrapCommunity {
        foims_common::config::SnmpTrapCommunity {
            id: id.to_string(),
            community: name.to_string(),
            username: String::new(),
        }
    }

    #[test]
    fn community按稳定id还原_删除重排不会串到其他通道() {
        let stored = trap_with_communities(vec![
            community("row-a", "secret-a"),
            community("row-b", "secret-b"),
        ]);
        let mut incoming = trap_with_communities(vec![
            community("row-b", SECRET_MASK),
            community("row-a", SECRET_MASK),
            community("missing", SECRET_MASK),
        ]);
        restore_trap_secrets(&mut incoming, &stored);
        assert_eq!(incoming.communities[0].community, "secret-b");
        assert_eq!(incoming.communities[1].community, "secret-a");
        assert_eq!(incoming.communities[2].community, "");
        assert!(ensure_trap_secrets_resolved(&incoming).is_err());
    }

    #[test]
    fn trap脱敏保留id且不改变备注() {
        let mut trap = trap_with_communities(vec![community("row-a", "secret-a")]);
        for user in &mut trap.users {
            user.auth_password = "auth-secret".to_string();
        }
        mask_trap_secrets_in_place(&mut trap);
        assert_eq!(trap.communities[0].id, "row-a");
        assert_eq!(trap.communities[0].community, SECRET_MASK);
    }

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
        let incoming = vec![
            user("trapuser", SECRET_MASK, SECRET_MASK),
            user("newuser", SECRET_MASK, "newpriv"),
        ];
        let mut incoming = trap_with_users(incoming);
        let stored = trap_with_users(stored);
        restore_trap_secrets(&mut incoming, &stored);
        let incoming = incoming.users;
        assert_eq!(incoming[0].auth_password, "authpass");
        assert_eq!(incoming[0].priv_password, "privpass");
        assert_eq!(incoming[1].auth_password, "", "未命中的掩码应置空");
        assert_eq!(incoming[1].priv_password, "newpriv", "明文密码原样保留");
    }

    #[test]
    fn 空密码不参与还原_no_auth用户可清空() {
        let stored = trap_with_users(vec![user("trapuser", "authpass", "privpass")]);
        let mut incoming = trap_with_users(vec![user("trapuser", "", "")]);
        restore_trap_secrets(&mut incoming, &stored);
        assert_eq!(incoming.users[0].auth_password, "");
        assert_eq!(incoming.users[0].priv_password, "");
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
