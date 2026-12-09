//! 共享计数器差值判定（修复方案 P0-A）：位宽标记、多次回绕不可恢复判据、
//! 清零识别与「物理预算」合理性校验。趋势流量（collect/topology/traffic.rs）、
//! 实时路径（live/collector.rs）与资源族（collect/resource/*）共用同一实现，
//! 禁止在各采集点另立回绕/清零口径。

/// Counter32 计数空间（2^32）。
pub const COUNTER32_SPACE: u64 = u32::MAX as u64 + 1;

/// 计数器位宽：HC（Counter64）与 32 位（Counter32）必须分道差值，位宽
/// 混算会产生「合理但错误」的增量。存量状态 JSON 缺省按 32 位解析。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CounterWidth {
    #[default]
    Bits32,
    Bits64,
}

/// 计数器差值判定结果：`Value` 之外的变体一律由调用方跳过本轮差值
///（不产出速率/增量，也不产生告警），下一轮以当前值重建基线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterDelta {
    /// 可信增量
    Value(u64),
    /// 计数清零（设备重启/计数器复位）
    Reset,
    /// 多次回绕/位宽切换/间隔非法等不可恢复场景
    Ambiguous,
    /// 增量超出物理预算（预算 = 上限增速 × 间隔）
    Implausible,
}

/// 由链路速率（bit/s）推导字节率上限（字节/秒），供字节计数器差值使用。
#[must_use]
pub fn bytes_per_sec_from_bps(speed_bps: u64) -> u64 {
    speed_bps / 8
}

/// 由链路速率推导最小帧包率上限（包/秒）：64 字节最小以太帧，供错误/
/// 丢弃等包计数器差值使用。
#[must_use]
pub fn max_pps_from_bps(speed_bps: u64) -> u64 {
    speed_bps / (64 * 8)
}

/// 单调计数器差值（Counter32/Counter64 通用）。
///
/// - 32 位：预算 `max_units_per_secs × elapsed` 覆盖整个计数空间时，单次
///   回绕与多次回绕/清零不可区分（多次回绕被单次校正截断为偏低增量），
///   整轮判 [`CounterDelta::Ambiguous`]；`cur < prev` 仅当 prev 落在回绕
///   窗口（距计数空间顶部不足一个预算）才按单次回绕校正，否则视为清零
///   （[`CounterDelta::Reset`]）——32 位口重启伪装成回绕的虚假尖峰由此消除。
/// - 64 位：现实流量下回绕不可达，`cur < prev` 只可能是清零。
/// - 两种位宽下增量超预算 1.1 倍均判 [`CounterDelta::Implausible`]，防止
///   传输丢包/异常计数静默入库。
#[must_use]
pub fn counter_delta(
    prev: u64,
    cur: u64,
    width: CounterWidth,
    elapsed_secs: i64,
    max_units_per_secs: u64,
) -> CounterDelta {
    let Ok(elapsed) = u64::try_from(elapsed_secs) else {
        return CounterDelta::Ambiguous;
    };
    if elapsed == 0 {
        return CounterDelta::Ambiguous;
    }
    let budget = max_units_per_secs.saturating_mul(elapsed);
    // 1.1 倍容差；budget 量级远小于 u64 上限，加法不溢出
    let tolerance = budget + budget / 10;
    match width {
        CounterWidth::Bits64 => {
            let Some(delta) = cur.checked_sub(prev) else {
                return CounterDelta::Reset;
            };
            if delta > tolerance {
                return CounterDelta::Implausible;
            }
            CounterDelta::Value(delta)
        }
        CounterWidth::Bits32 => {
            if budget >= COUNTER32_SPACE {
                return CounterDelta::Ambiguous;
            }
            match cur.checked_sub(prev) {
                Some(delta) if delta <= tolerance => CounterDelta::Value(delta),
                Some(_) => CounterDelta::Implausible,
                // cur < prev：回绕窗口内按单次回绕校正，窗口外为清零
                None if prev >= COUNTER32_SPACE - budget => {
                    let wrapped = COUNTER32_SPACE - prev + cur;
                    if wrapped > tolerance {
                        CounterDelta::Implausible
                    } else {
                        CounterDelta::Value(wrapped)
                    }
                }
                None => CounterDelta::Reset,
            }
        }
    }
}

