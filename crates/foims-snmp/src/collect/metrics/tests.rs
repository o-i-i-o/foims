use super::events::{SYSUPTIME_WRAP_SECS, detect_link_flips, detect_reboot};
use super::report::{SnmpReportBase, build_report_json};
use super::summary::{disk_usage_pct, max_temp, mem_usage_pct};
use super::system::{hr_system_date_offset_secs, parse_linux_sysdescr};
use super::types::*;
use crate::collect::resource::cpu::CpuCounters;
use crate::collect::topology::traffic::NetRate;
use chrono::Utc;
use std::collections::BTreeMap;

use super::*;

#[test]
fn hr_system_date_偏差解析() {
    use chrono::TimeZone;
    // 2026-12-10 12:00:00 +08:00（11 字节带时区），服务器同时刻 UTC → 偏差 0
    let server = chrono::Utc.with_ymd_and_hms(2026, 12, 10, 4, 0, 0).unwrap();
    let bytes: [u8; 11] = [0x07, 0xEA, 12, 10, 12, 0, 0, b'+', 8, 0, 0];
    assert_eq!(hr_system_date_offset_secs(&bytes, server), Some(0));
    // 设备慢 5 分钟 → 偏差 -300s
    let slow: [u8; 11] = [0x07, 0xEA, 12, 10, 11, 55, 0, b'+', 8, 0, 0];
    assert_eq!(hr_system_date_offset_secs(&slow, server), Some(-300));
    // 8 字节无时区视为 UTC
    let no_tz: [u8; 8] = [0x07, 0xEA, 12, 10, 4, 0, 0, 0];
    assert_eq!(hr_system_date_offset_secs(&no_tz, server), Some(0));
    // 非法输入：长度越界 / 月份 0 / 时区方向未知
    assert_eq!(hr_system_date_offset_secs(&bytes[..7], server), None);
    let bad_month: [u8; 8] = [0x07, 0xEA, 0, 10, 4, 0, 0, 0];
    assert_eq!(hr_system_date_offset_secs(&bad_month, server), None);
    let bad_tz: [u8; 11] = [0x07, 0xEA, 12, 10, 12, 0, 0, b'x', 8, 0, 0];
    assert_eq!(hr_system_date_offset_secs(&bad_tz, server), None);
}

#[test]
fn 使用率聚合_内存磁盘温度() {
    assert_eq!(mem_usage_pct(None), None);
    assert_eq!(mem_usage_pct(Some((0, 100))), None, "total=0 应为 None");
    assert_eq!(mem_usage_pct(Some((1000, 250))), Some(25.0));
    assert_eq!(mem_usage_pct(Some((1000, 2000))), Some(100.0), "越界钳制");
    let disks = vec![
        DiskRow {
            name: "a".into(),
            total: 1000,
            used: 100,
            read_iops: None,
            write_iops: None,
        },
        DiskRow {
            name: "b".into(),
            total: 2000,
            used: 1000,
            read_iops: None,
            write_iops: None,
        },
        DiskRow {
            name: "c".into(),
            total: 0,
            used: 500,
            read_iops: None,
            write_iops: None,
        },
    ];
    assert_eq!(disk_usage_pct(&disks), Some(50.0));
    assert_eq!(disk_usage_pct(&[]), None);
    let sensors = vec![
        SensorRow {
            label: "a".into(),
            kind: "temp".into(),
            value: 45.0,
            unit: "℃",
        },
        SensorRow {
            label: "b".into(),
            kind: "temp".into(),
            value: 62.5,
            unit: "℃",
        },
        // 非温度类型不参与 max_temp 温度口径
        SensorRow {
            label: "c".into(),
            kind: "voltage".into(),
            value: 120.0,
            unit: "V",
        },
    ];
    assert_eq!(max_temp(&sensors), Some(62.5));
    assert_eq!(max_temp(&[]), None);
}

