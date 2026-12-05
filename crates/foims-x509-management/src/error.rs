//! 证书管理错误类型（消息 key 由前端 i18n 渲染）。

/// 证书管理只使用统一应用错误的验证、冲突、未找到和内部分支。
pub type CertManagerError = foims_common::AppError;
