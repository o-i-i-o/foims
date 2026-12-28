//! 配置文件的同步读写实现。
//!
//! 本模块没有 async 入口，所有函数只能由 async 编排层放入阻塞线程池，
//! 避免在 Tokio worker 上执行文件 I/O。回读确认由编排层另起阻塞任务，
//! 且必须保留原写入错误作为回读失败时的返回值。

use crate::context::InitMode;
use crate::types::DatabaseConfig;

use super::error::ConfigUpdateError;

/// 调用 common 助手保留格式地更新初始化开关。
pub(super) fn write_enabled(path: &str, mode: InitMode) -> Result<(), ConfigUpdateError> {
    foims_common::config::update_toml_value(
        path,
        "init",
        "enabled",
        toml_edit::Value::from(mode.is_enabled()),
    )
    .map_err(|error| ConfigUpdateError::Update(error.to_string()))
}

/// 读取已提交的初始化开关；读取或解析失败由调用方按“无法确认”处理。
pub(crate) fn read_enabled(path: &str) -> Result<Option<bool>, ConfigUpdateError> {
    let content = std::fs::read_to_string(path)?;
    let document = content.parse::<toml_edit::DocumentMut>()?;
    Ok(document
        .get("init")
        .and_then(|item| item.get("enabled"))
        .and_then(|item| item.as_bool()))
}

/// 一次解析并更新数据库连接五要素，保留其余配置、注释与文件权限。
pub(super) fn write_database(
    path: &str,
    database: &DatabaseConfig,
) -> Result<(), ConfigUpdateError> {
    let content = std::fs::read_to_string(path)?;
    let mut document = content.parse::<toml_edit::DocumentMut>()?;
    let Some(table) = document
        .get_mut("database")
        .and_then(|item| item.as_table_like_mut())
    else {
        return Err(ConfigUpdateError::MissingDatabaseTable {
            path: path.to_string(),
        });
    };

    for (key, value) in [
        ("host", toml_edit::Value::from(database.host.as_str())),
        ("port", toml_edit::Value::from(i64::from(database.port))),
        (
            "database",
            toml_edit::Value::from(database.database.as_str()),
        ),
        (
            "username",
            toml_edit::Value::from(database.username.as_str()),
        ),
        (
            "password",
            toml_edit::Value::from(database.password.as_str()),
        ),
    ] {
        let Some(item) = table.get_mut(key) else {
            return Err(ConfigUpdateError::MissingDatabaseKey {
                path: path.to_string(),
                key,
            });
        };
        let Some(old_value) = item.as_value_mut() else {
            return Err(ConfigUpdateError::NonScalarDatabaseValue {
                path: path.to_string(),
                key,
            });
        };
        let decor = old_value.decor().clone();
        let mut new_value = value;
        *new_value.decor_mut() = decor;
        *old_value = new_value;
    }

    foims_common::write_atomic(path, document.to_string().as_bytes())?;
    Ok(())
}

pub(super) fn read_database_matches(
    path: &str,
    expected: &DatabaseConfig,
) -> Result<bool, ConfigUpdateError> {
    let content = std::fs::read_to_string(path)?;
    let value = content.parse::<toml::Value>()?;
    let database = value
        .get("database")
        .and_then(|item| item.as_table())
        .ok_or_else(|| ConfigUpdateError::MissingDatabaseTable {
            path: path.to_string(),
        })?;
    let actual = (
        database.get("host").and_then(|value| value.as_str()),
        database.get("port").and_then(|value| value.as_integer()),
        database.get("database").and_then(|value| value.as_str()),
        database.get("username").and_then(|value| value.as_str()),
        database.get("password").and_then(|value| value.as_str()),
    );
    Ok(actual.0 == Some(expected.host.as_str())
        && actual.1 == Some(i64::from(expected.port))
        && actual.2 == Some(expected.database.as_str())
        && actual.3 == Some(expected.username.as_str())
        && actual.4 == Some(expected.password.as_str()))
}
