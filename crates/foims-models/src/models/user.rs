//! 用户领域模型：用户行模型与账号增改请求，及密码、邮箱、LDAP、二次验证
//! 各登录方式的请求载荷。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;
use validator::Validate;

/// 用户名统一去除首尾空白并转小写，避免仅大小写不同的重复账户。
pub fn normalize_username(username: &str) -> String {
    // 用户名不区分大小写：与 lower(username) 唯一索引及登录查询同口径。
    username.trim().to_lowercase()
}

/// 邮箱统一去除首尾空白并转小写；登录查询另对存量混合大小写数据做兼容。
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

#[derive(Debug, Serialize, Deserialize, Clone, FromRow, ts_rs::TS)]
#[ts(export)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub email: String,
    /// 手机号码（可空，选填联系信息；口径与 employees.phone 一致）
    pub phone: Option<String>,
    /// 角色白名单：admin（超管）/sysadmin/secadmin/auditor（等保三权分立）/user（普通用户）
    pub role: String,
    /// 账户启用开关：false 表示被禁用（登录与令牌刷新均拒绝）
    pub enabled: bool,
    /// 单独密码有效期（天），0 表示不启用；到期后账户自动禁用
    pub password_expiry_days: i32,
    pub two_factor_enabled: bool,
    pub two_factor_verified: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UserCreate {
    #[validate(length(min = 3, max = 50, message = "server.user.validation.username_length"))]
    #[validate(custom(
        function = "crate::models::validate_username_no_at",
        message = "server.user.validation.username_no_at"
    ))]
    pub username: String,
    /// bcrypt 仅使用前 72 字节，超长静默截断（按字节计），入库前拒绝
    #[validate(length(min = 8, message = "server.user.validation.password_length"))]
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub password: String,
    #[validate(email(message = "server.user.validation.email_invalid"))]
    #[validate(length(max = 100, message = "server.user.validation.email_length"))]
    pub email: String,
    /// 手机号码（选填，空串经 handler 规范化为 NULL；字符白名单校验在 handler 侧）
    #[serde(default)]
    #[validate(length(max = 20, message = "server.user.validation.phone_length"))]
    pub phone: Option<String>,
    /// 角色白名单：admin（超管）/sysadmin/secadmin/auditor（等保三权分立）/user（普通用户）
    #[validate(custom(
        function = "crate::models::validate_role",
        message = "server.user.validation.role_invalid"
    ))]
    pub role: String,
    /// 账户启用状态；缺省按启用处理，显式 false 创建禁用账户
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 单独密码有效期（天），缺省或 0 表示不启用
    #[serde(default)]
    #[validate(range(
        min = 0,
        max = 36500,
        message = "server.user.validation.password_expiry_range"
    ))]
    pub password_expiry_days: Option<i32>,
}

