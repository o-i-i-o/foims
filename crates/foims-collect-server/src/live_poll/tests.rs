use std::time::Duration;

use chrono::{DateTime, Utc};
use foims_snmp::live::LiveSnapshot;
use uuid::Uuid;

use super::agent::{AgentLiveDeviceSnapshot, AgentLiveRegistry, AgentLiveSnapshot};
use super::registry::{LiveDeviceSnapshot, LiveRegistry};
use super::stagger_delay;

fn snapshot(device_id: Uuid) -> LiveDeviceSnapshot {
    LiveDeviceSnapshot {
        device_id,
        device_name: "sw-test".to_string(),
        ip: "192.0.2.1".to_string(),
        snapshot: LiveSnapshot {
            collected_at: Utc::now(),
            brand: "generic".to_string(),
            cpu_usage_pct: None,
            mem_total: None,
            mem_used: None,
            mem_usage_pct: None,
            temperature_c: None,
            sensors: Vec::new(),
            fans_required: false,
            uptime_secs: Some(100),
            monitor_if: None,
            monitor_if_fallback: false,
            ports: Vec::new(),
            rx_bps: None,
            tx_bps: None,
            responded: true,
            partial: false,
        },
    }
}

#[test]
fn 错峰延迟_均布且不超间隔() {
    assert_eq!(stagger_delay(5, 0, 500), Duration::ZERO);
    assert_eq!(stagger_delay(5, 250, 500), Duration::from_millis(2500));
    assert_eq!(stagger_delay(5, 499, 500), Duration::from_millis(4990));
    assert_eq!(stagger_delay(5, 0, 1), Duration::ZERO);
}

#[test]
fn 注册表_写入读取与删除() {
    let registry = LiveRegistry::new();
    let id = Uuid::new_v4();
    assert!(registry.is_empty());
    registry.upsert(snapshot(id));
    assert_eq!(registry.len(), 1);
    let entry = registry.get(id).expect("刚写入的快照应可读");
    assert_eq!(entry.device_name, "sw-test");
    assert_eq!(
        (Utc::now() - entry.snapshot.collected_at)
            .num_seconds()
            .max(0),
        0
    );
    assert_eq!(registry.all().len(), 1);
    registry.remove(id);
    assert!(registry.is_empty());
    assert!(registry.get(id).is_none());
}

/// Agent 注册表按 machine_id 覆盖：同机重注册（新 host_id）不残留旧条目
#[test]
fn agent注册表_同机覆盖且代数推进() {
    let registry = AgentLiveRegistry::new();
    let machine_id = "m-1234567890abcdef";
    let mk = |host_id: Uuid, collected_at: DateTime<Utc>| AgentLiveDeviceSnapshot {
        host_id,
        machine_id: machine_id.to_string(),
        device_name: "web-01".to_string(),
        ip: "192.0.2.20".to_string(),
        os: "Ubuntu".to_string(),
        snapshot: AgentLiveSnapshot {
            collected_at,
            cpu_usage_pct: Some(12.5),
            mem_used: Some(256),
            mem_total: Some(1024),
            mem_usage_pct: Some(25.0),
            disk_usage_pct: Some(50.0),
            temperature_c: Some(48.0),
            uptime_secs: Some(3600),
            rx_bps: None,
            tx_bps: None,
        },
    };
    assert!(registry.is_empty());
    let base = Utc::now();
    let old_host = Uuid::new_v4();
    registry.upsert(mk(old_host, base));
    assert_eq!(registry.len(), 1);
    assert!(registry.revision() >= 1);
    // 删除主机后同机重注册：host_id 更新、条目数不变
    let new_host = Uuid::new_v4();
    registry.upsert(mk(new_host, base + chrono::Duration::seconds(5)));
    assert_eq!(registry.len(), 1);
    let entry = registry.get(machine_id).expect("同键覆盖后应可读");
    assert_eq!(entry.host_id, new_host);
    // 批量帧晚于实时帧到达（采集时刻更旧）：不得回退快照，也不推进代数
    let revision = registry.revision();
    registry.upsert(mk(new_host, base));
    let entry = registry.get(machine_id).expect("旧帧不应删除条目");
    assert_eq!(
        entry.snapshot.collected_at,
        base + chrono::Duration::seconds(5)
    );
    assert_eq!(registry.revision(), revision);
    registry.remove_host(old_host);
    assert_eq!(registry.len(), 1, "不得误删同机重注册后的新 host 快照");
    registry.remove_host(new_host);
    assert!(registry.is_empty());
}
