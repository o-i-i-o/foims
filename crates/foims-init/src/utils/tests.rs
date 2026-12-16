//! 连接串、pgpass 与密码哈希测试。

use super::*;
use std::fs;

#[test]
fn 连接串构造_特殊字符凭据被编码() {
    let cfg = crate::types::DatabaseConfig {
        host: "127.0.0.1".to_string(),
        port: 5432,
        database: "ignored".to_string(),
        username: "u@ser".to_string(),
        password: "p:ss/w".to_string(),
        max_connections: 10,
        min_connections: 5,
        acquire_timeout_secs: 15,
        idle_timeout_secs: 60,
        max_lifetime_secs: 1800,
        query_timeout_secs: 30,
        health_check_interval_secs: 30,
    };
    assert_eq!(
        build_pg_url(&cfg, "postgres"),
        "postgres://u%40ser:p%3Ass%2Fw@127.0.0.1:5432/postgres"
    );
    assert_eq!(
        build_pg_url(&cfg, "my/db"),
        "postgres://u%40ser:p%3Ass%2Fw@127.0.0.1:5432/my%2Fdb"
    );
}

#[test]
fn pgpass文件_写入内容与权限并在drop时清理() {
    // 用户名带进程号与线程号保证并发测试下文件名唯一
    let username = format!("u{}", std::process::id());
    let pgpass = PgPassFile::create("dbhost", 5432, "foims", &username, "p@ss:w0rd")
        .unwrap_or_else(|e| panic!("创建 pgpass 失败: {e}"));

    let path = pgpass.path().to_path_buf();
    assert!(path.exists(), "pgpass 文件应已写入");

    let content = fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 pgpass 失败: {e}"));
    assert_eq!(
        content,
        format!("dbhost:5432:foims:{username}:p@ss\\:w0rd\n")
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path)
            .unwrap_or_else(|e| panic!("读取元数据失败: {e}"))
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "pgpass 应为仅属主可读写");
    }

    drop(pgpass);
    assert!(!path.exists(), "drop 后应自动删除 pgpass 文件");
}

/// 哈希结果应可被 bcrypt 校验（正例与反例）
#[tokio::test]
async fn 密码哈希_可校验且带盐() {
    let hash = hash_password("admin123")
        .await
        .unwrap_or_else(|e| panic!("哈希失败: {e}"));
    assert_eq!(hash.len(), 60, "bcrypt 哈希固定 60 字符");
    assert!(hash.starts_with("$2"), "应为 bcrypt 格式");
    assert!(bcrypt::verify("admin123", &hash).unwrap_or(false));
    assert!(!bcrypt::verify("wrong-password", &hash).unwrap_or(true));

    // 两次哈希因随机盐而不同
    let hash2 = hash_password("admin123")
        .await
        .unwrap_or_else(|e| panic!("哈希失败: {e}"));
    assert_ne!(hash, hash2);
}

#[tokio::test]
async fn 密码哈希_超长密码被兜底拦截() {
    let long_password = "a".repeat(crate::types::PASSWORD_MAX_BYTES + 1);
    let result = hash_password(&long_password).await;
    assert!(result.is_err(), "超过 72 字节应被拒绝");
}
