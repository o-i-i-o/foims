use super::identify as identify_result;
use super::*;

const GENERIC_ID_TEST: &str = "generic";

/// 内置注册表是测试前置条件；配置错误路径由 registry 测试单独断言。
fn identify(
    object_id: Option<&Oid>,
    descr: Option<&str>,
    probe_values: Option<super::ProbeValues<'_>>,
) -> Identity {
    identify_result(object_id, descr, probe_values).unwrap()
}

fn oid(s: &str) -> Oid {
    Oid::parse(s).unwrap()
}

fn vendor_of(descr: &str) -> String {
    identify(None, Some(descr), None).profile.id.clone()
}

#[test]
fn 识别_品牌级规则() {
    assert_eq!(vendor_of("Cisco IOS Software"), "cisco-brand");
    assert_eq!(
        vendor_of("Huawei Versatile Routing Platform"),
        "huawei-brand"
    );
    assert_eq!(vendor_of("H3C Comware Software"), "comware");
    assert_eq!(vendor_of("3Com SuperStack Switch"), "h3c-brand");
    assert_eq!(vendor_of("Juniper Networks Junos"), "juniper");
    assert_eq!(vendor_of("HP ProCurve Switch"), "hp");
    assert_eq!(vendor_of("ProCurve J9021A"), "hp");
    assert_eq!(vendor_of("HPE OfficeConnect"), "hp");
    assert_eq!(vendor_of("ArubaOS-CX Switch"), "aruba");
    assert_eq!(vendor_of("NETGEAR ProSafe GS724T"), "netgear");
    assert_eq!(vendor_of("TP-Link JetStream T2600G"), "tp-link");
    assert_eq!(vendor_of("Linksys LGS318"), "linksys");
    assert_eq!(vendor_of("Ubiquiti UniFi Switch"), "ubiquiti");
    assert_eq!(vendor_of("UBNT EdgeSwitch"), "ubiquiti");
    assert_eq!(vendor_of("MikroTik RouterOS"), "mikrotik");
    assert_eq!(vendor_of("ExtremeXOS Switch"), "extreme");
    assert_eq!(vendor_of("Alcatel-Lucent OS6850"), "alcatel");
    assert_eq!(vendor_of("ZyXEL GS1900"), "zyxel");
    assert_eq!(vendor_of("D-Link DGS-1210"), "d-link");
    assert_eq!(vendor_of("Dlink Smart Switch"), "d-link");
}

#[test]
fn 识别_词边界无子串误命中() {
    // 子串误配回归："ship"/"Sharp" 含 "hp" 子串，词边界匹配后不得命中
    assert_eq!(vendor_of("Friendship Leader 3000"), GENERIC_ID_TEST);
    assert_eq!(vendor_of("Sharp LCD Panel"), GENERIC_ID_TEST);
    assert_eq!(vendor_of("hp 2920 Switch"), "hp");
}

#[test]
fn 识别_前缀通道与深前缀() {
    // 华为云山深前缀 → os 级细分
    let id = identify(Some(&oid("1.3.6.1.4.1.2011.2.23.1")), None, None);
    assert_eq!(id.profile.id, "yunshan");
    assert_eq!(id.profile.group.as_deref(), Some("huawei"));
    // 品牌级 7 弧前缀兜底
    let id = identify(Some(&oid("1.3.6.1.4.1.2011.5.1")), None, None);
    assert_eq!(id.profile.id, "huawei-brand");
    // Cisco 深前缀 OS 级细分
    let id = identify(Some(&oid("1.3.6.1.4.1.9.1.2330.1")), None, None);
    assert_eq!(id.profile.id, "ios");
    // 非细分型号 → 品牌级
    let id = identify(Some(&oid("1.3.6.1.4.1.9.1.716")), None, None);
    assert_eq!(id.profile.id, "cisco-brand");
    // 平台 agent 企业号不作厂商证据
    let id = identify(Some(&oid("1.3.6.1.4.1.8072.3.2.10")), None, None);
    assert_eq!(id.profile.id, "generic");
    assert_eq!(id.platform, None);
    // 同一 profile 内企业根在前、型号前缀在后时仍取最长命中项
    let registry = registry().unwrap();
    let (_, prefix) = prefix_profile(registry, &oid("1.3.6.1.4.1.20916.1.2.3"), None)
        .unwrap_or_else(|| panic!("avtech 前缀应命中"));
    assert_eq!(prefix.len(), 8, "应选择 20916.1 而非企业根 20916");
}

