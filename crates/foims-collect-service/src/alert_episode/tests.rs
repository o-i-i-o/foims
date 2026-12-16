//! episode 状态机与文案构造的单元测试。

use chrono::{DateTime, TimeZone, Utc};
use uuid::Uuid;

use crate::alerts;
use crate::alerts::AlertThresholds;

use super::model::{EpisodeRow, SweepHost, alert_content, split_ids};
use super::state::{Level, level_of, recover_level};
use super::*;

fn at(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + secs, 0)
        .single()
        .expect("测试时刻构造失败")
}

fn windows(for_secs: u64, quiet_secs: u64, cooldown_secs: u64, hysteresis_pct: u8) -> AlertWindows {
    AlertWindows {
        for_secs,
        quiet_secs,
        cooldown_secs,
        hysteresis_pct,
    }
}

fn episode(now: DateTime<Utc>) -> Episode {
    Episode::pristine(Uuid::new_v4(), alerts::METRIC_CPU, 80, now)
}

#[test]
fn 无告警记录时回落读数不产生状态() {
    let now = at(0);
    let mut ep = episode(now);
    let effects = ep.step(Some(10.0), 80, &windows(15, 300, 600, 5), now);
    assert!(effects.delete, "未开过告警的 Pending 直接消散");
    assert!(ep.is_placeholder(), "从未超标的空壳不留痕");

    let mut ep = episode(now);
    assert!(ep.step(None, 80, &windows(15, 300, 600, 5), now).is_none());
    assert!(ep.is_placeholder());
}

#[test]
fn 持续时长未满保持待决_到点开告警() {
    let w = windows(15, 300, 600, 5);
    let mut ep = episode(at(0));
    let first = ep.step(Some(90.0), 80, &w, at(0));
    assert_eq!(ep.status, EpisodeStatus::Pending);
    assert!(!first.notify_open, "首帧未满 for_secs");
    assert_eq!(ep.exceed_count, 1);

    let second = ep.step(Some(91.0), 80, &w, at(10));
    assert!(!second.notify_open);
    let third = ep.step(Some(92.0), 80, &w, at(15));
    assert!(third.notify_open, "满 15 秒开告警");
    assert_eq!(ep.status, EpisodeStatus::Active);
    assert_eq!(ep.opened_at, Some(at(15)));
    assert!(ep.last_notified_at.is_none(), "发送时刻由运行时回填");
}

#[test]
fn 迟滞带内保持告警不复位() {
    let w = windows(0, 300, 600, 10);
    let mut ep = episode(at(0));
    assert!(ep.step(Some(90.0), 80, &w, at(0)).notify_open);
    // 复位水位 = 80 * 0.9 = 72：75 落在带内，既不累计也不复位
    let band = ep.step(Some(75.0), 80, &w, at(5));
    assert!(band.is_none(), "带内无副作用");
    assert_eq!(ep.status, EpisodeStatus::Active);
    // 跌破 72 才算恢复
    let resolved = ep.step(Some(71.0), 80, &w, at(10));
    assert!(resolved.notify_resolved);
    assert_eq!(ep.status, EpisodeStatus::Resolved);
}

#[test]
fn 静默窗口内累计_窗口外重发() {
    let w = windows(0, 300, 600, 0);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    ep.last_notified_at = Some(at(0));
    ep.notify_ids.push(Uuid::new_v4());

    let refresh = ep.step(Some(95.0), 80, &w, at(200));
    assert!(refresh.refresh, "窗口内只累计");
    assert_eq!(ep.exceed_count, 2);

    let renotify = ep.step(Some(96.0), 80, &w, at(301));
    assert!(renotify.renotify, "窗口外重发一条");
}

#[test]
fn 秒级采样下文案刷新按窗口节流() {
    let w = windows(0, 300, 600, 0);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    ep.last_notified_at = Some(at(0));
    ep.notify_ids.push(Uuid::new_v4());

    assert!(ep.step(Some(91.0), 80, &w, at(1)).refresh, "首轮立即刷新");
    // 1s 采样的后续读数只累计计数，不再逐秒 UPDATE 通知内容
    let throttled = ep.step(Some(92.0), 80, &w, at(2));
    assert!(throttled.is_none(), "节流窗口内不重复刷新");
    assert_eq!(ep.exceed_count, 3, "计数仍逐次累计");
    assert!(
        ep.step(Some(93.0), 80, &w, at(61)).refresh,
        "节流到期后恢复刷新"
    );
}

