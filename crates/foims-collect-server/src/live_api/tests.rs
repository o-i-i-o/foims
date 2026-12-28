use super::{
    MAX_WATCH_DEVICES, agent_summary_row, device_detail, ipmi_summary_row, parse_device_ids,
    summary_row, summary_rows,
};
use crate::live_poll::{
    AgentLiveDeviceSnapshot, AgentLiveRegistry, AgentLiveSnapshot, IpmiLiveDeviceSnapshot,
    IpmiLiveRegistry, LiveDeviceSnapshot, LiveRegistry,
};
use chrono::Utc;
use foims_ipmi::IpmiLiveSnapshot;
use foims_snmp::live::{LivePortSnapshot, LiveSensorSnapshot, LiveSnapshot};
use std::collections::HashSet;
use uuid::Uuid;

fn sample_snapshot(name: &str) -> LiveDeviceSnapshot {
    LiveDeviceSnapshot {
        device_id: Uuid::new_v4(),
        device_name: name.to_string(),
        ip: "192.0.2.10".to_string(),
        snapshot: LiveSnapshot {
            collected_at: Utc::now(),
            brand: "cisco".to_string(),
            cpu_usage_pct: Some(12.5),
            mem_total: Some(1024),
            mem_used: Some(256),
            mem_usage_pct: Some(25.0),
            temperature_c: Some(41.0),
            sensors: Vec::new(),
            fans_required: false,
            uptime_secs: Some(3600),
            monitor_if: Some("Gi0/1".to_string()),
            monitor_if_fallback: false,
            ports: vec![
                LivePortSnapshot {
                    if_index: 1,
                    name: "Gi0/1".to_string(),
                    speed_bps: Some(1_000_000_000),
                    admin_up: Some(true),
                    oper_up: Some(true),
                    rx_bps: Some(1000.0),
                    tx_bps: Some(2000.0),
                },
                LivePortSnapshot {
                    if_index: 2,
                    name: "Gi0/2".to_string(),
                    speed_bps: None,
                    admin_up: Some(true),
                    oper_up: Some(false),
                    rx_bps: None,
                    tx_bps: None,
                },
            ],
            rx_bps: Some(1000.0),
            tx_bps: Some(2000.0),
            responded: true,
            partial: false,
        },
    }
}

fn sample_ipmi_snapshot(name: &str) -> IpmiLiveDeviceSnapshot {
    IpmiLiveDeviceSnapshot {
        device_id: Uuid::new_v4(),
        device_name: name.to_string(),
        ip: "198.51.100.9".to_string(),
        snapshot: IpmiLiveSnapshot {
            collected_at: Utc::now(),
            responded: true,
            max_temp: Some(55.0),
            fans: Vec::new(),
            volts: Vec::new(),
            power_on: true,
            vendor: "IPMI BMC".to_string(),
        },
    }
}

fn sample_agent_snapshot(name: &str) -> AgentLiveDeviceSnapshot {
    AgentLiveDeviceSnapshot {
        host_id: Uuid::new_v4(),
        machine_id: "m-1234567890abcdef".to_string(),
        device_name: name.to_string(),
        ip: "203.0.113.7".to_string(),
        os: "Ubuntu".to_string(),
        snapshot: AgentLiveSnapshot {
            collected_at: Utc::now(),
            cpu_usage_pct: Some(30.0),
            mem_used: Some(512),
            mem_total: Some(2048),
            mem_usage_pct: Some(25.0),
            disk_usage_pct: Some(62.5),
            temperature_c: Some(47.5),
            uptime_secs: Some(7200),
            rx_bps: Some(300.0),
            tx_bps: Some(400.0),
        },
    }
}

#[test]
fn 摘要_统计端口与厂商() {
    let row = summary_row(&sample_snapshot("sw-1"));
    assert_eq!(row.source, "snmp");
    assert_eq!(row.device_name, "sw-1");
    assert_eq!(row.vendor, "cisco");
    assert_eq!(row.ports_total, Some(2));
    assert_eq!(row.ports_up, Some(1));
    assert_eq!(row.cpu_usage_pct, Some(12.5));
    // RFC 3339 秒精度 + Z 后缀
    assert!(row.collected_at.ends_with('Z'));
}

#[test]
fn 摘要_风扇取自有扇传感器() {
    let mut device = sample_snapshot("sw-fan");
    device.snapshot.fans_required = true;
    device.snapshot.sensors = vec![
        LiveSensorSnapshot {
            name: "FAN1".to_string(),
            kind: "fan".to_string(),
            value: 4200.0,
            unit: "rpm".to_string(),
        },
        LiveSensorSnapshot {
            name: "V1".to_string(),
            kind: "voltage".to_string(),
            value: 12.0,
            unit: "V".to_string(),
        },
    ];
    let row = summary_row(&device);
    assert_eq!(row.fans.len(), 1);
    assert_eq!(row.fans[0].name, "FAN1");
    assert_eq!(row.fans[0].unit, "rpm");
    assert_eq!(row.fans[0].value, 4200.0);
    assert!(row.fans_required);
}

