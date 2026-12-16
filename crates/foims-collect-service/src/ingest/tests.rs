use chrono::Utc;
use foims_common::report::AgentReport;

use super::parse_frames;
use super::report::{
    MAX_CLOCK_SKEW_SECS, check_text_field, disk_usage_pct, max_temp, mem_usage_pct, pct_in_range,
    validate_collected_at, validate_report,
};

#[test]
fn collected_at_合法时间通过并返回解析值() {
    let now = Utc::now();
    let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let parsed = validate_collected_at(&ts, now).unwrap();
    assert!((parsed - now).num_seconds().abs() <= 1);
}

#[test]
fn collected_at_偏差超五分钟拒绝() {
    let now = Utc::now();
    let future = (now + chrono::Duration::seconds(MAX_CLOCK_SKEW_SECS + 1)).to_rfc3339();
    assert!(
        validate_collected_at(&future, now).is_err(),
        "未来超差应拒绝"
    );
}

#[test]
fn collected_at_历史帧24小时内通过超限拒绝() {
    let now = Utc::now();
    // 断网补报：过去 5 分钟 ~ 24 小时内均应放行
    let past_5min = (now - chrono::Duration::seconds(MAX_CLOCK_SKEW_SECS + 1)).to_rfc3339();
    let past_23h = (now - chrono::Duration::hours(23)).to_rfc3339();
    assert!(
        validate_collected_at(&past_5min, now).is_ok(),
        "过去 5 分钟的历史帧应放行"
    );
    assert!(
        validate_collected_at(&past_23h, now).is_ok(),
        "过去 23 小时的历史帧应放行"
    );
    // 超过 24 小时拒绝
    let past_25h = (now - chrono::Duration::hours(25)).to_rfc3339();
    assert!(
        validate_collected_at(&past_25h, now).is_err(),
        "过去 25 小时应拒绝"
    );
}

#[test]
fn collected_at_格式非法拒绝() {
    assert!(validate_collected_at("not-a-time", Utc::now()).is_err());
    assert!(validate_collected_at("", Utc::now()).is_err());
}

#[test]
fn 请求体解析_批量优先单帧回退() {
    let report = sample_report();
    // 单帧 JSON：回退解析为一帧
    let single = serde_json::to_vec(&report).unwrap();
    let (frames, dropped) = parse_frames(&single).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(dropped, 0);
    assert_eq!(frames[0].machine_id, report.machine_id);

    // 批量 JSON：含 dropped 计数
    let batch = foims_common::report::AgentReportBatch {
        frames: vec![report.clone(), report],
        dropped: 5,
    };
    let batch_json = serde_json::to_vec(&batch).unwrap();
    let (frames, dropped) = parse_frames(&batch_json).unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(dropped, 5);

    // 空批量：解析成功但空序列，由调用方拒绝
    let (frames, dropped) = parse_frames(br#"{"frames": []}"#).unwrap();
    assert!(frames.is_empty());
    assert_eq!(dropped, 0);

    // 非法 JSON：报错
    assert!(parse_frames(br#"{"nope": 1}"#).is_err());
    assert!(parse_frames(b"not-json").is_err());
}

#[test]
fn 使用率范围校验() {
    assert!(pct_in_range(0.0));
    assert!(pct_in_range(100.0));
    assert!(pct_in_range(23.5));
    assert!(!pct_in_range(100.1));
    assert!(!pct_in_range(-0.5));
    assert!(!pct_in_range(f64::NAN));
    assert!(!pct_in_range(f64::INFINITY));
}

#[test]
fn 内存使用率_total为零返回none() {
    assert_eq!(mem_usage_pct(0, 100), None, "total 不可得时应为 None");
    assert_eq!(mem_usage_pct(1000, 250), Some(25.0));
    // used > total（异常上报）钳制为 100
    assert_eq!(mem_usage_pct(1000, 2000), Some(100.0));
}

#[test]
fn 磁盘使用率_取最大值且无有效项为none() {
    assert_eq!(disk_usage_pct(&[]), None, "无磁盘应为 None");
    let mk = |total: u64, used: u64| foims_common::report::ReportDisk {
        device: "sda".to_string(),
        mount: "/".to_string(),
        total,
        used,
        read_iops: 0.0,
        write_iops: 0.0,
        util_pct: 0.0,
    };
    let disks = vec![mk(1000, 100), mk(2000, 1000), mk(0, 500)];
    assert_eq!(
        disk_usage_pct(&disks),
        Some(50.0),
        "取 used/total 最大值且跳过 total=0"
    );
    assert_eq!(disk_usage_pct(&[mk(0, 1)]), None, "全部 total=0 应为 None");
}

#[test]
fn 最高温度_仅取temp类型最大值() {
    let mk = |kind: &str, value: f64| foims_common::report::ReportSensor {
        label: "s".to_string(),
        kind: kind.to_string(),
        value,
    };
    assert_eq!(max_temp(&[]), None);
    assert_eq!(max_temp(&[mk("fan", 1200.0)]), None, "非 temp 不计入");
    assert_eq!(
        max_temp(&[mk("temp", 45.0), mk("temp", 62.5), mk("temp", 51.0)]),
        Some(62.5)
    );
}

#[test]
fn 上报校验_整体非法值拒绝() {
    let mut report = sample_report();
    assert!(validate_report(&report, Utc::now()).is_ok(), "样例应通过");
    report.cpu.usage_pct = 120.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "CPU 越界应拒绝"
    );
    report.cpu.usage_pct = 50.0;
    report.disks[0].util_pct = -1.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "磁盘 util 越界应拒绝"
    );
    report.disks[0].util_pct = 10.0;
    report.hostname = "  ".to_string();
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "空主机名应拒绝"
    );
}