#[test]
fn 通知行缺失时按重发处理() {
    let w = windows(0, 300, 600, 0);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    ep.last_notified_at = Some(at(0));
    // 上次发送失败：有通知时刻但没有行 ID，窗口内也应重试
    let effects = ep.step(Some(93.0), 80, &w, at(5));
    assert!(effects.renotify);
}

#[test]
fn 恢复通知失败后持续重试_成功后停止() {
    let w = windows(0, 300, 600, 0);
    let mut ep = episode(at(0));
    assert!(ep.step(Some(90.0), 80, &w, at(0)).notify_open);

    let first = ep.step(Some(70.0), 80, &w, at(10));
    assert!(first.notify_resolved);
    assert!(ep.resolved_notify_pending, "发送成功前必须保持待重试");

    // 模拟首轮发送失败：状态已 Resolved，下一轮有效低位读数仍应重试。
    let retry = ep.step(Some(70.0), 80, &w, at(20));
    assert!(retry.notify_resolved);
    assert_eq!(ep.status, EpisodeStatus::Resolved);

    // 缺读数也不能吞掉已确认恢复的通知补偿。
    let retry_without_value = ep.step(None, 80, &w, at(30));
    assert!(retry_without_value.notify_resolved);

    // 仅运行时发送成功后清除；之后低位扫描不再产生通知副作用。
    ep.resolved_notify_pending = false;
    let done = ep.step(Some(70.0), 80, &w, at(40));
    assert!(!done.notify_resolved);

    // pending 未成功前即使再次超标也先补发恢复，不丢弃待成功的通知。
    ep.resolved_notify_pending = true;
    let over_while_pending = ep.step(Some(90.0), 80, &w, at(50));
    assert!(over_while_pending.notify_resolved);
    assert_eq!(ep.status, EpisodeStatus::Resolved);
    ep.resolved_notify_pending = false;
    let over = ep.step(Some(90.0), 80, &w, at(60));
    assert!(!over.notify_resolved);
    assert_eq!(ep.status, EpisodeStatus::Pending);
}

#[test]
fn 恢复后冷却未满不重开() {
    let w = windows(15, 300, 600, 5);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    ep.resolve(at(10));
    // 运行时发送恢复通知成功后清除 pending，才允许下一轮超标开新 episode。
    ep.resolved_notify_pending = false;
    // 第 20 秒再次超标：进入 Pending 但冷却（600s）未到，不开告警
    let effects = ep.step(Some(90.0), 80, &w, at(20));
    assert_eq!(ep.status, EpisodeStatus::Pending);
    assert!(effects.persist);
    assert!(!effects.notify_open);
    // 冷却一到，下一次超标观测即开
    let opened = ep.step(Some(90.0), 80, &w, at(620));
    assert!(opened.notify_open);
    assert_eq!(ep.status, EpisodeStatus::Active);
    // 新 episode 从恢复后的那次观测重新计数（20s 待决 + 620s 升级），
    // 不继承上一轮的累计
    assert_eq!(ep.exceed_count, 2);
}

#[test]
fn 无读数保持状态不判为恢复() {
    let w = windows(0, 300, 600, 5);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    let effects = ep.step(None, 80, &w, at(100));
    assert!(effects.is_none());
    assert_eq!(ep.status, EpisodeStatus::Active, "缺读数不推翻实时判定");
}

#[test]
fn 阈值变化立即改写并落盘() {
    let w = windows(0, 300, 600, 0);
    let mut ep = episode(at(0));
    ep.step(Some(90.0), 80, &w, at(0));
    // 阈值上调到读数之上：同一轮观测即按新口径判定，不必等下一份读数
    let effects = ep.step(Some(90.0), 95, &w, at(5));
    assert_eq!(ep.threshold, 95);
    assert!(effects.persist, "阈值同步落库");
    assert!(effects.notify_resolved, "按新阈值判定恢复");
}