#[test]
fn 状态反序列化_完整解析与缺字段丢弃() {
    let full = r#"{"ts":1000,"cpu":{"values":[10,null,null,8,null,null]},"ifaces":{"eth0":{"in_octets":1,"out_octets":2}},"if_status":{},"if_admin":{},"last_boot_uptime":null,"last_poll_ts":null}"#;
    let state: SnmpState = serde_json::from_str(full).unwrap_or_default();
    assert_eq!(state.ts, 1000);
    assert_eq!(
        state.cpu,
        Some(CpuCounters {
            values: [Some(10), None, None, Some(8), None, None]
        })
    );
    assert_eq!(state.ifaces.get("eth0").map(|c| c.in_octets), Some(1));
    // 字段缺失即视为无效状态，不再按 default 降级
    assert!(serde_json::from_str::<SnmpState>(r#"{"ts":1000}"#).is_err());
    assert!(serde_json::from_str::<SnmpState>("{}").is_err());
}

#[test]
fn 上报json合成_与agent同形且含状态() {
    let snap = SnmpSnapshot {
        cpu_usage_pct: Some(12.5),
        cores: Some(8),
        load: (Some(0.5), Some(0.4), Some(0.3)),
        mem_total: Some(1000),
        mem_used: Some(250),
        mem_usage_pct: None,
        swap_total: None,
        swap_used: None,
        disks: vec![DiskRow {
            name: "/".into(),
            total: 1000,
            used: 100,
            read_iops: None,
            write_iops: None,
        }],
        sensors: vec![SensorRow {
            label: "coretemp".into(),
            kind: "temp".into(),
            value: 54.0,
            unit: "℃",
        }],
        nets: vec![NetRate {
            iface: "eth0".into(),
            rx_bps: None,
            tx_bps: Some(8000.0),
            status: Some("up".into()),
            err_in_delta: Some(3),
            ..Default::default()
        }],
        state: SnmpState {
            ts: 1728,
            cpu: Some(CpuCounters {
                values: [Some(10), None, None, Some(8), None, None],
            }),
            ifaces: BTreeMap::new(),
            ..Default::default()
        },
    };
    let now = Utc::now();
    let base = SnmpReportBase {
        machine_id: "snmp:1",
        hostname: "dev-01",
        os: Some("Linux dev 5.9"),
        kernel: Some("5.9.0"),
        arch: Some("x86_64"),
        uptime_secs: Some(3600),
    };
    let report = build_report_json(&base, &snap, now);
    // 前端渲染依赖键存在
    assert_eq!(report["machine_id"], "snmp:1");
    assert_eq!(report["hostname"], "dev-01");
    assert_eq!(report["system"]["os"], "Linux dev 5.9");
    assert_eq!(report["system"]["kernel"], "5.9.0");
    assert_eq!(report["system"]["arch"], "x86_64");
    assert_eq!(report["cpu"]["usage_pct"], 12.5);
    assert_eq!(report["cpu"]["cores"], 8);
    assert_eq!(report["memory"]["used"], 250);
    assert_eq!(report["disks"][0]["total"], 1000);
    assert!(report["disks"][0]["util_pct"].is_null());
    assert_eq!(report["nets"][0]["tx_bps"], 8000.0);
    assert_eq!(report["nets"][0]["status"], "up");
    assert_eq!(report["nets"][0]["errors"]["in"], 3);
    assert_eq!(report["sensors"][0]["kind"], "temp");
    assert_eq!(report["sensors"][0]["value"], 54.0);
    assert_eq!(report["_snmp_state"]["cpu"]["values"][0], 10);
    assert!(report["collected_at"].is_string());
}

fn state_with_status(pairs: &[(&str, i32)]) -> SnmpState {
    let mut s = SnmpState::default();
    for (k, v) in pairs {
        s.if_status.insert((*k).to_string(), *v);
    }
    s
}

#[test]
fn 链路翻动_基线不发事件与方向区分() {
    let prev = SnmpState::default();
    let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
    let admin: BTreeMap<String, i32> = BTreeMap::new();
    assert!(detect_link_flips(&prev, &cur, &admin).is_empty());

    // 上一轮 up(1)，本轮 down(2) 且 admin up(1)
    let prev = state_with_status(&[("ge0/1", 1)]);
    let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
    let admin: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
    let events = detect_link_flips(&prev, &cur, &admin);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, "link_flip");
    assert_eq!(events[0].severity, "critical");
    assert_eq!(events[0].detail["direction"], "down");
    assert_eq!(events[0].detail["admin_down"], false);

    let prev = state_with_status(&[("ge0/1", 2)]);
    let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
    let events = detect_link_flips(&prev, &cur, &BTreeMap::new());
    assert_eq!(events[0].severity, "info");
    assert_eq!(events[0].detail["direction"], "up");
}

#[test]
fn 链路翻动_admin_down降噪为info() {
    // oper down(2) 且 admin down(2)
    let prev = state_with_status(&[("ge0/1", 1)]);
    let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
    let admin: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
    let events = detect_link_flips(&prev, &cur, &admin);
    assert_eq!(events[0].severity, "info");
    assert_eq!(events[0].detail["admin_down"], true);
}

#[test]
fn 重启检测_回退与边界() {
    assert!(detect_reboot(None, Some(100), 300).is_none());
    assert!(detect_reboot(Some(1000), None, 300).is_none());
    assert!(detect_reboot(Some(1000), Some(1300), 300).is_none());
    // 上一轮 uptime 200s 未过 REBOOT_MIN_PREV_UPTIME_SECS 门槛
    assert!(detect_reboot(Some(200), Some(50), 300).is_none());
    // 回退：上轮 3600s、本轮 60s、间隔 300s → 停机 = 300-60 = 240s
    let ev = detect_reboot(Some(3600), Some(60), 300).unwrap_or_else(|| panic!("应检出重启"));
    assert_eq!(ev.event_type, "device_reboot");
    assert_eq!(ev.detail["downtime_secs"], 240);
    let ev = detect_reboot(Some(3600), Some(300), 100).unwrap_or_else(|| panic!("应检出重启"));
    assert_eq!(ev.detail["downtime_secs"], 0);
    // 32 位 TimeTicks 回绕：上轮接近 497 天上限、本轮回到小值 → 非重启
    assert!(detect_reboot(Some(SYSUPTIME_WRAP_SECS - 10), Some(60), 300).is_none());
}

#[test]
fn linux_sysdescr解析_主机命中与设备不命中() {
    let (kernel, arch) = parse_linux_sysdescr(
            "Linux oi-io-Precision-3551 7.3.0-10-generic #10-Ubuntu SMP PREEMPT_DYNAMIC Thu Oct 22 07:35:54 UTC 2026 x86_64",
        )
        .unwrap_or_else(|| panic!("uname 风格描述串应解析"));
    assert_eq!(kernel, "7.3.0-10-generic");
    assert_eq!(arch, "x86_64");
    assert_eq!(
        parse_linux_sysdescr("Linux dev 5.9"),
        None,
        "段数不足不解析"
    );
    // 网络设备/Windows 描述串不识别
    assert!(parse_linux_sysdescr("Cisco IOS Software, Version 15.2").is_none());
    assert!(parse_linux_sysdescr("Microsoft Windows Version 10.0 Build 17763").is_none());
    assert!(parse_linux_sysdescr("").is_none());
}
