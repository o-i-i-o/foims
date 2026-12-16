//! 配置更新的结构化错误。

use thiserror::Error;

/// 初始化配置更新失败。调用方只记录详细原因，HTTP 响应仍由 InitError 统一脱敏。
#[derive(Debug, Error)]
pub enum ConfigUpdateError {
    #[error("配置更新阻塞任务执行失败: {0}")]
    Join(#[from] tokio::task::JoinError),

    #[error("读取或写入配置文件失败: {0}")]
    Io(#[from] std::io::Error),

    #[error("解析 TOML 文档失败: {0}")]
    DocumentParse(#[from] toml_edit::TomlError),

    #[error("解析 TOML 配置值失败: {0}")]
    ValueParse(#[from] toml::de::Error),

    /// common 配置助手的错误类型未在 foims-common 再导出；保留其完整诊断文本。
    #[error("更新 TOML 配置项失败: {0}")]
    Update(String),

    #[error("配置文件缺少 [database] 表: {path}")]
    MissingDatabaseTable { path: String },

    #[error("配置文件 [database] 缺少 {key} 键: {path}")]
    MissingDatabaseKey { path: String, key: &'static str },

    #[error("配置文件 [database].{key} 不是标量值: {path}")]
    NonScalarDatabaseValue { path: String, key: &'static str },
}
