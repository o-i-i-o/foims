//! 主机引用、评估输入、策略缓存、库行映射与通知文案构造。

use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::alerts::{self, AlertThresholds, MetricValues};

use super::state::{Episode, EpisodeStatus};

/// SNMP 告警读数来源：实时路径已覆盖 cpu/内存/温度，兜底扫描只保留磁盘；
/// 未覆盖时仍由五分钟轮询快照评估全部指标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnmpAlertCoverage {
    LiveMetrics,
    PollingSnapshot,
}

/// IPMI 告警读数来源：实时路径已覆盖温度时，兜底扫描排除整个 IPMI 来源；
/// 未覆盖时仍纳入带外轮询快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpmiAlertCoverage {
    LiveMetrics,
    PollingSnapshot,
}

/// 被评估主机的标识（通知文案与日志用）。
#[derive(Debug, Clone)]
pub struct HostRef {
    /// monitored_hosts.id
    pub id: Uuid,
    pub hostname: String,
    pub ip: String,
}

/// 单指标评估的输入（聚合成结构体，避免长参数列表）。
pub(super) struct MetricEvaluation<'a> {
    pub(super) host: &'a HostRef,
    pub(super) metric: &'static str,
    pub(super) threshold: u8,
    pub(super) value: Option<f64>,
    /// 开告警正文的 i18n key
    pub(super) body_key: &'static str,
    /// 恢复正文的 i18n key（与 body_key 同指标成对）
    pub(super) resolved_key: &'static str,
    pub(super) now: DateTime<Utc>,
}

/// 缓存的评估策略：全局阈值 + 通知收件人（一轮评估内复用，避免逐台查库）。
#[derive(Debug, Clone)]
pub(super) struct CachedPolicy {
    pub(super) thresholds: AlertThresholds,
    pub(super) recipients: Vec<Uuid>,
    pub(super) loaded_at: DateTime<Utc>,
}

/// 邮件参数（仅开告警时发送，窗口内累计与重发不再发信，避免邮箱刷屏）。
pub(super) struct EmailAlert<'a> {
    pub(super) metric: &'a str,
    pub(super) value: f64,
    pub(super) threshold: u8,
}

/// 兜底扫描读取的主机快照行（列口径与实时路径的指标一致，None = 无值）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct SweepHost {
    pub(super) id: Uuid,
    pub(super) hostname: Option<String>,
    pub(super) ip: Option<String>,
    pub(super) source: String,
    pub(super) cpu_pct: Option<f64>,
    pub(super) mem_pct: Option<f64>,
    pub(super) disk_pct: Option<f64>,
    pub(super) temp_c: Option<f64>,
}

impl SweepHost {
    pub(super) fn reference(&self) -> HostRef {
        HostRef {
            id: self.id,
            hostname: self.hostname.clone().unwrap_or_else(|| "-".to_string()),
            ip: self.ip.clone().unwrap_or_else(|| "-".to_string()),
        }
    }

    pub(super) fn values(&self, snmp_coverage: SnmpAlertCoverage) -> MetricValues {
        // SNMP 实时路径负责 cpu/mem/temp，但实时快照不采集磁盘；开启实时
        // 覆盖后，兜底行只把 disk_pct 交给状态机，其余置 None，避免 5 分钟
        // 旧快照覆盖实时判定。IPMI 不做此投影：其开关仍决定是否整行纳入。
        let disk_only = snmp_coverage == SnmpAlertCoverage::LiveMetrics && self.source == "snmp";
        MetricValues {
            cpu_pct: if disk_only { None } else { self.cpu_pct },
            mem_pct: if disk_only { None } else { self.mem_pct },
            disk_pct: self.disk_pct,
            temp_c: if disk_only { None } else { self.temp_c },
        }
    }
}

/// host_alert_episodes 行映射（时间列可空处即「该阶段未发生」）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct EpisodeRow {
    pub(super) host_id: Uuid,
    pub(super) metric: String,
    pub(super) status: String,
    pub(super) started_at: DateTime<Utc>,
    pub(super) opened_at: Option<DateTime<Utc>>,
    pub(super) resolved_at: Option<DateTime<Utc>>,
    pub(super) last_exceed_at: DateTime<Utc>,
    pub(super) last_notified_at: Option<DateTime<Utc>>,
    pub(super) last_value: Option<f64>,
    pub(super) threshold: i16,
    pub(super) exceed_count: i64,
    pub(super) notify_ids: String,
    pub(super) resolved_notify_pending: bool,
}

impl EpisodeRow {
    /// 行 → episode；指标名不在白名单、状态未知或阈值越界（历史脏数据）
    /// 时返回 None 跳过。
    pub(super) fn into_episode(self) -> Option<Episode> {
        let metric = alerts::metric_of(&self.metric)?;
        let status = EpisodeStatus::parse(&self.status)?;
        let threshold = u8::try_from(self.threshold).ok()?;
        Some(Episode {
            host_id: self.host_id,
            metric,
            status,
            started_at: self.started_at,
            opened_at: self.opened_at,
            resolved_at: self.resolved_at,
            last_exceed_at: self.last_exceed_at,
            last_notified_at: self.last_notified_at,
            // 刷新节流仅影响本进程内的写库频率，重启后首轮允许刷一次
            last_refresh_at: None,
            last_value: self.last_value.unwrap_or_default(),
            threshold,
            exceed_count: self.exceed_count,
            notify_ids: split_ids(&self.notify_ids),
            resolved_notify_pending: self.resolved_notify_pending,
            persisted: true,
            dirty: false,
        })
    }
}

/// 解析 notify_ids 列（逗号分隔 UUID 串，非法项忽略）。
pub(super) fn split_ids(raw: &str) -> Vec<Uuid> {
    raw.split(',')
        .filter(|item| !item.is_empty())
        .filter_map(|item| Uuid::parse_str(item).ok())
        .collect()
}

/// 通知正文：指标专属文案 key + 主机标识与本时刻观测值。
///
/// 开告警、重发与静默窗口内的就地累计共用本函数（同一文案，只刷新数值与
/// 累计次数），恢复用同指标的 `resolved_key`。
pub(super) fn alert_content(host: &HostRef, episode: &Episode, body_key: &str) -> String {
    json!({
        "key": body_key,
        "params": {
            "hostname": host.hostname,
            "ip": host.ip,
            "value": format!("{:.1}", episode.last_value),
            "threshold": episode.threshold.to_string(),
            "count": episode.exceed_count.to_string(),
        }
    })
    .to_string()
}