#[test]
fn 上报校验_传感器读数越界拒绝() {
    let mut report = sample_report();
    // 温度业务范围 [-100, 250]：越界（会溢出 max_temp NUMERIC(5,1)）拒绝
    report.sensors[0].kind = "temp".to_string();
    report.sensors[0].value = 10000.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "温度 10000 应拒绝"
    );
    report.sensors[0].value = -150.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "温度 -150 应拒绝"
    );
    // 边界值合法
    report.sensors[0].value = -100.0;
    assert!(
        validate_report(&report, Utc::now()).is_ok(),
        "温度 -100 应通过"
    );
    report.sensors[0].value = 250.0;
    assert!(
        validate_report(&report, Utc::now()).is_ok(),
        "温度 250 应通过"
    );
    // 非温度类型按 NUMERIC(5,1) 极值约束：±9999.9 合法，超出拒绝
    report.sensors[0].kind = "fan".to_string();
    report.sensors[0].value = 1200.0;
    assert!(
        validate_report(&report, Utc::now()).is_ok(),
        "风扇 1200 应通过"
    );
    report.sensors[0].value = 10000.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "非温度 10000 应拒绝"
    );
    report.sensors[0].value = -20000.0;
    assert!(
        validate_report(&report, Utc::now()).is_err(),
        "非温度 -20000 应拒绝"
    );
}

#[test]
fn 上报校验_字段超长拒绝() {
    // 别名收敛元组类型，降内联复杂度
    type OversizeCase<'a> = (&'a str, Box<dyn Fn(&mut AgentReport)>);
    let cases: Vec<OversizeCase> = vec![
        (
            "machine_id",
            Box::new(|r: &mut AgentReport| r.machine_id = "m".repeat(129)),
        ),
        (
            "hostname",
            Box::new(|r: &mut AgentReport| r.hostname = "h".repeat(256)),
        ),
        (
            "os",
            Box::new(|r: &mut AgentReport| r.system.os = "o".repeat(129)),
        ),
        (
            "kernel",
            Box::new(|r: &mut AgentReport| r.system.kernel = "k".repeat(129)),
        ),
        (
            "arch",
            Box::new(|r: &mut AgentReport| r.system.arch = "a".repeat(33)),
        ),
        (
            "agent_version",
            Box::new(|r: &mut AgentReport| r.agent_version = "v".repeat(33)),
        ),
    ];
    for (name, mutate) in cases {
        let mut report = sample_report();
        mutate(&mut report);
        assert!(
            validate_report(&report, Utc::now()).is_err(),
            "{name} 超长应拒绝"
        );
    }
}

#[test]
fn 上报校验_空白trim后通过且返回规范化值() {
    let mut report = sample_report();
    report.machine_id = "  m-1234567890abcdef  ".to_string();
    report.hostname = "\t web-01 \n".to_string();
    report.system.os = " Ubuntu ".to_string();
    report.system.kernel = " 5.15 ".to_string();
    report.system.arch = " x86_64 ".to_string();
    report.agent_version = " 0.1.2 ".to_string();
    let (_, trimmed) = validate_report(&report, Utc::now())
        .unwrap_or_else(|e| panic!("带首尾空白的合法值应通过: {e}"));
    assert_eq!(trimmed.machine_id, "m-1234567890abcdef");
    assert_eq!(trimmed.hostname, "web-01");
    assert_eq!(trimmed.os, "Ubuntu");
    assert_eq!(trimmed.kernel, "5.15");
    assert_eq!(trimmed.arch, "x86_64");
    assert_eq!(trimmed.agent_version, "0.1.2");
}

#[test]
fn 文本字段校验_判空与长度() {
    assert!(
        check_text_field("machine_id", "  ", 128).is_err(),
        "纯空白应判空拒绝"
    );
    assert_eq!(
        check_text_field("machine_id", " m-1 ", 128),
        Ok("m-1".to_string()),
        "trim 后返回规范化值"
    );
    assert!(check_text_field("arch", "a".repeat(33).as_str(), 32).is_err());
    assert!(check_text_field("arch", "a".repeat(32).as_str(), 32).is_ok());
}

/// 最小合法上报样例（与 foims-common report 测试同构）
fn sample_report() -> AgentReport {
    let mut report: AgentReport = serde_json::from_str(
        r#"{
                "machine_id": "m-1234567890abcdef",
                "hostname": "web-01",
                "agent_version": "0.1.2",
                "collected_at": "2026-10-10T12:00:00Z",
                "system": {"os": "Ubuntu", "kernel": "5.15", "arch": "x86_64", "uptime_secs": 100},
                "cpu": {"usage_pct": 12.5, "cores": 4, "load1": 0.1, "load5": 0.1, "load15": 0.1},
                "memory": {"total": 1000, "used": 250, "swap_total": 0, "swap_used": 0},
                "disks": [{"device": "sda", "mount": "/", "total": 1000, "used": 100,
                            "read_iops": 0.0, "write_iops": 0.0, "util_pct": 5.0}],
                "nets": [],
                "sensors": [{"label": "cpu", "kind": "temp", "value": 50.0}],
                "processes": 100
            }"#,
    )
    .unwrap();
    // collected_at 动态取当前时刻：固定时间戳随时钟推移会触发偏差校验
    report.collected_at = Utc::now().to_rfc3339();
    report
}
