//! 旧 `config.toml` 的一次性同步导入。
//!
//! 本模块没有 async 入口，只能由配置存储层通过 `spawn_blocking` 调用。
//! 直接解析 TOML 而不经 `Config::load`，是为了区分「段存在」与「段缺省后
//! 反序列化为默认值」，避免把默认值误记为文件导入。环境变量覆盖不参与导入
//! （旧部署的 trap/agent 段本就只写在文件里）。

use foims_common::config::{AgentConfig, SnmpTrapConfig};
use foims_common::{AppError, log_error, msg};

/// 读取旧配置中的指定顶层段；文件不存在等同于没有可导入内容。
fn section(section: &str) -> Result<Option<toml::Value>, AppError> {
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

/// 读取旧 `[snmp.trap]` 段；`snmp` 或 `trap` 缺省时不产生导入记录。
pub(super) fn trap_section() -> Result<Option<SnmpTrapConfig>, AppError> {
    let Some(snmp) = section("snmp")? else {
        return Ok(None);
    };
    let Some(trap) = snmp.get("trap").cloned() else {
        return Ok(None);
    };
    trap.try_into()
        .map(Some)
        .map_err(|e| AppError::Internal(msg("server.system.config_load_failed").with("error", e)))
}

/// 读取旧 `[agent]` 段；段缺省时不产生导入记录。
pub(super) fn agent_section() -> Result<Option<AgentConfig>, AppError> {
    let Some(agent) = section("agent")? else {
        return Ok(None);
    };
    agent
        .try_into()
        .map(Some)
        .map_err(|e| AppError::Internal(msg("server.system.config_load_failed").with("error", e)))
}

/// 读取旧 `[agent].enrollment_token`，供注册令牌独立初始化。
pub(super) fn enrollment_token() -> Result<String, AppError> {
    let token = section("agent")?
        .and_then(|agent| {
            agent
                .get("enrollment_token")
                .and_then(toml::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    Ok(token.trim().to_string())
}
