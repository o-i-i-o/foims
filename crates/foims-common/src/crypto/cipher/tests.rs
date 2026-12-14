use super::*;

/// 固定测试密钥（32 字节）：仅测试内部使用，非生产凭据。
fn test_key() -> Vec<u8> {
    vec![0x42u8; 32]
}

fn test_nonce(fill: u8) -> [u8; NONCE_SIZE] {
    [fill; NONCE_SIZE]
}

/// 用固定密钥与 nonce 加密（密码学核心的直接调用，不落盘不碰 /etc）
fn encrypt_with(key: &[u8], nonce: [u8; NONCE_SIZE], plaintext: &str) -> String {
    encrypt_with_key(key, nonce, plaintext).unwrap_or_else(|e| panic!("测试加密应成功: {e}"))
}

// 加解密往返（密钥注入，无文件系统依赖）

#[test]
fn test_encrypt_decrypt() {
    let password = "test_password_123";
    let encrypted = encrypt_with(&test_key(), test_nonce(1), password);
    let decrypted =
        decrypt_with_key(&test_key(), &encrypted).unwrap_or_else(|e| panic!("解密失败: {e}"));
    assert_eq!(password, decrypted);
}

#[test]
fn test_encrypt_produces_different_output() {
    // nonce 不同则密文不同，且均可用同一密钥解回
    let password = "test_password_123";
    let encrypted1 = encrypt_with(&test_key(), test_nonce(7), password);
    let encrypted2 = encrypt_with(&test_key(), test_nonce(8), password);
    assert_ne!(encrypted1, encrypted2);

    assert_eq!(
        password,
        decrypt_with_key(&test_key(), &encrypted1).unwrap_or_default()
    );
    assert_eq!(
        password,
        decrypt_with_key(&test_key(), &encrypted2).unwrap_or_default()
    );
}

#[test]
fn test_encrypt_decrypt_empty_string() {
    // 空明文也应可加解密往返（密文仅含 nonce + 16 字节认证标签）
    let encrypted = encrypt_with(&test_key(), test_nonce(2), "");
    let decrypted =
        decrypt_with_key(&test_key(), &encrypted).unwrap_or_else(|e| panic!("空串解密失败: {e}"));
    assert_eq!(decrypted, "");
}

#[test]
fn test_encrypt_decrypt_multibyte_utf8() {
    let password = "超级管理员密码🔐P@ssw0rd！";
    let encrypted = encrypt_with(&test_key(), test_nonce(3), password);
    let decrypted =
        decrypt_with_key(&test_key(), &encrypted).unwrap_or_else(|e| panic!("解密失败: {e}"));
    assert_eq!(password, decrypted);
}

#[test]
fn test_encrypt_ciphertext_layout() {
    // 密文结构：Base64(12 字节 nonce || 明文 || 16 字节 GCM 标签)
    let plaintext = "0123456789abcdef"; // 16 字节
    let encrypted = encrypt_with(&test_key(), test_nonce(4), plaintext);
    let decoded = BASE64
        .decode(&encrypted)
        .unwrap_or_else(|e| panic!("密文应为合法 Base64: {e}"));
    assert_eq!(
        decoded.len(),
        NONCE_SIZE + 16 + 16,
        "长度应为 nonce+明文+标签"
    );
}

#[test]
fn test_decrypt_rejects_invalid_base64() {
    let result = decrypt_with_key(&test_key(), "!!!not-base64!!!");
    let err = result.err().unwrap_or_default();
    assert!(
        err.contains("Base64"),
        "错误信息应指明 Base64 解码失败: {err}"
    );
}