#[test]
fn 复位水位按迟滞比例下移() {
    assert_eq!(recover_level(80, 10), 72.0);
    assert_eq!(recover_level(80, 0), 80.0);
    assert_eq!(level_of(75.0, 80, 10), Level::Band);
    assert_eq!(level_of(72.0, 80, 10), Level::Under);
    assert_eq!(level_of(80.0, 80, 0), Level::Under);
    assert_eq!(level_of(80.1, 80, 0), Level::Over);
}

#[test]
fn 窗口参数_取自阈值配置() {
    let thresholds = AlertThresholds {
        enabled: true,
        cpu_pct: Some(90),
        ..Default::default()
    };
    let w = AlertWindows::from_thresholds(&thresholds);
    assert_eq!(
        (w.for_secs, w.quiet_secs, w.cooldown_secs, w.hysteresis_pct),
        (15, 300, 600, 5)
    );
}

#[test]
fn 行映射_未知指标与状态跳过() {
    let base = EpisodeRow {
        host_id: Uuid::new_v4(),
        metric: "cpu".to_string(),
        status: "active".to_string(),
        started_at: at(0),
        opened_at: Some(at(1)),
        resolved_at: None,
        last_exceed_at: at(2),
        last_notified_at: Some(at(3)),
        last_value: Some(91.5),
        threshold: 80,
        exceed_count: 7,
        notify_ids: String::new(),
        resolved_notify_pending: false,
    };
    let episode = base.clone().into_episode().expect("合法行应还原");
    assert_eq!(episode.status, EpisodeStatus::Active);
    assert_eq!(episode.metric, "cpu");
    assert!(episode.persisted);

    let mut pending = base.clone();
    pending.status = "resolved".to_string();
    pending.resolved_notify_pending = true;
    assert!(
        pending
            .into_episode()
            .expect("pending 行应还原")
            .resolved_notify_pending,
        "重启后必须继续补偿恢复通知"
    );

    let mut bad_metric = base.clone();
    bad_metric.metric = "gpu".to_string();
    assert!(bad_metric.into_episode().is_none());

    let mut bad_status = base.clone();
    bad_status.status = "alerting".to_string();
    assert!(bad_status.into_episode().is_none());
}

#[test]
fn 通知行标识_解析逗号串() {
    let id = Uuid::new_v4();
    let raw = format!("{id},,bad-uuid");
    let ids = split_ids(&raw);
    assert_eq!(ids, vec![id]);
    assert!(split_ids("").is_empty());
}

#[test]
fn 通知文案_带累计次数参数() {
    let host = HostRef {
        id: Uuid::new_v4(),
        hostname: "sw-1".to_string(),
        ip: "2001:db8::1".to_string(),
    };
    let mut ep = episode(at(0));
    let w = windows(0, 300, 600, 0);
    ep.step(Some(91.234), 80, &w, at(0));
    let content: serde_json::Value =
        serde_json::from_str(&alert_content(&host, &ep, "body_cpu")).expect("应为合法 JSON");
    assert_eq!(content["key"], "body_cpu");
    assert_eq!(content["params"]["hostname"], "sw-1");
    assert_eq!(content["params"]["ip"], "2001:db8::1");
    assert_eq!(content["params"]["value"], "91.2");
    assert_eq!(content["params"]["threshold"], "80");
    assert_eq!(content["params"]["count"], "1");

    // 恢复走同指标成对的另一条文案 key，参数口径一致
    let resolved: serde_json::Value =
        serde_json::from_str(&alert_content(&host, &ep, "resolved_cpu")).expect("应为合法 JSON");
    assert_eq!(resolved["key"], "resolved_cpu");
    assert_eq!(resolved["params"]["count"], "1");
}