#[test]
fn 识别_futurematrix_自有企业号() {
    // FutureMatrix 使用自有企业号 56813，sysDescr 仍含华为措辞；必须由
    // futurematrix 命中，不能落到 huawei-brand 误用 2011 的 OID。
    let id = identify(
        Some(&oid("1.3.6.1.4.1.56813.2.23.853")),
        Some(
            "S5735-L8P4S-A1\r\nFutureMatrix Versatile Routing Platform Software \r\n \
                 VRP (R) software,Version 5.170 (S5735-L8P4S-A1 V200R024C00SPC500) \r\n \
                 Copyright (C) 2015 by FutureMatrix Co., Ltd.",
        ),
        None,
    );
    assert_eq!(id.profile.id, "futurematrix");
    assert_eq!(id.brand, "FutureMatrix");

    // 采集计划须指向 56813 镜像实体表，而非华为 2011。
    let cpu = id.plan.family(crate::vendor::model::Family::Cpu);
    let crate::vendor::model::CandidateKind::Columns(column) = &cpu.candidates[0].kind else {
        panic!("futurematrix CPU 候选应为值列");
    };
    assert_eq!(
        column.oid.arcs(),
        &[1, 3, 6, 1, 4, 1, 56813, 5, 25, 31, 1, 1, 1, 1, 5]
    );
}

#[test]
fn 识别_双通道冲突描述词胜出() {
    // 企业号 11 + comware → H3C（OEM 语义）
    let id = identify(
        Some(&oid("1.3.6.1.4.1.11.2.3.7")),
        Some("HP Comware Platform Software"),
        None,
    );
    assert_eq!(id.profile.id, "comware");
    // 11 + aruba → aruba
    let id = identify(
        Some(&oid("1.3.6.1.4.1.11.2.3.7")),
        Some("ArubaOS Switch Software"),
        None,
    );
    assert_eq!(id.profile.id, "aruba");
    // 11 + HP → 双证据一致
    let id = identify(
        Some(&oid("1.3.6.1.4.1.11.2.3.7")),
        Some("HP LaserJet"),
        None,
    );
    assert_eq!(id.profile.id, "hp");
}

#[test]
fn 识别_同品牌粗前缀让位于具体描述_深前缀仍优先() {
    // 企业根/型号未知的粗前缀 + ASA 完整描述：不得被 cisco-brand 截胡。
    let id = identify(
        Some(&oid("1.3.6.1.4.1.9.1.716")),
        Some("Cisco Adaptive Security Appliance Software"),
        None,
    );
    assert_eq!(id.profile.id, "asa");
    // 同品牌但 OID 已精确到 IOS-XE 型号：深前缀质量高于纯描述 profile。
    let id = identify(
        Some(&oid("1.3.6.1.4.1.9.1.2683.1")),
        Some("Cisco Adaptive Security Appliance Software"),
        None,
    );
    assert_eq!(id.profile.id, "iosxe");
    // 华为描述中的 VRP 细分同样应越过 huawei-brand。
    let id = identify(
        Some(&oid("1.3.6.1.4.1.2011.5.1")),
        Some("Huawei Versatile Routing Platform Software"),
        None,
    );
    assert_eq!(id.profile.id, "vrp");
}

#[test]
fn 识别_探测通道() {
    // 静态证据全未命中 → 探测裁决（abbups：has "ABB"）
    let values = |probe: &Oid| {
        (probe == &oid("1.3.6.1.4.1.53973.1.1.1.1.1.1.0")).then(|| "ABB UPS agent v1".to_string())
    };
    let id = identify(None, None, Some(&values));
    assert_eq!(id.profile.id, "abbups");
    // 值不命中 → generic
    let miss = |_oid: &Oid| None::<String>;
    let id = identify(None, None, Some(&miss));
    assert_eq!(id.profile.id, "generic");
    // 无探测闭包 → generic（静态识别调用方口径）
    assert_eq!(identify(None, None, None).profile.id, "generic");
}

#[test]
fn 识别_未知设备走generic兜底() {
    let id = identify(None, Some("Some Generic Device"), None);
    assert_eq!(id.profile.id, "generic");
    assert_eq!(id.brand, "generic");
    assert_eq!(id.caps, PlatformCaps::ALL);
}

