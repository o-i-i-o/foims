//! access/refresh 令牌签发与保持登录时长策略。

use chrono::{Duration, Utc};
use jsonwebtoken::{Header, encode};
use uuid::Uuid;

use super::{JwtClaims, JwtUtils, RememberMe};

#[derive(Clone, Copy)]
pub struct TokenSubject<'a> {
    pub id: &'a Uuid,
    pub username: &'a str,
    pub role: &'a str,
    pub security_version: i64,
}

impl JwtUtils {
    pub fn generate_access_token(
        &self,
        subject: TokenSubject<'_>,
        device_fingerprint: Option<&str>,
        ip_address: Option<&str>,
    ) -> Result<String, jsonwebtoken::errors::Error> {
        let now = Utc::now();
        let exp =
            (now + Duration::seconds(self.config.access_token_expiry as i64)).timestamp() as usize;
        let iat = now.timestamp() as usize;
        let jti = Uuid::new_v4().to_string();

        let claims = JwtClaims {
            sub: subject.id.to_string(),
            username: subject.username.to_string(),
            role: subject.role.to_string(),
            sv: subject.security_version,
            exp,
            iat,
            iss: self.config.issuer.clone(),
            jti,
            aud: self.config.audience.clone(),
            token_type: "access".to_string(),
            device_fingerprint: device_fingerprint.map(std::string::ToString::to_string),
            ip_address: ip_address.map(std::string::ToString::to_string),
            // access 令牌不参与续期时长判定，保持登录标志仅写入 refresh 令牌
            remember_me: None,
        };

        encode(
            &Header::new(self.config.algorithm),
            &claims,
            &self.encoding_key,
        )
    }

    pub fn generate_refresh_token(
        &self,
        subject: TokenSubject<'_>,
        device_fingerprint: Option<&str>,
        ip_address: Option<&str>,
        remember_me: RememberMe,
    ) -> Result<String, jsonwebtoken::errors::Error> {
        let now = Utc::now();
        let remember_me_bool = remember_me.as_bool();
        // 如果勾选保持登录，使用配置的 Refresh Token 过期时间（通常较长，如7天）
        // 如果未勾选，使用较短的时间（例如24小时），或者与 Access Token 相同
        let expiry_seconds = if remember_me_bool {
            self.config.refresh_token_expiry
        } else {
            // 未勾选保持登录，Refresh Token 有效期设为 24 小时
            86400
        };

        let exp = (now + Duration::seconds(expiry_seconds as i64)).timestamp() as usize;
        let iat = now.timestamp() as usize;
        let jti = Uuid::new_v4().to_string();

        let claims = JwtClaims {
            sub: subject.id.to_string(),
            username: subject.username.to_string(),
            role: subject.role.to_string(),
            sv: subject.security_version,
            exp,
            iat,
            iss: self.config.issuer.clone(),
            jti,
            aud: self.config.audience.clone(),
            token_type: "refresh".to_string(),
            device_fingerprint: device_fingerprint.map(std::string::ToString::to_string),
            ip_address: ip_address.map(std::string::ToString::to_string),
            // 显式记录保持登录意图：续期时直接读 claim，替代旧的时长启发式
            remember_me: Some(remember_me_bool),
        };

        encode(
            &Header::new(self.config.algorithm),
            &claims,
            &self.encoding_key,
        )
    }
}