/// 低速率计数器差值（错误/冲突等物理上远低于线速的包计数）。
///
/// 与 [`counter_delta`] 的差异：预算覆盖整个计数空间时标准判定整轮
/// `Ambiguous`（多次回绕不可恢复），但错误类计数器自身回绕要求错误率达到
/// 线速最小帧包率（物理上不可能——错误是转发帧的子集），因此单次回绕校正
/// 后做预算校验即可覆盖真实劣化场景；计数清零（cur < prev 且非回绕）时
/// 校正增量必然超预算，同样被判 `Implausible` 拒绝。
#[must_use]
pub fn low_rate_counter_delta(
    prev: u64,
    cur: u64,
    elapsed_secs: i64,
    max_units_per_secs: u64,
) -> CounterDelta {
    let Ok(elapsed) = u64::try_from(elapsed_secs) else {
        return CounterDelta::Ambiguous;
    };
    if elapsed == 0 {
        return CounterDelta::Ambiguous;
    }
    let budget = max_units_per_secs.saturating_mul(elapsed);
    let tolerance = budget + budget / 10;
    // 单次回绕校正（Counter32 空间）；prev 临近顶部时校正即真实增量
    let delta = if cur >= prev {
        cur - prev
    } else {
        COUNTER32_SPACE - prev + cur
    };
    if delta > tolerance {
        CounterDelta::Implausible
    } else {
        CounterDelta::Value(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 差值_64位_正常_清零_超预算() {
        assert_eq!(
            counter_delta(100, 250, CounterWidth::Bits64, 300, 1_000),
            CounterDelta::Value(150)
        );
        // 64 位计数器 cur < prev 只可能是重启清零
        assert_eq!(
            counter_delta(40_000_000_000, 100, CounterWidth::Bits64, 300, 1_000),
            CounterDelta::Reset
        );
        // 超预算 1.1 倍：预算 300，增量 400 判 Implausible
        assert_eq!(
            counter_delta(0, 400, CounterWidth::Bits64, 300, 1),
            CounterDelta::Implausible
        );
    }

    #[test]
    fn 差值_32位_预算覆盖计数空间判不可恢复() {
        // 1 Gbps × 300 s = 37.5 GB 预算 > 2^32：多次回绕不可恢复
        assert_eq!(
            counter_delta(0, 37_500_000_000, CounterWidth::Bits32, 300, 125_000_000),
            CounterDelta::Ambiguous
        );
    }

    #[test]
    fn 差值_32位_单次回绕与清零分道() {
        // 100 Mbps × 300 s = 3.75 GB 预算 < 2^32
        let rate = 12_500_000u64; // 字节/秒
        // 回绕：prev 距顶部 149 字节，落入预算窗口 → 校正为 150
        assert_eq!(
            counter_delta(
                u64::from(u32::MAX) - 149,
                0,
                CounterWidth::Bits32,
                300,
                rate
            ),
            CounterDelta::Value(150)
        );
        // 清零：prev 在窗口之外（刚回绕不久、距顶部远超预算）→ Reset。
        // 注意预算 3.75 GB 占计数空间约 87%，prev 高位时清零与单次回绕
        // 不可区分，按回绕校正（尖峰被预算校验钳制在物理速率内）
        assert_eq!(
            counter_delta(400_000_000, 100, CounterWidth::Bits32, 300, rate),
            CounterDelta::Reset
        );
    }

    #[test]
    fn 差值_32位_回绕超预算判异常() {
        // prev 紧邻顶部（回绕校正增量含 cur），校正值超预算 1.1 倍
        let rate = 12_500_000u64;
        assert_eq!(
            counter_delta(
                u64::from(u32::MAX) - 100,
                4_200_000_000,
                CounterWidth::Bits32,
                300,
                rate
            ),
            CounterDelta::Implausible
        );
    }

    #[test]
    fn 差值_间隔非法判不可恢复() {
        assert_eq!(
            counter_delta(0, 100, CounterWidth::Bits64, 0, 1_000),
            CounterDelta::Ambiguous
        );
        assert_eq!(
            counter_delta(0, 100, CounterWidth::Bits64, -5, 1_000),
            CounterDelta::Ambiguous
        );
    }

    #[test]
    fn 包率预算_按最小帧推导() {
        assert_eq!(bytes_per_sec_from_bps(1_000_000_000), 125_000_000);
        assert_eq!(max_pps_from_bps(1_000_000_000), 1_953_125);
    }

    #[test]
    fn 低速计数器_单次回绕与清零拒绝() {
        // 正常增量
        assert_eq!(
            low_rate_counter_delta(100, 250, 300, 1_000),
            CounterDelta::Value(150)
        );
        // 单次回绕：prev=MAX−149, cur=0 → 150（预算 300k 足够容纳）
        assert_eq!(
            low_rate_counter_delta(u64::from(u32::MAX) - 149, 0, 300, 1_000),
            CounterDelta::Value(u64::from(u32::MAX) + 1 - (u64::from(u32::MAX) - 149))
        );
        // 清零（prev 远离顶部）：校正增量 ≈ 2^32 远超预算 → 拒绝
        assert_eq!(
            low_rate_counter_delta(400_000_000, 100, 300, 1_000),
            CounterDelta::Implausible
        );
        // 间隔非法
        assert_eq!(
            low_rate_counter_delta(0, 100, 0, 1_000),
            CounterDelta::Ambiguous
        );
    }
}