#[test]
fn 实时覆盖snmp时兜底扫描只保留磁盘() {
    let host = SweepHost {
        id: Uuid::new_v4(),
        hostname: Some("sw-1".to_string()),
        ip: Some("192.0.2.10".to_string()),
        source: "snmp".to_string(),
        cpu_pct: Some(95.0),
        mem_pct: Some(96.0),
        disk_pct: Some(97.0),
        temp_c: Some(98.0),
    };

    let projected = host.values(SnmpAlertCoverage::LiveMetrics);
    assert_eq!(projected.cpu_pct, None);
    assert_eq!(projected.mem_pct, None);
    assert_eq!(projected.disk_pct, Some(97.0));
    assert_eq!(projected.temp_c, None);

    // 实时未覆盖时仍使用完整快照；IPMI 即使按实时覆盖投影也不做 SNMP 过滤。
    let full = host.values(SnmpAlertCoverage::PollingSnapshot);
    assert_eq!(full.cpu_pct, Some(95.0));
    assert_eq!(full.mem_pct, Some(96.0));
    assert_eq!(full.disk_pct, Some(97.0));
    assert_eq!(full.temp_c, Some(98.0));

    let mut ipmi = host.clone();
    ipmi.source = "ipmi".to_string();
    let ipmi_values = ipmi.values(SnmpAlertCoverage::LiveMetrics);
    assert_eq!(ipmi_values.temp_c, Some(98.0));
}

#[test]
fn 指标名白名单还原() {
    assert_eq!(alerts::metric_of("cpu"), Some(alerts::METRIC_CPU));
    assert_eq!(alerts::metric_of("temp"), Some(alerts::METRIC_TEMP));
    assert_eq!(alerts::metric_of("gpu"), None);
}

fn test_runtime() -> AlertRuntime {
    // 惰性连接池只构造配置，不会建立网络连接；注入加载函数后测试不访问 DB。
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/foims-test")
        .expect("惰性连接池应可构造");
    AlertRuntime::new(
        pool,
        SnmpAlertCoverage::PollingSnapshot,
        IpmiAlertCoverage::PollingSnapshot,
    )
}

fn hydrated_row(host_id: Uuid, status: &str, pending: bool) -> EpisodeRow {
    EpisodeRow {
        host_id,
        metric: "cpu".to_string(),
        status: status.to_string(),
        started_at: at(0),
        opened_at: Some(at(1)),
        resolved_at: (status == "resolved").then_some(at(2)),
        last_exceed_at: at(2),
        last_notified_at: Some(at(3)),
        last_value: Some(91.0),
        threshold: 80,
        exceed_count: 3,
        notify_ids: String::new(),
        resolved_notify_pending: pending,
    }
}

#[tokio::test]
async fn 首次恢复失败后下一次重试成功且不再重复加载() {
    let runtime = test_runtime();
    let host_id = Uuid::new_v4();
    let attempts = std::sync::atomic::AtomicUsize::new(0);

    runtime
        .hydrate_with(|| async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(sqlx::Error::RowNotFound)
        })
        .await
        .expect_err("首次加载应失败");
    assert!(runtime.hydration_pending(), "失败后必须允许重试");
    assert!(runtime.episodes.is_empty());

    runtime
        .hydrate_with(|| async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![hydrated_row(host_id, "resolved", true)])
        })
        .await
        .expect("第二次加载应成功");
    assert!(!runtime.hydration_pending());
    let key = (host_id, alerts::METRIC_CPU);
    assert!(
        runtime
            .episodes
            .get(&key)
            .is_some_and(|entry| entry.resolved_notify_pending)
    );

    runtime
        .hydrate_with(|| async {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Vec::new())
        })
        .await
        .expect("成功后的调用应直接返回");
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(
        runtime.episodes.contains_key(&key),
        "成功后的空结果不能清空已恢复状态"
    );
}

#[tokio::test]
async fn 延迟恢复不覆盖失败窗口内产生的新状态() {
    let runtime = test_runtime();
    let host_id = Uuid::new_v4();
    let key = (host_id, alerts::METRIC_CPU);
    let mut current = episode(at(100));
    current.host_id = host_id;
    current.exceed_count = 42;
    runtime.episodes.insert(key, current);

    runtime
        .hydrate_with(|| async { Ok(vec![hydrated_row(host_id, "active", false)]) })
        .await
        .expect("恢复应成功");
    let restored = runtime.episodes.get(&key).expect("现有状态应保留");
    assert_eq!(restored.exceed_count, 42);
    assert_eq!(restored.started_at, at(100));
}
