//! SNMP 进程级超时、重试与默认协议参数。

use std::sync::RwLock;
use std::time::Duration;

use async_snmp::{MAX_RETRIES, Retry};

/// SNMP 默认端口（161，RFC 3411）。
pub const DEFAULT_PORT: i32 = 161;
/// SNMP 默认版本（v2c：兼容性与可用性的工程默认）。
pub const DEFAULT_VERSION: &str = "v2c";
/// 连通性探测固定超时（秒）：不沿用设备侧周期采集的超时配置。
pub const PROBE_TIMEOUT_SECS: u64 = 5;

/// SNMP 运行期可调参数，与 `[snmp]` 配置段同源。
///
/// 进程启动时从配置初始化、配置落盘成功后同步刷新（见
/// [`set_snmp_tuning`]），使设备参数构造、采集会话与实时轮询共用同一份
/// 超时/重试口径，避免各调用点各写一份常量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnmpTuning {
    /// 单次请求超时（秒）
    pub timeout_secs: u64,
    /// 最大重传次数（0 = 只发一次）
    pub retries: u32,
    /// LLDP 邻居采集超时（秒）
    pub lldp_timeout_secs: u64,
    /// MAC/邻居表采集超时（秒）
    pub mac_scan_timeout_secs: u64,
}

impl SnmpTuning {
    /// 缺省值，与 [`foims_common::config::SnmpConfig`] 的默认值保持一致。
    pub const DEFAULT: Self = Self {
        timeout_secs: 5,
        retries: 3,
        lldp_timeout_secs: 30,
        mac_scan_timeout_secs: 10,
    };

    /// 从配置段构造：超时下限 1 秒（0 秒会让请求必然超时），重传次数
    /// 上限按 async-snmp 的 [`MAX_RETRIES`] 收敛。
    #[must_use]
    pub fn from_config(config: &foims_common::config::SnmpConfig) -> Self {
        Self {
            timeout_secs: config.timeout_secs.max(1),
            retries: config.retries.min(MAX_RETRIES),
            lldp_timeout_secs: config.lldp_timeout_secs.max(1),
            mac_scan_timeout_secs: config.mac_scan_timeout_secs.max(1),
        }
    }
}

/// 进程级 SNMP 参数：启动时初始化，配置热更新后由 [`set_snmp_tuning`] 刷新。
static SNMP_TUNING: RwLock<SnmpTuning> = RwLock::new(SnmpTuning::DEFAULT);

/// 刷新进程级 SNMP 参数（启动与配置落盘后调用）。
pub fn set_snmp_tuning(tuning: SnmpTuning) {
    match SNMP_TUNING.write() {
        Ok(mut guard) => *guard = tuning,
        // 写锁中毒说明此前持锁线程 panic：沿用内部值继续刷新，避免配置失效
        Err(poisoned) => *poisoned.into_inner() = tuning,
    }
}

/// 读取当前进程级 SNMP 参数。
#[must_use]
pub fn snmp_tuning() -> SnmpTuning {
    match SNMP_TUNING.read() {
        Ok(guard) => *guard,
        Err(poisoned) => *poisoned.into_inner(),
    }
}

/// 按「最大重传次数 + 固定重传间隔」构造重试策略。
///
/// 次数为 0 时显式关闭重传；间隔至少 1ms，避免零延迟循环占用 worker。
#[must_use]
pub fn build_retry(retries: u32, delay: Duration) -> Retry {
    if retries == 0 {
        return Retry::none();
    }
    Retry::fixed(
        retries.min(MAX_RETRIES),
        delay.max(Duration::from_millis(1)),
    )
    .unwrap_or_else(|_error| Retry::none())
}
