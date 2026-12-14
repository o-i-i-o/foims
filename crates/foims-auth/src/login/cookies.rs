//! 认证 Cookie 的安全属性与响应写入。

use axum::http::HeaderValue;
use axum::http::header::SET_COOKIE;
use axum::response::Response;
use axum_extra::extract::cookie::{Cookie, SameSite};

use crate::meta::CookieSecurity;
use foims_common::{AppError, msg};

pub(crate) fn create_auth_cookie(
    name: &str,
    value: &str,
    max_age: i64,
    security: CookieSecurity,
) -> Cookie<'static> {
    let mut cookie = Cookie::build((name.to_string(), value.to_string()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(max_age))
        .build();
    if security == CookieSecurity::HttpsOnly {
        cookie.set_secure(true);
    }
    cookie
}

pub(crate) fn create_clear_cookie(name: &str, security: CookieSecurity) -> Cookie<'static> {
    let mut cookie = Cookie::build((name.to_string(), String::new()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(0))
        .build();
    if security == CookieSecurity::HttpsOnly {
        cookie.set_secure(true);
    }
    cookie
}

pub(crate) fn append_cookie_to_response(
    response: &mut Response,
    cookie: &Cookie,
) -> Result<(), AppError> {
    let header_value = HeaderValue::from_str(&cookie.to_string())
        .map_err(|e| AppError::Internal(msg("server.common.cookie_invalid").with("error", e)))?;
    response.headers_mut().append(SET_COOKIE, header_value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 清除cookie_字段与_secure_开关() {
        let plain = create_clear_cookie("foims_access", CookieSecurity::Http);
        assert_eq!(plain.name(), "foims_access");
        assert_eq!(plain.value(), "");
        assert_eq!(plain.path(), Some("/"));
        assert!(plain.http_only().unwrap_or(false));
        assert!(!plain.secure().unwrap_or(false));
        // 清除型 cookie：max_age 归零使浏览器立即失效
        assert!(plain.max_age().is_some_and(|d| d.is_zero()));

        let secured = create_clear_cookie("foims_refresh", CookieSecurity::HttpsOnly);
        assert!(secured.secure().unwrap_or(false));
    }
}