#[test]
fn 平台识别_linux与caps() {
    let id = identify(
        Some(&oid("1.3.6.1.4.1.8072.3.2.10")),
        Some("Linux web01 5.15.0-91-generic x86_64"),
        None,
    );
    assert_eq!(id.platform, Some("linux"));
    assert_eq!(id.os_version.as_deref(), Some("5.15.0-91-generic"));
    assert!(id.caps.ucd_mem && id.caps.hr_processor);
}

#[test]
fn 平台识别_windows两种格式() {
    let id = identify(
        Some(&oid("1.3.6.1.4.1.311.1.1.3.1")),
        Some("Microsoft Windows Version 10.0 (Build 19045)"),
        None,
    );
    assert_eq!(id.platform, Some("windows"));
    assert_eq!(id.os_version.as_deref(), Some("10.0 (Build 19045)"));
    assert!(!id.caps.ucd_mem && !id.caps.hr_processor && id.caps.hr_storage);
    let id = identify(
        Some(&oid("1.3.6.1.4.1.311.1.1.3.1")),
        Some("Hardware: Intel64 Family 6 Software: Windows Version 6.3 (Build 9600)"),
        None,
    );
    assert_eq!(id.os_version.as_deref(), Some("6.3 (Build 9600)"));
}

#[test]
fn 平台识别_freebsd_net_snmp组合() {
    // 8072 + "FreeBSD"：sysDescr 优先，不得判 linux
    let id = identify(
        Some(&oid("1.3.6.1.4.1.8072.3.2.10")),
        Some("FreeBSD gw.example.com 13.2-RELEASE"),
        None,
    );
    assert_eq!(id.platform, Some("freebsd"));
    assert!(id.caps.ucd_mem && id.caps.lm_sensors && id.caps.hr_storage);
    // bsnmpd（12325）：保守仅 hrStorage
    let id = identify(
        Some(&oid("1.3.6.1.4.1.12325.1.1")),
        Some("FreeBSD gw 13.2-RELEASE"),
        None,
    );
    assert_eq!(id.platform, Some("freebsd"));
    assert!(!id.caps.ucd_mem && id.caps.hr_storage);
}

#[test]
fn 平台识别_识别only平台() {
    let id = identify(None, Some("VMware ESXi 7.0.3 build-20328354"), None);
    assert_eq!(id.platform, Some("esxi"));
    assert_eq!(id.caps, PlatformCaps::ALL);
    let id = identify(None, Some("SunOS srv 5.10 Generic"), None);
    assert_eq!(id.platform, Some("solaris"));
    let id = identify(None, Some("IBM AIX Version 7.2.0.0"), None);
    assert_eq!(id.platform, Some("aix"));
    let id = identify(None, Some("Darwin macbook 22.6.0 Darwin Kernel"), None);
    assert_eq!(id.platform, Some("macos"));
    let id = identify(
        Some(&oid("1.3.6.1.4.1.30155.1.1")),
        Some("OpenBSD gw.example.com 7.4 GENERIC"),
        None,
    );
    assert_eq!(id.platform, Some("openbsd"));
}

#[test]
fn 识别_社区规则与正则通道() {
    let id = identify(Some(&oid("1.3.6.1.4.1.12356.101.1.1000")), None, None);
    assert_eq!(id.profile.id, "fortigate");
    let id = identify(Some(&oid("1.3.6.1.4.1.4881.1.50")), None, None);
    assert_eq!(id.profile.id, "ruijie");
    // sysDescr 正则通道（LibreNMS buffalo ^BUFFALO）
    let id = identify(None, Some("BUFFALO BS-GS2024"), None);
    assert_eq!(id.profile.id, "buffalo");
    // ^ 锚定语义：非行首不命中
    assert_eq!(vendor_of("Wireless BUFFALO router"), GENERIC_ID_TEST);
}

#[test]
fn 识别_usg上报net_snmp企业号() {
    let id = identify(
        Some(&oid("1.3.6.1.4.1.8072.3.2.10")),
        Some("Huawei USG6000V Software"),
        None,
    );
    assert_eq!(id.profile.id, "huawei-brand");
    assert_eq!(id.platform, None, "8072 不能定位平台");
}

#[test]
fn 识别_展示品牌() {
    let id = identify(None, Some("Cisco IOS Software"), None);
    assert_eq!(id.brand, "Cisco");
    let id = identify(None, Some("Fortinet FortiGate-100F v7.4"), None);
    assert_eq!(id.profile.id, "fortigate");
    assert_eq!(id.brand, "Fortinet Fortigate");
}
