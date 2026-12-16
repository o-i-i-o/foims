//! validator 校验错误到 i18n 消息的映射。
//!
//! 模型校验消息（`#[validate(..., message = "...")]`）已统一使用消息 key，
//! 此处提取第一个错误的 message 作为 key 返回给前端翻译。

use crate::msg::AppMessage;

/// 密码字节长度上限：bcrypt 仅使用前 72 字节，超长部分被静默截断——
/// 前 72 字节相同的口令将得到等价哈希，必须在入口拒绝（按 UTF-8 字节计）
pub const PASSWORD_MAX_BYTES: usize = 72;

/// 等保三权分立 + 超管角色白名单（唯一定义，foims-models / foims-init 复用）：
/// admin 超级管理员 / sysadmin 系统管理员 / secadmin 安全管理员 /
/// auditor 审计管理员 / user 普通用户
pub fn validate_role(role: &str) -> Result<(), validator::ValidationError> {
    match role {
        "admin" | "sysadmin" | "secadmin" | "auditor" | "user" => Ok(()),
        _ => Err(validator::ValidationError::new(
            "server.user.validation.role_invalid",
        )),
    }
}

/// LDAP/SSO 默认角色的附加限制；角色白名单由 `validate_role` 先行校验。
pub fn validate_external_role_not_admin(role: &str) -> Result<(), validator::ValidationError> {
    if role == "admin" {
        return Err(validator::ValidationError::new(
            "server.user.admin_role_admin_only",
        ));
    }
    Ok(())
}

/// validator 入口：密码字节长度上限，口径见 [`PASSWORD_MAX_BYTES`]
pub fn validate_password_max_bytes(password: &str) -> Result<(), validator::ValidationError> {
    if password.len() <= PASSWORD_MAX_BYTES {
        Ok(())
    } else {
        Err(validator::ValidationError::new("password_max_length"))
    }
}

/// 用户名禁含 '@'：登录标识查询为 `username = $1 OR email = $1`，允许 '@'
/// 会让用户名与他人的邮箱撞车，登录目标取决于行返回顺序（凭 A 凭据登入 B）。
/// '@' 保留给邮箱登录语义（旧数据不受影响，仅在创建时拦截）
pub fn validate_username_no_at(username: &str) -> Result<(), validator::ValidationError> {
    if username.contains('@') {
        return Err(validator::ValidationError::new(
            "server.user.validation.username_no_at",
        ));
    }
    Ok(())
}

/// 提取校验错误中的第一个消息 key。
pub fn validation_errors_to_message(err: &validator::ValidationErrors) -> AppMessage {
    let key = err
        .field_errors()
        .values()
        .next()
        .and_then(|errs| errs.first())
        .and_then(|e| e.message.as_ref().map(|m| m.to_string()))
        .unwrap_or_else(|| "server.error.validation".to_string());
    AppMessage::new(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use validator::{ValidationError, ValidationErrors};

    /// 构造仅含单个字段错误的校验错误集
    fn errors_with_message(message: Option<Cow<'static, str>>) -> ValidationErrors {
        let mut err = ValidationError::new("length");
        err.message = message;
        let mut errors = ValidationErrors::new();
        errors.add("username", err);
        errors
    }

    #[test]
    fn 空错误集_回退到通用校验失败_key() {
        let m = validation_errors_to_message(&ValidationErrors::new());
        assert_eq!(m.key(), "server.error.validation");
        assert!(m.params().is_empty(), "回退 key 不应携带参数");
    }

    #[test]
    fn 无消息的错误_回退到通用校验失败_key() {
        let m = validation_errors_to_message(&errors_with_message(None));
        assert_eq!(m.key(), "server.error.validation");
        assert!(m.params().is_empty());
    }

    #[test]
    fn 外部默认角色拒绝_admin并保留其他合法角色() {
        assert_eq!(
            validate_external_role_not_admin("admin")
                .expect_err("admin 不得作为外部建户默认角色")
                .code,
            "server.user.admin_role_admin_only"
        );
        for role in ["user", "auditor", "secadmin", "sysadmin"] {
            assert!(
                validate_external_role_not_admin(role).is_ok(),
                "非 admin 合法角色应保留: {role}"
            );
        }
        assert!(validate_external_role_not_admin("guest").is_ok());
        assert!(validate_role("guest").is_err());
    }

    #[test]
    fn server前缀消息_直接作为_key_不带参数() {
        let m = validation_errors_to_message(&errors_with_message(Some(Cow::from(
            "server.init.validation.username_length",
        ))));
        assert_eq!(m.key(), "server.init.validation.username_length");
        assert!(m.params().is_empty(), "合法 key 不应包装 reason 参数");
    }
}
