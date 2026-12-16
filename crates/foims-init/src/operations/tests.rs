//! 标识符、错误分类与备份失败诊断测试。

use super::*;
use crate::operations::backup_sync::backup_failure;

#[test]
fn 标识符校验_合法名称通过() {
    assert!(validate_identifier("foims").is_ok());
    assert!(validate_identifier("db_2024").is_ok());
    assert!(validate_identifier("A1_b").is_ok());
}

#[test]
fn 标识符校验_空名称返回_empty错误() {
    let Err(m) = validate_identifier("") else {
        panic!("空标识符应被拒绝");
    };
    assert_eq!(m.key(), "server.init.db.identifier_empty");
    // 空名称作为 name 参数透出
    let params = m.params();
    assert_eq!(params.len(), 1);
    assert_eq!((params[0].0.as_str(), params[0].1.as_str()), ("name", ""));
}

#[test]
fn 标识符校验_非法字符返回_invalid错误() {
    for name in ["bad-name", "db;DROP", "name with space", "db.name", "db'x"] {
        let Err(m) = validate_identifier(name) else {
            panic!("标识符 {name} 应被拒绝");
        };
        assert_eq!(
            m.key(),
            "server.init.db.identifier_invalid",
            "标识符: {name}"
        );
        let params = m.params();
        assert_eq!(params[0].1.as_str(), name, "非法名称应作为参数透出");
    }
}

#[test]
fn 标识符引用_普通名称加双引号() {
    assert_eq!(quote_ident("foims"), "\"foims\"");
    assert_eq!(quote_ident(""), "\"\"");
}

#[test]
fn 标识符引用_内部双引号翻倍转义() {
    assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    assert_eq!(quote_ident("\""), "\"\"\"\"");
}

/// 连接错误文本按 PostgreSQL 标准消息样本归类
#[test]
fn 连接错误分类_标准消息样本() {
    // 认证类：密码错误 / 角色不存在 / pg_hba 拒绝
    for text in [
        "error returned from database: password authentication failed for user \"foims\"",
        "FATAL: password authentication failed for user \"foims\"",
        "FATAL: role \"foims\" does not exist",
        "FATAL: no pg_hba.conf entry for host \"127.0.0.1\", user \"foims\", database \"postgres\"",
    ] {
        assert_eq!(
            classify_connect_text(text),
            ConnectFailureKind::AuthRejected,
            "文本: {text}"
        );
    }

    // 库缺失类
    for text in [
        "FATAL: database \"foims\" does not exist",
        "error returned from database: database \"foims_prod\" does not exist",
    ] {
        assert_eq!(
            classify_connect_text(text),
            ConnectFailureKind::DatabaseMissing,
            "文本: {text}"
        );
    }

    // 不可达类：拒绝 / 超时 / DNS / 网络不可达 / 连接重置
    for text in [
        "Connection refused (os error 111)",
        "io error: connection reset by peer",
        "timeout: connection timed out",
        "failed to lookup address information: Name or service not known",
        "Network is unreachable (os error 101)",
        "broken pipe",
    ] {
        assert_eq!(
            classify_connect_text(text),
            ConnectFailureKind::Unreachable,
            "文本: {text}"
        );
    }

    // 未归类
    assert_eq!(
        classify_connect_text("some unexpected failure"),
        ConnectFailureKind::Other
    );

    // 大小写不敏感
    assert_eq!(
        classify_connect_text("FATAL: PASSWORD AUTHENTICATION FAILED"),
        ConnectFailureKind::AuthRejected
    );
}

/// sqlx::Error::Io 经 classify_pg_connect_error 同样正确归类
#[test]
fn 连接错误分类_io错误归类不可达() {
    let io_err = std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "Connection refused (os error 111)",
    );
    assert_eq!(
        classify_pg_connect_error(&sqlx::Error::Io(io_err)),
        ConnectFailureKind::Unreachable
    );
}

#[test]
fn 备份失败诊断_保留主错误并追加清理失败() {
    let cleanup_target = std::env::temp_dir().join(format!(
        "foims-backup-cleanup-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir(&cleanup_target).unwrap_or_else(|e| panic!("创建测试目录失败: {e}"));

    let cleanup_target_text = cleanup_target.to_string_lossy().into_owned();
    let message = backup_failure(&cleanup_target_text, "pg_dump timed out");
    // 先移除测试目录再断言，确保后续断言失败也不会遗留临时目录。
    std::fs::remove_dir(&cleanup_target).unwrap_or_else(|e| panic!("删除测试目录失败: {e}"));

    assert_eq!(message.key(), "server.init.db.backup_failed");
    let error = message
        .params()
        .iter()
        .find(|(name, _)| name == "error")
        .map(|(_, value)| value.as_str())
        .unwrap_or_else(|| panic!("备份错误应包含 error 参数"));
    assert!(error.contains("pg_dump timed out"), "主错误被覆盖: {error}");
    assert!(
        error.contains("failed to remove incomplete backup"),
        "缺少清理失败诊断: {error}"
    );
}

/// 各分类对应固定的回传消息 key
#[test]
fn 连接错误分类_消息key映射() {
    assert_eq!(
        ConnectFailureKind::Unreachable.message_key(),
        "server.init.db.test.unreachable"
    );
    assert_eq!(
        ConnectFailureKind::AuthRejected.message_key(),
        "server.init.db.test.auth_failed"
    );
    assert_eq!(
        ConnectFailureKind::DatabaseMissing.message_key(),
        "server.init.db.test.database_missing"
    );
    assert_eq!(
        ConnectFailureKind::Other.message_key(),
        "server.init.db.test.failed"
    );
}

/// CREATE DATABASE 失败文本按标准消息样本归类
#[test]
fn 建库错误分类_标准消息样本() {
    let io_err = std::io::Error::other("ERROR: permission denied to create database");
    assert_eq!(
        classify_create_db_error(&sqlx::Error::Io(io_err)),
        CreateDbFailureKind::NoPrivilege
    );

    let io_err = std::io::Error::other("ERROR: database \"foims\" already exists");
    assert_eq!(
        classify_create_db_error(&sqlx::Error::Io(io_err)),
        CreateDbFailureKind::AlreadyExists
    );

    let io_err = std::io::Error::other("ERROR: source database is being accessed");
    assert_eq!(
        classify_create_db_error(&sqlx::Error::Io(io_err)),
        CreateDbFailureKind::Other
    );

    assert_eq!(
        CreateDbFailureKind::NoPrivilege.message_key(),
        "server.init.db.test.no_privilege"
    );
    assert_eq!(
        CreateDbFailureKind::AlreadyExists.message_key(),
        "server.init.db.create_exists"
    );
    assert_eq!(
        CreateDbFailureKind::Other.message_key(),
        "server.init.db.create_failed"
    );
}
