//! Agent 注册令牌生成、摘要与格式校验。

use hex::encode;

// Token 哈希

/// 令牌的 SHA-256 摘要（64 位小写十六进制）：注册/上报令牌落库只存哈希不存明文。
#[must_use]
pub fn generate_token_hash(token: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(token);
    let hash = hasher.finalize();
    let hash_bytes: &[u8] = hash.as_ref();
    encode(hash_bytes)
}

/// 生成 32 字节随机注册令牌的 64 位小写十六进制字符串（agent 注册令牌）。
#[must_use]
pub fn generate_enrollment_token() -> String {
    use rand::Rng;
    let mut bytes = vec![0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 校验注册令牌格式：64 位十六进制（与上报 Bearer 令牌同口径）。
#[must_use]
pub fn valid_enrollment_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}
