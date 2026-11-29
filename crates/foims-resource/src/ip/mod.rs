//! IP 地址资源：明细检索与设备绑定、网段可用地址与自动分配、SNMP MAC
//! 拉取与判活、批量录入，供前端 IP 台账与设备纳管使用。
//!
//! 子模块按职责划分：
//! - [`list`]：IP 明细列表过滤与设备视角查询；
//! - [`assign`]：单条新增与自动分配；
//! - [`available`]：网段可用地址枚举与可用列表接口；
//! - [`mac_sync`]：交换机 SNMP ARP 观测同步、判活与陈旧翻转；
//! - [`ip_change`]：IP 移动检测与通知下发；
//! - [`pull`]：拉取入口与默认拉取配置；
//! - [`batch`]：批量新增。

pub mod assign;
pub mod available;
pub mod batch;
pub mod ip_change;
pub mod list;
pub mod mac_sync;
pub mod pull;

pub use assign::*;
pub use available::*;
pub use batch::*;
pub use list::*;
pub use mac_sync::*;
pub use pull::*;

// IP 版本推导（interface_ips.ip_version 4/6）真身定义在 foims-common::net，
// 与导入导出的行级校验共用同一口径
pub use foims_common::net::detect_ip_version;

#[cfg(test)]
mod tests {
    use super::detect_ip_version;
    use foims_common::AppError;

    #[test]
    fn test_detect_ip_version_ipv4_valid() {
        for ip in [
            "192.168.1.1",
            "10.0.0.1",
            "172.16.254.254",
            "0.0.0.0",
            "255.255.255.255",
        ] {
            let version =
                detect_ip_version(ip).unwrap_or_else(|e| panic!("合法 IPv4 {ip} 应识别成功: {e}"));
            assert_eq!(version, 4, "IPv4 地址应返回版本 4: {ip}");
        }
    }

    #[test]
    fn test_detect_ip_version_ipv6_valid() {
        for ip in [
            "::1",
            "2001:db8::1",
            "fe80::1",
            "::",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            let version =
                detect_ip_version(ip).unwrap_or_else(|e| panic!("合法 IPv6 {ip} 应识别成功: {e}"));
            assert_eq!(version, 6, "IPv6 地址应返回版本 6: {ip}");
        }
    }

    #[test]
    fn test_detect_ip_version_ipv4_mapped_ipv6_is_v6() {
        let version = detect_ip_version("::ffff:192.168.1.1")
            .unwrap_or_else(|e| panic!("映射地址应识别成功: {e}"));
        assert_eq!(version, 6);
    }

    #[test]
    fn test_detect_ip_version_invalid_inputs() {
        for invalid in [
            "",               // 空串
            "abc",            // 非数字
            "192.168.1",      // IPv4 缺段
            "1.2.3.4.5",      // IPv4 多段
            "300.1.1.1",      // 超出 0-255
            "192.168.1.1/24", // 带掩码后缀不被接受
            "2001:db8:",      // IPv6 截断
            "::gg::",         // 非法十六进制
            "192.168.1.1 ",   // 带空白
        ] {
            let result = detect_ip_version(invalid);
            let err = result
                .err()
                .unwrap_or_else(|| panic!("非法输入 {invalid:?} 应被拒绝"));
            assert!(
                matches!(err, AppError::Validation(_)),
                "应返回 Validation 错误，实际: {err}"
            );
        }
    }
}
