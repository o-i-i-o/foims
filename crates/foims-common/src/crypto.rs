//! AES-GCM 加解密、密码哈希与密钥管理的公共入口。

mod cipher;
mod key;

pub use cipher::{
    decrypt_credential_async, decrypt_password, decrypt_password_async, encrypt_password,
    encrypt_password_async,
};
pub use key::{CryptoKeyError, check_key_integrity, ensure_encryption_key};

/// 恒定时间字符串比较（防时序侧信道）。
///
/// 长度不同直接返回 false：长度信息本身不属于敏感范围
/// （foims-auth 与 foims-init 共用的唯一定义）。
#[must_use]
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut result = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        result |= x ^ y;
    }
    result == 0
}

/// bcrypt 密码哈希（spawn_blocking 包裹，避免阻塞 tokio 工作线程）。
///
/// foims-auth 与 foims-init 共用的唯一定义；72 字节入口校验由
/// `validation::validate_password_max_bytes` 在请求层完成。
pub async fn hash_password(password: &str) -> Result<String, AppError> {
    let password = password.to_string();
    tokio::task::spawn_blocking(move || bcrypt::hash(&password, bcrypt::DEFAULT_COST))
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.common.password_hash_task_failed").with("error", e))
        })?
        .map_err(|err| {
            AppError::Internal(msg("server.common.password_hash_failed").with("error", err))
        })
}

use crate::{AppError, msg};
