use super::*;

#[test]
fn stem校验_合法基础名通过() {
    assert!(validate_stem("create_1761234567_cert").is_ok());
    assert!(validate_stem("aB9-_x").is_ok());
}

#[test]
fn stem校验_空名与路径穿越拒绝() {
    assert!(validate_stem("").is_err());
    assert!(validate_stem("..").is_err());
    assert!(validate_stem("a/b").is_err());
    assert!(validate_stem("a\\b").is_err());
}

#[test]
fn stem校验_含点号与非法字符拒绝() {
    assert!(validate_stem("a.b").is_err(), "stem 不得含点号");
    assert!(validate_stem("café").is_err(), "非 ASCII 字符");
    assert!(validate_stem("a b").is_err(), "空格");
}

/// 构造单线程 tokio 运行时（本 crate 的 tokio 未启用 macros 特性，
/// 无法使用 #[tokio::test]）
fn with_runtime<F: std::future::Future>(fut: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("构造测试运行时失败: {e}"));
    rt.block_on(fut)
}

/// 删除前的 stem 校验优先于文件系统访问
#[test]
fn 删除证书_非法stem返回校验错误() {
    let err = with_runtime(delete_certificate(CertKind::Imported, "bad.stem"))
        .err()
        .unwrap_or_else(|| panic!("含点号的 stem 应被拒绝"));
    assert!(matches!(err, CertManagerError::Validation(_)));
}

/// agent 系统物料禁止删除（守卫先于文件系统访问）
#[test]
fn 删除证书_系统物料被拒绝() {
    let err = with_runtime(delete_certificate(CertKind::Generated, "agent_cert"))
        .err()
        .unwrap_or_else(|| panic!("系统物料应被拒绝删除"));
    match err {
        CertManagerError::Validation(m) => {
            assert_eq!(m.key(), "server.certificate.delete_system_managed")
        }
        other => panic!("应为校验错误，实际 {other}"),
    }
}

/// 不存在的 stem（时间戳保证唯一）在两个目录均不存在时报未找到
#[test]
fn 删除证书_不存在的stem返回未找到() {
    let stem = format!("no_such_{}", uuid_like_stem());
    let dir = std::env::temp_dir().join(format!("foims-delete-missing-{}", uuid_like_stem()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("建临时目录失败: {e}"));
    let err = with_runtime(delete_certificate_from_dir(&dir, &stem))
        .err()
        .unwrap_or_else(|| panic!("不存在的 stem 应报未找到"));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(err, CertManagerError::NotFound(_)));
}

/// 生成不依赖 uuid crate 的唯一 stem（时间戳 + 计数）
fn uuid_like_stem() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    )
}
