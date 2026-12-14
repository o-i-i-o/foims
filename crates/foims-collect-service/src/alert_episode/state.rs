//! episode 纯状态机：状态、抖动抑制窗口、副作用与 `Episode::step`。

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::alerts::AlertThresholds;

use super::consts::NOTIFY_REFRESH_SECS;

/// episode 生命周期状态（host_alert_episodes.status 列）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeStatus {
    /// 已观测到超标，尚未满足持续时长，未发通知
    Pending,
    /// 已开告警，正在窗口内累计或窗口外重发
    Active,
    /// 已恢复（读数跌破复位水位），等待冷却与回收
    Resolved,
}

impl EpisodeStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Resolved => "resolved",
        }
    }

    /// 解析库中状态值；未知值（历史脏数据）返回 None 由调用方跳过
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "active" => Some(Self::Active),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

/// 单次读数相对阈值的判定档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    /// 严格大于阈值
    Over,
    /// 复位水位之上且不高于阈值（含等于阈值，抖动抑制带）
    Band,
    /// 不高于复位水位（含相等），视为真正回落
    Under,
}

/// 复位水位：阈值按迟滞带比例下移后的取值。
pub(super) fn recover_level(threshold: u8, hysteresis_pct: u8) -> f64 {
    f64::from(threshold) * (100.0 - f64::from(hysteresis_pct)) / 100.0
}

pub(super) fn level_of(value: f64, threshold: u8, hysteresis_pct: u8) -> Level {
    if value > f64::from(threshold) {
        Level::Over
    } else if value <= recover_level(threshold, hysteresis_pct) {
        Level::Under
    } else {
        Level::Band
    }
}

/// 抖动抑制窗口参数（取自 [`AlertThresholds`]，单独成类型便于状态机测试）。
#[derive(Debug, Clone, Copy)]
pub struct AlertWindows {
    pub for_secs: u64,
    pub quiet_secs: u64,
    pub cooldown_secs: u64,
    pub hysteresis_pct: u8,
}

impl AlertWindows {
    pub(super) fn from_thresholds(t: &AlertThresholds) -> Self {
        Self {
            for_secs: t.for_secs,
            quiet_secs: t.quiet_window_secs,
            cooldown_secs: t.cooldown_secs,
            hysteresis_pct: t.hysteresis_pct,
        }
    }
}

/// [`Episode::step`] 要求调用方执行的副作用。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    /// 状态跃迁（或阈值变化）：立即 upsert 行
    pub(super) persist: bool,
    /// 未开过告警的 Pending 消散：删除行与内存条目
    pub(super) delete: bool,
    /// 静默窗口内再次超标：就地刷新既有通知文案（计数随周期刷盘）
    pub(super) refresh: bool,
    /// 开告警：新建通知
    pub(super) notify_open: bool,
    /// 静默窗口外仍在超标：重发一条新通知并替换累计目标
    pub(super) renotify: bool,
    /// 恢复：新建一条恢复通知
    pub(super) notify_resolved: bool,
}

impl Effects {
    pub(super) fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// 单个「主机 + 指标」的告警 episode（内存工作副本）。
#[derive(Debug, Clone)]
pub struct Episode {
    pub host_id: Uuid,
    pub metric: &'static str,
    pub status: EpisodeStatus,
    /// 本轮超标起点（for_secs 计时基准）
    pub started_at: DateTime<Utc>,
    pub opened_at: Option<DateTime<Utc>>,
    /// 最近一次恢复时刻（冷却判定基准，开新告警不清空）
    pub resolved_at: Option<DateTime<Utc>>,
    pub last_exceed_at: DateTime<Utc>,
    /// 最近一次发出通知时刻（静默窗口计时基准）
    pub last_notified_at: Option<DateTime<Utc>>,
    /// 最近一次刷新通知文案时刻（仅内存节流，不落库）
    pub last_refresh_at: Option<DateTime<Utc>>,
    pub last_value: f64,
    /// 最近一次评估生效的阈值（与当前配置不一致时立即改写并落盘）
    pub threshold: u8,
    /// 本 episode 内累计的超标观测次数
    pub exceed_count: i64,
    /// 当前累计通知的行 ID（就地刷新文案用；恢复后清空）
    pub notify_ids: Vec<Uuid>,
    /// 恢复通知尚未成功发送：仅内存态，不新增 DB 列。进程重启后该标记
    /// 丢失（最多漏发重启前的一次恢复通知），但同一进程内后续评估会持续
    /// 重试；通知采用至少一次语义，崩溃窗口内也可能重复。
    pub resolved_notify_pending: bool,
    /// 行是否已落库（未落库的 Pending 消散无需 DELETE，省掉无效写）
    pub persisted: bool,
    pub dirty: bool,
}

impl Episode {
    /// 新建零观测 episode：尚未确认超标前的占位，[`Episode::is_placeholder`]
    /// 为真时调用方不保留它，也不产生任何写库与通知。
    pub(super) fn pristine(
        host_id: Uuid,
        metric: &'static str,
        threshold: u8,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            host_id,
            metric,
            status: EpisodeStatus::Pending,
            started_at: now,
            opened_at: None,
            resolved_at: None,
            last_exceed_at: now,
            last_notified_at: None,
            last_refresh_at: None,
            last_value: 0.0,
            threshold,
            exceed_count: 0,
            notify_ids: Vec::new(),
            resolved_notify_pending: false,
            persisted: false,
            dirty: false,
        }
    }