#[test]
fn test_decrypt_rejects_short_ciphertext() {
    // 解码后不足 nonce 长度（12 字节）应直接失败
    let short = BASE64.encode([0u8; NONCE_SIZE - 1]);
    let result = decrypt_with_key(&test_key(), &short);
    let err = result.err().unwrap_or_default();
    assert!(err.contains("长度不足"), "错误信息应指明长度不足: {err}");
    // 恰好 12 字节（只有 nonce、无密文）交给 AES-GCM 解密失败分支
    let nonce_only = BASE64.encode([0u8; NONCE_SIZE]);
    assert!(
        decrypt_with_key(&test_key(), &nonce_only).is_err(),
        "仅有 nonce 应解密失败"
    );
}

#[test]
fn test_decrypt_rejects_tampered_ciphertext() {
    // 篡改密文区任一字节，GCM 认证标签校验必须失败
    let encrypted = encrypt_with(&test_key(), test_nonce(5), "tamper-me");
    let mut decoded = BASE64
        .decode(&encrypted)
        .unwrap_or_else(|e| panic!("Base64 解码失败: {e}"));
    let last = decoded.len() - 1;
    decoded[last] ^= 0xFF;
    let tampered = BASE64.encode(&decoded);
    let result = decrypt_with_key(&test_key(), &tampered);
    let err = result.err().unwrap_or_default();
    assert!(
        err.contains("AES-GCM"),
        "错误信息应为 AES-GCM 解密错误: {err}"
    );
}

#[test]
fn test_decrypt_rejects_tampered_nonce() {
    let encrypted = encrypt_with(&test_key(), test_nonce(6), "tamper-nonce");
    let mut decoded = BASE64
        .decode(&encrypted)
        .unwrap_or_else(|e| panic!("Base64 解码失败: {e}"));
    decoded[0] ^= 0x01;
    let tampered = BASE64.encode(&decoded);
    assert!(
        decrypt_with_key(&test_key(), &tampered).is_err(),
        "篡改 nonce 后应解密失败"
    );
}

#[test]
fn test_encrypt_long_text_roundtrip() {
    // 长文本（约 100KB）分段无关地往返成功（AES-GCM 单次加密无分块限制）
    let long_text = "长".repeat(32_768); // 98_304 字节
    let encrypted = encrypt_with(&test_key(), test_nonce(9), &long_text);
    let decrypted =
        decrypt_with_key(&test_key(), &encrypted).unwrap_or_else(|e| panic!("解密失败: {e}"));
    assert_eq!(decrypted, long_text);
}

#[test]
fn test_different_plaintexts_produce_different_ciphertexts() {
    let enc1 = encrypt_with(&test_key(), test_nonce(10), "password-a");
    let enc2 = encrypt_with(&test_key(), test_nonce(11), "password-b");
    assert_ne!(enc1, enc2, "不同明文不应产生相同密文");
}

#[test]
fn test_decrypt_rejects_wrong_key() {
    // 密钥不一致时 GCM 标签校验必须失败（防默默用错密钥解密）
    let encrypted = encrypt_with(&test_key(), test_nonce(12), "secret");
    let other_key = vec![0x99u8; 32];
    assert!(
        decrypt_with_key(&other_key, &encrypted).is_err(),
        "错误密钥不应能解密"
    );
}

#[tokio::test]
async fn test_encrypt_decrypt_async_roundtrip() {
    // spawn_blocking 包裹链路与同步核心行为一致（密钥注入版，不碰 /etc）
    let plaintext = "async-credential-测试";
    let key = test_key();
    let encrypted = tokio::task::spawn_blocking({
        let key = key.clone();
        let plaintext = plaintext.to_string();
        move || encrypt_with_key(&key, test_nonce(13), &plaintext)
    })
    .await
    .unwrap_or_else(|e| panic!("异步加密任务失败: {e}"))
    .unwrap_or_else(|e| panic!("异步加密失败: {e}"));
    let decrypted = tokio::task::spawn_blocking(move || decrypt_with_key(&key, &encrypted))
        .await
        .unwrap_or_else(|e| panic!("异步解密任务失败: {e}"))
        .unwrap_or_else(|e| panic!("异步解密失败: {e}"));
    assert_eq!(decrypted, plaintext);
}