impl UserCreate {
    /// 创建语义的唯一入口：字段缺省（None）即启用，显式 false 保留禁用。
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UserUpdate {
    #[validate(email(message = "server.user.validation.email_invalid"))]
    #[validate(length(max = 100, message = "server.user.validation.email_length"))]
    pub email: Option<String>,
    /// 双层 Option：字段缺失不修改、JSON null 清空（SET NULL）、值设置新值；
    /// 空串经 trim 后放行，handler 侧规范化为 NULL（口径同 EmployeeUpdate.phone）
    #[serde(default, deserialize_with = "crate::models::deserialize_some")]
    #[validate(custom(
        function = "crate::models::validate_phone_opt",
        message = "server.user.validation.phone_length"
    ))]
    pub phone: Option<Option<String>>,
    /// 角色白名单：admin（超管）/sysadmin/secadmin/auditor（等保三权分立）/user（普通用户）
    #[validate(custom(
        function = "crate::models::validate_role_option",
        message = "server.user.validation.role_invalid"
    ))]
    pub role: Option<String>,
    pub enabled: Option<bool>,
    /// 单独密码有效期（天），None 表示不修改
    #[validate(range(
        min = 0,
        max = 36500,
        message = "server.user.validation.password_expiry_range"
    ))]
    pub password_expiry_days: Option<i32>,
    /// 管理员重置密码（None = 不修改；写入前过等保策略与历史重复检查）；
    /// bcrypt 仅使用前 72 字节，超长静默截断（按字节计），入库前拒绝
    #[validate(length(min = 8, message = "server.user.validation.password_length"))]
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub password: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UserLogin {
    #[validate(length(min = 3, max = 50, message = "server.user.validation.username_length"))]
    pub username: String,
    #[validate(length(min = 8, message = "server.user.validation.password_length"))]
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub password: String,
    pub remember_me: Option<bool>,
    /// 连续失败触发后的图形验证码（captcha_id + 用户输入）
    pub captcha_id: Option<String>,
    pub captcha_text: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct ForgotPasswordRequest {
    #[validate(email(message = "server.user.validation.email_invalid"))]
    #[validate(length(max = 100, message = "server.user.validation.email_length"))]
    pub email: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct ResetPasswordRequest {
    #[validate(length(min = 1))]
    pub token: String,
    #[validate(length(min = 8, message = "server.user.validation.password_length"))]
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub new_password: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TwoFactorLoginRequest {
    #[validate(length(min = 3, max = 50, message = "server.user.validation.username_length"))]
    pub username: String,
    #[validate(custom(
        function = "crate::models::validate_two_factor_password",
        message = "server.user.validation.password_length"
    ))]
    pub password: Option<String>,
    #[validate(length(min = 6, max = 6, message = "server.auth.validation.code_length"))]
    pub two_factor_code: String,
    pub remember_me: Option<bool>,
    /// 邮箱验证码或 SSO 首因素成功后签发的短期一次性挑战；
    /// 携带时跳过密码校验，但仍必须通过第二因素。
    #[serde(default)]
    #[ts(optional = nullable)]
    pub challenge: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct SendTwoFactorCodeRequest {
    #[validate(length(min = 3, max = 50, message = "server.user.validation.username_length"))]
    pub username: String,
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes_option",
        message = "server.user.validation.password_max_length"
    ))]
    pub password: Option<String>,
    /// 邮箱或 SSO 首因素返回的挑战；与密码二选一，用于请求邮箱第二因素。
    #[serde(default)]
    #[ts(optional = nullable)]
    pub challenge: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct SendLoginCodeRequest {
    #[validate(email(message = "server.user.validation.email_invalid"))]
    #[validate(length(max = 100, message = "server.user.validation.email_length"))]
    pub email: String,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct EmailLoginRequest {
    /// 与其余登录邮箱字段同口径：上限 100 字符
    #[validate(email(message = "server.common.validation.email_format"))]
    #[validate(length(max = 100, message = "server.user.validation.email_length"))]
    pub email: String,
    #[validate(length(min = 6, max = 6, message = "server.auth.validation.code_length"))]
    pub code: String,
    pub remember_me: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct LdapLoginRequest {
    #[validate(length(min = 1, max = 50, message = "server.user.validation.username_length"))]
    pub username: String,
    #[validate(length(min = 1, message = "server.auth.validation.password_required"))]
    #[validate(custom(
        function = "crate::models::validate_password_max_bytes",
        message = "server.user.validation.password_max_length"
    ))]
    pub password: String,
    pub remember_me: Option<bool>,
    /// 连续失败触发后的图形验证码（captcha_id + 用户输入）
    pub captcha_id: Option<String>,
    pub captcha_text: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::Validate;

    /// 构造合法的 UserCreate JSON
    fn valid_user_create_json() -> serde_json::Value {
        serde_json::json!({
            "username": "alice",
            "password": "password123",
            "email": "alice@example.com",
            "role": "admin"
        })
    }

    #[test]
    fn 用户名和邮箱均去首尾空白并转小写() {
        assert_eq!(normalize_username("  Alice Zhang  "), "alice zhang");
        assert_eq!(normalize_username("  Älice  "), "älice");
        assert_eq!(normalize_email("  User@Example.COM  "), "user@example.com");
        assert_eq!(normalize_email("USER@例え.テスト"), "user@例え.テスト");
    }

    #[test]
    fn 规范化后的创建请求通过长度与邮箱校验() -> Result<(), serde_json::Error> {
        let mut req: UserCreate = serde_json::from_value(serde_json::json!({
            "username": "  alice  ",
            "password": "password123",
            "email": "  Alice@Example.COM  ",
            "role": "user"
        }))?;
        req.username = normalize_username(&req.username);
        req.email = normalize_email(&req.email);
        req.validate()
            .unwrap_or_else(|errors| panic!("规范化后应通过校验: {errors:?}"));
        assert_eq!(req.username, "alice");
        assert_eq!(req.email, "alice@example.com");
        Ok(())
    }

    #[test]
    fn test_user_create_valid() -> Result<(), serde_json::Error> {
        let req: UserCreate = serde_json::from_value(valid_user_create_json())?;
        assert!(req.validate().is_ok(), "合法输入应通过校验");
        assert_eq!(req.username, "alice");
        assert_eq!(req.role, "admin");
        Ok(())
    }

    #[test]
    fn 创建请求的启用状态缺省为_none由处理器按_true落库() -> Result<(), serde_json::Error> {
        let req: UserCreate = serde_json::from_value(valid_user_create_json())?;
        assert_eq!(req.enabled, None);
        assert!(req.is_enabled());

        let disabled: UserCreate = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "password123",
            "email": "alice@example.com",
            "role": "user",
            "enabled": false
        }))?;
        assert_eq!(disabled.enabled, Some(false));
        assert!(!disabled.is_enabled());
        assert!(disabled.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_user_create_username_too_short() -> Result<(), serde_json::Error> {
        let mut json = valid_user_create_json();
        json["username"] = serde_json::json!("ab"); // 少于 3 位
        let req: UserCreate = serde_json::from_value(json)?;
        let Err(errors) = req.validate() else {
            panic!("过短用户名应被拒绝");
        };
        assert!(errors.errors().contains_key("username"));
        Ok(())
    }

    #[test]
    fn test_user_create_username_too_long() -> Result<(), serde_json::Error> {
        let mut json = valid_user_create_json();
        json["username"] = serde_json::json!("a".repeat(51)); // 超过 50 位
        let req: UserCreate = serde_json::from_value(json)?;
        assert!(req.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_user_create_password_too_short() -> Result<(), serde_json::Error> {
        let mut json = valid_user_create_json();
        json["password"] = serde_json::json!("1234567"); // 少于 8 位
        let req: UserCreate = serde_json::from_value(json)?;
        let Err(errors) = req.validate() else {
            panic!("过短密码应被拒绝");
        };
        assert!(errors.errors().contains_key("password"));
        Ok(())
    }

    #[test]
    fn test_user_create_password_too_long_bytes() -> Result<(), serde_json::Error> {
        // bcrypt 仅使用前 72 字节：73 字节（多字节字符）拒绝，72 字节通过
        let mut json = valid_user_create_json();
        json["password"] = serde_json::json!("密".repeat(25)); // 75 字节
        let req: UserCreate = serde_json::from_value(json)?;
        let Err(errors) = req.validate() else {
            panic!("超 72 字节密码应被拒绝");
        };
        assert!(errors.errors().contains_key("password"));

        let mut json = valid_user_create_json();
        json["password"] = serde_json::json!("a".repeat(72)); // 恰 72 字节
        let req: UserCreate = serde_json::from_value(json)?;
        assert!(req.validate().is_ok(), "72 字节密码应合法");
        Ok(())
    }

    #[test]
    fn test_login_password_too_long_bytes() -> Result<(), serde_json::Error> {
        // 登录 / LDAP / 2FA / 发码请求的密码同样受 72 字节上限约束
        let login: UserLogin = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "p".repeat(73)
        }))?;
        assert!(login.validate().is_err());

        let ldap: LdapLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "p".repeat(73)
        }))?;
        assert!(ldap.validate().is_err());

        let two_factor: TwoFactorLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "two_factor_code": "123456",
            "password": "p".repeat(73)
        }))?;
        assert!(two_factor.validate().is_err());

        // Option 密码为 None 时跳过校验
        let no_password: SendTwoFactorCodeRequest =
            serde_json::from_value(serde_json::json!({ "username": "alice" }))?;
        assert!(no_password.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_email_login_request_email_max_length() -> Result<(), serde_json::Error> {
        // 邮箱合法但超长（>100 字符）拒绝
        let long_email = format!("{}@example.com", "a".repeat(100));
        let req: EmailLoginRequest = serde_json::from_value(serde_json::json!({
            "email": long_email,
            "code": "123456"
        }))?;
        let Err(errors) = req.validate() else {
            panic!("超长邮箱应被拒绝");
        };
        assert!(errors.errors().contains_key("email"));
        Ok(())
    }

    #[test]
    fn test_user_create_email_invalid() -> Result<(), serde_json::Error> {
        let mut json = valid_user_create_json();
        json["email"] = serde_json::json!("not-an-email");
        let req: UserCreate = serde_json::from_value(json)?;
        let Err(errors) = req.validate() else {
            panic!("非法邮箱应被拒绝");
        };
        assert!(errors.errors().contains_key("email"));
        Ok(())
    }

    #[test]
    fn test_user_create_role_invalid() -> Result<(), serde_json::Error> {
        let mut json = valid_user_create_json();
        json["role"] = serde_json::json!("superadmin");
        let req: UserCreate = serde_json::from_value(json)?;
        let Err(errors) = req.validate() else {
            panic!("非法角色应被拒绝");
        };
        assert!(errors.errors().contains_key("role"));
        Ok(())
    }

    #[test]
    fn test_user_create_serde_roundtrip() -> Result<(), serde_json::Error> {
        // 序列化 → 反序列化 → 再序列化，两次 JSON 应一致
        let req: UserCreate = serde_json::from_value(valid_user_create_json())?;
        let first = serde_json::to_value(&req)?;
        let back: UserCreate = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }

    #[test]
    fn test_user_update_all_none_valid() -> Result<(), serde_json::Error> {
        // 空对象：全部字段缺省为 None，校验通过
        let req: UserUpdate = serde_json::from_value(serde_json::json!({}))?;
        assert!(req.validate().is_ok());
        assert_eq!(req.email, None);
        assert_eq!(req.role, None);
        assert_eq!(req.enabled, None);
        Ok(())
    }

    #[test]
    fn test_user_update_full_valid() -> Result<(), serde_json::Error> {
        let req: UserUpdate = serde_json::from_value(serde_json::json!({
            "email": "bob@example.com",
            "role": "user",
            "enabled": false
        }))?;
        assert!(req.validate().is_ok());
        assert_eq!(req.enabled, Some(false));

        // phone 三态：缺省不修改 / null 清空 / 值设置新值
        assert_eq!(req.phone, None);
        let clear: UserUpdate = serde_json::from_value(serde_json::json!({ "phone": null }))?;
        assert!(clear.validate().is_ok());
        assert_eq!(clear.phone, Some(None));
        let set: UserUpdate =
            serde_json::from_value(serde_json::json!({ "phone": "13800138000" }))?;
        assert!(set.validate().is_ok());
        assert_eq!(set.phone, Some(Some("13800138000".to_string())));
        Ok(())
    }

    #[test]
    fn test_user_phone_validation() -> Result<(), serde_json::Error> {
        // 超过 20 字符拒绝（创建与更新同口径）
        let long: UserCreate = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "password123",
            "email": "alice@example.com",
            "role": "user",
            "phone": "1".repeat(21)
        }))?;
        let Err(errors) = long.validate() else {
            panic!("超长手机号应被拒绝");
        };
        assert!(errors.errors().contains_key("phone"));

        let long_update: UserUpdate =
            serde_json::from_value(serde_json::json!({ "phone": "1".repeat(21) }))?;
        assert!(long_update.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_user_update_invalid_fields() -> Result<(), serde_json::Error> {
        let mut json = serde_json::json!({
            "email": "bad-email",
            "role": "guest"
        });
        let req: UserUpdate = serde_json::from_value(json.clone())?;
        let Err(errors) = req.validate() else {
            panic!("非法邮箱与角色应被拒绝");
        };
        assert!(errors.errors().contains_key("email"));
        assert!(errors.errors().contains_key("role"));

        // 单独非法角色也拒绝
        json["email"] = serde_json::json!("bob@example.com");
        let req2: UserUpdate = serde_json::from_value(json)?;
        let Err(errors2) = req2.validate() else {
            panic!("非法角色应被拒绝");
        };
        assert!(errors2.errors().contains_key("role"));
        Ok(())
    }

    #[test]
    fn test_user_login_valid_and_invalid() -> Result<(), serde_json::Error> {
        let req: UserLogin = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "password123",
            "remember_me": true
        }))?;
        assert!(req.validate().is_ok());
        assert_eq!(req.remember_me, Some(true));

        // 用户名过短拒绝
        let short: UserLogin = serde_json::from_value(serde_json::json!({
            "username": "ab",
            "password": "password123"
        }))?;
        let Err(errors) = short.validate() else {
            panic!("过短用户名应被拒绝");
        };
        assert!(errors.errors().contains_key("username"));

        // 密码过短拒绝
        let weak: UserLogin = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "short"
        }))?;
        let Err(errors2) = weak.validate() else {
            panic!("过短密码应被拒绝");
        };
        assert!(errors2.errors().contains_key("password"));
        Ok(())
    }

    #[test]
    fn test_user_login_remember_me_default_none() -> Result<(), serde_json::Error> {
        // remember_me 可省略，反序列化为 None
        let req: UserLogin = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "password123"
        }))?;
        assert_eq!(req.remember_me, None);
        assert!(req.validate().is_ok());
        Ok(())
    }

    #[test]
    fn test_forgot_password_request_email() -> Result<(), serde_json::Error> {
        let ok: ForgotPasswordRequest =
            serde_json::from_value(serde_json::json!({ "email": "a@b.com" }))?;
        assert!(ok.validate().is_ok());

        let bad: ForgotPasswordRequest =
            serde_json::from_value(serde_json::json!({ "email": "no-at-sign" }))?;
        let Err(errors) = bad.validate() else {
            panic!("非法邮箱应被拒绝");
        };
        assert!(errors.errors().contains_key("email"));
        Ok(())
    }

    #[test]
    fn test_reset_password_request_validation() -> Result<(), serde_json::Error> {
        let ok: ResetPasswordRequest = serde_json::from_value(serde_json::json!({
            "token": "some-token",
            "new_password": "newpassword8"
        }))?;
        assert!(ok.validate().is_ok());

        // 空 token 拒绝
        let empty_token: ResetPasswordRequest = serde_json::from_value(serde_json::json!({
            "token": "",
            "new_password": "newpassword8"
        }))?;
        let Err(errors) = empty_token.validate() else {
            panic!("空 token 应被拒绝");
        };
        assert!(errors.errors().contains_key("token"));

        // 过短新密码拒绝
        let weak: ResetPasswordRequest = serde_json::from_value(serde_json::json!({
            "token": "some-token",
            "new_password": "short"
        }))?;
        let Err(errors2) = weak.validate() else {
            panic!("过短新密码应被拒绝");
        };
        assert!(errors2.errors().contains_key("new_password"));
        Ok(())
    }

    #[test]
    fn test_two_factor_login_code_length() -> Result<(), serde_json::Error> {
        let ok: TwoFactorLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "two_factor_code": "123456"
        }))?;
        assert!(ok.validate().is_ok());

        // 邮箱首因素旧前端的空密码可通过字段校验，由 handler 要求有效 challenge；
        // 非空短密码仍按原长度策略拒绝。
        let empty_password: TwoFactorLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "",
            "two_factor_code": "123456"
        }))?;
        assert!(empty_password.validate().is_ok());
        let short_password: TwoFactorLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "short",
            "two_factor_code": "123456"
        }))?;
        assert!(short_password.validate().is_err());

        // 5 位验证码拒绝
        let short: TwoFactorLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "two_factor_code": "12345"
        }))?;
        let Err(errors) = short.validate() else {
            panic!("5 位验证码应被拒绝");
        };
        assert!(errors.errors().contains_key("two_factor_code"));
        Ok(())
    }

    #[test]
    fn test_send_two_factor_code_request() -> Result<(), serde_json::Error> {
        let ok: SendTwoFactorCodeRequest = serde_json::from_value(serde_json::json!({
            "username": "alice"
        }))?;
        assert!(ok.validate().is_ok());
        assert_eq!(ok.password, None); // password 可选

        let bad: SendTwoFactorCodeRequest =
            serde_json::from_value(serde_json::json!({ "username": "ab" }))?;
        assert!(bad.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_send_login_code_and_email_login() -> Result<(), serde_json::Error> {
        let send: SendLoginCodeRequest = serde_json::from_value(serde_json::json!({
            "email": "a@b.com"
        }))?;
        assert!(send.validate().is_ok());

        let login: EmailLoginRequest = serde_json::from_value(serde_json::json!({
            "email": "a@b.com",
            "code": "123456"
        }))?;
        assert!(login.validate().is_ok());

        // 邮箱非法与验证码长度不符分别拒绝
        let bad_email: SendLoginCodeRequest =
            serde_json::from_value(serde_json::json!({ "email": "bad" }))?;
        assert!(bad_email.validate().is_err());

        let bad_code: EmailLoginRequest = serde_json::from_value(serde_json::json!({
            "email": "a@b.com",
            "code": "12345"
        }))?;
        let Err(errors) = bad_code.validate() else {
            panic!("5 位验证码应被拒绝");
        };
        assert!(errors.errors().contains_key("code"));
        Ok(())
    }

    #[test]
    fn test_ldap_login_request_validation() -> Result<(), serde_json::Error> {
        let ok: LdapLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "secret"
        }))?;
        assert!(ok.validate().is_ok());

        // LDAP 密码仅要求非空（min = 1），短密码也应通过
        let short: LdapLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": "x"
        }))?;
        assert!(short.validate().is_ok());

        // 空密码拒绝
        let empty: LdapLoginRequest = serde_json::from_value(serde_json::json!({
            "username": "alice",
            "password": ""
        }))?;
        let Err(errors) = empty.validate() else {
            panic!("空密码应被拒绝");
        };
        assert!(errors.errors().contains_key("password"));

        // 空用户名拒绝
        let no_user: LdapLoginRequest =
            serde_json::from_value(serde_json::json!({ "username": "", "password": "x" }))?;
        assert!(no_user.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_user_entity_serde_roundtrip() -> Result<(), serde_json::Error> {
        // User 实体含时间戳，往返序列化应保持一致
        let user = User {
            id: Uuid::new_v4(),
            username: "alice".to_string(),
            email: "alice@example.com".to_string(),
            phone: Some("13800138000".to_string()),
            role: "admin".to_string(),
            enabled: true,
            password_expiry_days: 0,
            two_factor_enabled: false,
            two_factor_verified: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let first = serde_json::to_value(&user)?;
        let back: User = serde_json::from_value(first.clone())?;
        let second = serde_json::to_value(&back)?;
        assert_eq!(first, second);
        Ok(())
    }
}