    /// 从未观测到过超标的空壳（不落内存、不写库、不通知）
    pub(super) fn is_placeholder(&self) -> bool {
        self.status == EpisodeStatus::Pending && self.exceed_count == 0 && !self.persisted
    }

    /// Pending → Active 的两道门：持续时长已满足，且距上次恢复已过冷却。
    /// 冷却未过时停在 Pending 计时，冷却一到（下一次超标观测）即开。
    fn promotable(&self, now: DateTime<Utc>, windows: &AlertWindows) -> bool {
        let sustained = (now - self.started_at).num_seconds() >= windows.for_secs as i64;
        let cooled = self
            .resolved_at
            .is_none_or(|at| (now - at).num_seconds() >= windows.cooldown_secs as i64);
        sustained && cooled
    }

    /// 开告警：只改状态，通知时刻与行 ID 由调用方在发送成功后回填
    /// （发送失败保持未通知态，下一轮观测自动重试，宁可重复不遗漏）。
    fn open(&mut self, now: DateTime<Utc>) {
        self.status = EpisodeStatus::Active;
        self.opened_at = Some(now);
    }

    /// 恢复：进入 Resolved 并记录时刻；累计通知行保留原文案不再更新。
    pub(super) fn resolve(&mut self, now: DateTime<Utc>) {
        self.status = EpisodeStatus::Resolved;
        self.resolved_at = Some(now);
        self.resolved_notify_pending = true;
    }

    /// 纯状态推进一步：按本次读数更新内存态并返回需要执行的副作用。
    ///
    /// `value` 为 None（本次无读数）时保持原状态——实时路径与兜底扫描覆盖的
    /// 指标不同，任一路径缺读数都不构成「恢复」证据，否则两条路径会互相打掉
    /// 对方的告警。
    pub fn step(
        &mut self,
        value: Option<f64>,
        threshold: u8,
        windows: &AlertWindows,
        now: DateTime<Utc>,
    ) -> Effects {
        let mut effects = Effects::default();
        if self.threshold != threshold {
            self.threshold = threshold;
            effects.persist = true;
        }
        let Some(value) = value else {
            // 恢复事实已由上一轮有效读数确认，重试通知不依赖本轮是否有值；
            // 否则停止上报的主机可能永远失去恢复通知补偿机会。
            effects.notify_resolved =
                self.status == EpisodeStatus::Resolved && self.resolved_notify_pending;
            return effects;
        };
        let level = level_of(value, threshold, windows.hysteresis_pct);

        match self.status {
            EpisodeStatus::Pending => match level {
                Level::Over => {
                    self.exceed_count += 1;
                    self.last_value = value;
                    self.last_exceed_at = now;
                    self.dirty = true;
                    if self.promotable(now, windows) {
                        self.open(now);
                        effects.notify_open = true;
                    }
                }
                // 尚未升级为告警：读数回落即消散，不打扰任何人
                Level::Band | Level::Under => effects.delete = true,
            },
            EpisodeStatus::Active => match level {
                Level::Over => {
                    self.exceed_count += 1;
                    self.last_value = value;
                    self.last_exceed_at = now;
                    self.dirty = true;
                    // 通知行缺失（上次发送失败）时按窗口已过处理，直接重发
                    match self.last_notified_at {
                        Some(at)
                            if (now - at).num_seconds() < windows.quiet_secs as i64
                                && !self.notify_ids.is_empty() =>
                        {
                            // 秒级采样下按 NOTIFY_REFRESH_SECS 节流刷新文案，
                            // 未到期只累计计数（计数走 dirty 周期刷盘）
                            if self
                                .last_refresh_at
                                .is_none_or(|at| (now - at).num_seconds() >= NOTIFY_REFRESH_SECS)
                            {
                                self.last_refresh_at = Some(now);
                                effects.refresh = true;
                            }
                        }
                        _ => effects.renotify = true,
                    }
                }
                // 迟滞带内：既不累计也不复位，避免贴着阈值抖动反复开合
                Level::Band => {}
                Level::Under => {
                    self.resolve(now);
                    effects.notify_resolved = true;
                }
            },
            EpisodeStatus::Resolved => {
                if level != Level::Over || self.resolved_notify_pending {
                    // 上次恢复通知发送失败：状态仍是 Resolved，继续产生重试
                    // 副作用；成功后由运行时清除标记。若已再次超标，也先把
                    // 恢复通知补发成功，下一轮再进入新 episode，避免丢恢复。
                    effects.notify_resolved = self.resolved_notify_pending;
                    return effects;
                }
                // 恢复后再次超标：开新 episode（计数清零），保留 resolved_at
                // 供冷却门使用
                self.status = EpisodeStatus::Pending;
                self.started_at = now;
                self.opened_at = None;
                self.last_notified_at = None;
                self.last_refresh_at = None;
                self.notify_ids.clear();
                self.exceed_count = 1;
                self.last_value = value;
                self.last_exceed_at = now;
                effects.persist = true;
                if self.promotable(now, windows) {
                    self.open(now);
                    effects.notify_open = true;
                }
            }
        }
        effects
    }
}
