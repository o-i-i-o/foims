//! AES-GCM 密文格式、加解密与异步阻塞边界。

use aes_gcm::{
    Aes256Gcm,
    aead::{Aead, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use rand::RngExt;

use super::key::ensure_encryption_key;
use crate::{AppError, msg};
use crate::{log_error, log_warn};

/// GCM 标准 nonce 长度（96 bit）；密文布局为 Base64(nonce || 密文+标签)，
/// 属存量数据格式约束，改动会导致历史密文不可解。
const NONCE_SIZE: usize = 12;

/// AES-GCM 加密核心：密钥与 nonce 显式注入，不落进程级密钥缓存，
/// 供 [`encrypt_password`] 装配与单元测试（固定测试密钥）共用同一实现。
fn encrypt_with_key(
    key: &[u8],
    nonce_bytes: [u8; NONCE_SIZE],
    plaintext: &str,
) -> Result<String, AppError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| {
        log_error!("log.crypto.cipher_init_failed", error = e);
        AppError::Internal(msg("server.common.cipher_init_failed").with("error", e))
    })?;

    let nonce = aes_gcm::Nonce::from(nonce_bytes);
    let ciphertext = cipher.encrypt(&nonce, plaintext.as_bytes()).map_err(|e| {
        log_error!("log.crypto.encrypt_failed", error = e);
        AppError::Internal(msg("server.common.encrypt_failed").with("error", e))
    })?;

    let mut result = nonce_bytes.to_vec();
    result.extend(ciphertext);

    Ok(BASE64.encode(&result))
}

/// AES-GCM 解密核心：密钥显式注入（输入校验与错误语义与
/// [`decrypt_password`] 一致），供其装配与单元测试共用同一实现。
fn decrypt_with_key(key: &[u8], encrypted_password: &str) -> Result<String, String> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|e| format!("解密失败: 加密密钥长度不正确: {e}"))?;

    let decoded = BASE64
        .decode(encrypted_password)
        .map_err(|e| format!("解密失败: Base64解码错误: {e}"))?;

    if decoded.len() < NONCE_SIZE {
        return Err(format!(
            "解密失败: 密文长度不足 (期望>{}字节, 实际{}字节)",
            NONCE_SIZE,
            decoded.len()
        ));
    }

    let (nonce_bytes, ciphertext) = decoded.split_at(NONCE_SIZE);
    let nonce_arr: [u8; NONCE_SIZE] = nonce_bytes
        .try_into()
        .map_err(|_| format!("解密失败: Nonce长度不正确 (期望{}字节)", NONCE_SIZE))?;
    let nonce = aes_gcm::Nonce::from(nonce_arr);

    let plaintext = cipher.decrypt(&nonce, ciphertext).map_err(|_| {
        log_warn!("log.crypto.decrypt_failed_hint");
        log_warn!(
            "log.crypto.decrypt_detail",
            key_len = key.len(),
            nonce_len = nonce_bytes.len(),
            ciphertext_len = ciphertext.len()
        );
        "解密失败: AES-GCM解密错误".to_string()
    })?;

    String::from_utf8(plaintext).map_err(|e| format!("解密失败: UTF-8解码错误: {e}"))
}

/// AES-GCM 加密（进程密钥 + 每次随机 nonce）：输出 Base64(nonce || 密文+标签)。
/// 密钥加载失败（fail-closed 规则见 load_key_material 注释）映射为 Internal 错误。
pub fn encrypt_password(password: &str) -> Result<String, AppError> {
    let key = ensure_encryption_key().map_err(|e| {
        log_error!("log.crypto.key_load_failed", error = e);
        AppError::Internal(msg("server.common.cipher_init_failed").with("error", e))
    })?;

    let mut nonce_bytes = [0u8; NONCE_SIZE];
    rand::rng().fill(&mut nonce_bytes);
    encrypt_with_key(key, nonce_bytes, password)
}

/// [`encrypt_password`] 输出的解密；密钥、Base64、长度、GCM 标签、UTF-8 任一
/// 校验失败均以错误文本返回。
pub fn decrypt_password(encrypted_password: &str) -> Result<String, String> {
    let key = ensure_encryption_key().map_err(|e| format!("解密失败: 加密密钥加载失败: {e}"))?;
    decrypt_with_key(key, encrypted_password)
}

/// [`encrypt_password`] 的 spawn_blocking 版本（避免阻塞 tokio 工作线程）。
pub async fn encrypt_password_async(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || encrypt_password(&password))
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.common.encrypt_task_failed").with("error", e))
        })?
}

/// [`decrypt_password`] 的 spawn_blocking 版本（避免阻塞 tokio 工作线程）。
pub async fn decrypt_password_async(encrypted: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || decrypt_password(&encrypted))
        .await
        .map_err(|e| format!("解密任务失败: {e}"))?
}

/// 按借用接收待解密凭据，由调用方决定所有权，避免调用点为跨 await 传递而克隆
pub async fn decrypt_credential_async(value: Option<&str>) -> Result<Option<String>, AppError> {
    match value {
        Some(v) => decrypt_password_async(v.to_string())
            .await
            .map(Some)
            .map_err(|e| AppError::Internal(msg("server.common.decrypt_failed").with("error", e))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests;
