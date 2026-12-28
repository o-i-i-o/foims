//! 数据管理模块的公共类型、错误定义与数据提供者抽象。

use async_trait::async_trait;
use foims_common::{AppError, AppMessage, DbErrorKind, msg};
use serde::Deserialize;
use sqlx::PgPool;
use thiserror::Error;
use validator::Validate;

/// 数据管理保留业务代码正在匹配的五类错误；HTTP 响应统一由 `AppError` 提供。
#[derive(Error, Debug)]
pub enum DataError {
    #[error("数据库错误: {0}")]
    Database(AppMessage),

    #[error("资源未找到: {0}")]
    NotFound(AppMessage),

    #[error("验证失败: {0}")]
    Validation(AppMessage),

    #[error("冲突: {0}")]
    Conflict(AppMessage),

    #[error("内部错误: {0}")]
    Internal(AppMessage),
}

impl From<sqlx::Error> for DataError {
    fn from(err: sqlx::Error) -> Self {
        match foims_common::classify_db_error(&err) {
            DbErrorKind::Conflict(m) => DataError::Conflict(m),
            DbErrorKind::Validation(m) => DataError::Validation(m),
            DbErrorKind::NotFound => DataError::NotFound(msg("server.common.not_found")),
            DbErrorKind::Database(m) => DataError::Database(m),
        }
    }
}

impl From<AppError> for DataError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::Database(message) => DataError::Database(message),
            AppError::NotFound(message) => DataError::NotFound(message),
            AppError::Validation(message)
            | AppError::Unauthorized(message)
            | AppError::Forbidden(message)
            | AppError::Snmp(message)
            | AppError::Ipmi(message) => DataError::Validation(message),
            AppError::Conflict(message) => DataError::Conflict(message),
            AppError::Internal(message) => DataError::Internal(message),
        }
    }
}

impl From<validator::ValidationErrors> for DataError {
    fn from(err: validator::ValidationErrors) -> Self {
        DataError::Validation(foims_common::validation_errors_to_message(&err))
    }
}

impl From<DataError> for AppError {
    fn from(err: DataError) -> Self {
        match err {
            DataError::Database(m) => AppError::Database(m),
            DataError::NotFound(m) => AppError::NotFound(m),
            DataError::Validation(m) => AppError::Validation(m),
            DataError::Conflict(m) => AppError::Conflict(m),
            DataError::Internal(m) => AppError::Internal(m),
        }
    }
}

pub type DataResult<T> = Result<T, DataError>;

use foims_common::config::DatabaseConfig;

#[async_trait]
pub trait DataProvider: Clone + Send + Sync + 'static {
    fn pool(&self) -> DataResult<PgPool>;
    fn database_config(&self) -> DatabaseConfig;
    /// 将明文凭据加密为本实例密文（导入设备 SNMP 凭据列时使用）。
    async fn encrypt_password(&self, plain: &str) -> DataResult<String>;
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct ClearLogsRequest {
    #[validate(length(min = 1, max = 20, message = "server.logs.validation.log_type_length"))]
    pub log_type: String,
    pub days: Option<i32>,
}