#[test]
fn 摘要_未采端口状态时up数未知() {
    // 基线/列表/仪表盘档不下发 admin/oper，快照端口状态全为 None
    let mut device = sample_snapshot("sw-2");
    for port in &mut device.snapshot.ports {
        port.admin_up = None;
        port.oper_up = None;
    }
    let row = summary_row(&device);
    assert_eq!(row.ports_up, None);
    // 总数来自 profile，与是否采样状态无关
    assert_eq!(row.ports_total, Some(2));
}

#[test]
fn 摘要_按设备集合裁剪() {
    let live = LiveRegistry::new();
    let ipmi = IpmiLiveRegistry::new();
    let agent = AgentLiveRegistry::new();
    let snmp_a = sample_snapshot("sw-a");
    let snmp_b = sample_snapshot("sw-b");
    let id_a = snmp_a.device_id;
    live.upsert(snmp_a);
    live.upsert(snmp_b);
    ipmi.upsert(sample_ipmi_snapshot("bmc-1"));
    agent.upsert(sample_agent_snapshot("host-1"));

    let all = summary_rows(&live, &ipmi, &agent, None);
    assert_eq!(all.len(), 4);

    let keep = HashSet::from([id_a]);
    let filtered = summary_rows(&live, &ipmi, &agent, Some(&keep));
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].device_id, id_a);
}

#[test]
fn 设备观察列表_忽略非法项并限量() {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let raw = format!("{a}, bad ,{b},");
    assert_eq!(parse_device_ids(Some(&raw)), vec![a, b]);

    let many = (0..MAX_WATCH_DEVICES + 5)
        .map(|n| Uuid::from_u128(n as u128).to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(parse_device_ids(Some(&many)).len(), MAX_WATCH_DEVICES);
    assert!(parse_device_ids(None).is_empty());
}

#[test]
fn ipmi摘要_无资源列仅温度电源() {
    let row = ipmi_summary_row(&sample_ipmi_snapshot("bmc-1"));
    assert_eq!(row.source, "ipmi");
    assert_eq!(row.temperature_c, Some(55.0));
    assert_eq!(row.power_on, Some(true));
    // IPMI 无 CPU/内存/端口语义
    assert_eq!(row.cpu_usage_pct, None);
    assert_eq!(row.ports_total, None);
}

#[test]
fn agent摘要_资源与磁盘读数带主机id() {
    let host = sample_agent_snapshot("web-01");
    let row = agent_summary_row(&host);
    assert_eq!(row.source, "agent");
    assert_eq!(row.vendor, "Ubuntu");
    // device_id 为 monitored_hosts.id，供主机列表按行 id 匹配
    assert_eq!(row.device_id, host.host_id);
    assert_eq!(row.cpu_usage_pct, Some(30.0));
    assert_eq!(row.disk_usage_pct, Some(62.5));
    assert_eq!(row.temperature_c, Some(47.5));
    assert_eq!(row.rx_bps, Some(300.0));
    // Agent 无端口/电源语义
    assert_eq!(row.ports_total, None);
    assert_eq!(row.power_on, None);
}

#[test]
fn 摘要列表_合并三来源并按设备名排序() {
    let registry = LiveRegistry::new();
    registry.upsert(sample_snapshot("sw-b"));
    registry.upsert(sample_snapshot("sw-a"));
    let ipmi = IpmiLiveRegistry::new();
    ipmi.upsert(sample_ipmi_snapshot("bmc-m"));
    let agent = AgentLiveRegistry::new();
    agent.upsert(sample_agent_snapshot("web-01"));
    let names: Vec<String> = summary_rows(&registry, &ipmi, &agent, None)
        .into_iter()
        .map(|row| row.device_name)
        .collect();
    assert_eq!(names, vec!["bmc-m", "sw-a", "sw-b", "web-01"]);
}

#[test]
fn 设备明细_携带端口列表() {
    let detail = device_detail(&sample_snapshot("sw-1"));
    assert_eq!(detail.summary.ports_total, Some(2));
    assert_eq!(detail.ports.len(), 2);
    assert_eq!(detail.ports[0].if_index, 1);
    assert_eq!(detail.ports[0].oper_up, Some(true));
    assert_eq!(detail.ports[1].oper_up, Some(false));
}
