//! episode 运行时常量与键类型。

use uuid::Uuid;

/// 告警主体：`monitored_hosts.id` + 指标名（与 host_alert_episodes 主键同构）
pub(super) type EpisodeKey = (Uuid, &'static str);

/// 策略缓存有效期（秒）：收件人与阈值在此期间内复用，配置保存会主动失效
pub(super) const POLICY_TTL_SECS: i64 = 300;
/// dirty episode 刷盘周期（秒）
pub(super) const FLUSH_INTERVAL_SECS: u64 = 60;
/// 静默窗口内通知文案刷新节流（秒）：秒级采样下逐秒 UPDATE 同一条通知
/// 内容没有运维价值，只会把写库频率拉高一个量级
pub(super) const NOTIFY_REFRESH_SECS: i64 = 60;
/// 兜底扫描周期（秒）
pub(super) const SWEEP_INTERVAL_SECS: u64 = 300;
/// resolved 记录保留时长（秒）：超期即从库与内存回收
pub(super) const RESOLVED_KEEP_SECS: i64 = 3_600;

/// 兜底扫描取数前缀（agent + 由实时路径未覆盖的来源）：source 列表按实时
/// 采集开关动态拼接（见 `AlertRuntime::load_hosts`）——某来源开启实时采集时
/// 其秒级读数归实时路径，兜底扫描不再包含，避免 5 分钟前的快照把刚恢复的
/// 告警拖回待决；agent 上报主机始终由兜底扫描维护。
pub(super) const SWEEP_SQL_PREFIX: &str = "SELECT id, hostname, ip, cpu_usage::float8 AS cpu_pct, \
     mem_usage_pct::float8 AS mem_pct, disk_usage_pct::float8 AS disk_pct, \
     max_temp::float8 AS temp_c \
     FROM monitored_hosts WHERE status = 'active' AND source IN (";
/// 活动主机全集（episode 清理口径）：覆盖实时路径与兜底扫描两侧的主机
pub(super) const ACTIVE_HOST_SQL: &str = "SELECT id FROM monitored_hosts WHERE status = 'active'";
