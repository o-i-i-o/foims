use super::{effective_secret, effective_template_id, validate_snmp_effective};
use uuid::Uuid;

#[test]
fn snmp最终校验_密码缺失或过短拒绝() {
    let result = validate_snmp_effective(Some("v3"), Some("  "), None, None, None, None);
    assert!(result.is_err(), "空白用户名应拒绝");

    let result =
        validate_snmp_effective(Some("v3"), Some("tester"), Some("SHA256"), None, None, None);
    assert!(result.is_err(), "有认证协议但无密码应拒绝");

    let result = validate_snmp_effective(
        Some("v3"),
        Some("tester"),
        Some("SHA256"),
        Some("short"),
        None,
        None,
    );
    assert!(result.is_err(), "少于 8 字节应拒绝");

    let result = validate_snmp_effective(
        Some("v3"),
        Some("tester"),
        Some("SHA256"),
        Some("password123"),
        Some("AES128"),
        Some("password123"),
    );
    assert!(result.is_ok());
}

#[test]
fn effective_secret_三态语义() {
    let unchanged = None;
    assert_eq!(
        effective_secret(&unchanged, Some("oldpass")),
        Some("oldpass")
    );
    let cleared = Some(None);
    assert_eq!(effective_secret(&cleared, Some("oldpass")), None);
    let replaced = Some(Some("newpass".to_string()));
    assert_eq!(
        effective_secret(&replaced, Some("oldpass")),
        Some("newpass")
    );
}

#[test]
fn template_response_prefers_newly_saved_id() {
    let requested = Uuid::new_v4();
    let created = Uuid::new_v4();
    assert_eq!(
        effective_template_id(Some(requested), Some(created)),
        Some(created)
    );
    assert_eq!(
        effective_template_id(Some(requested), None),
        Some(requested)
    );
    assert_eq!(effective_template_id(None, Some(created)), Some(created));
    assert_eq!(effective_template_id(None, None), None);
}
