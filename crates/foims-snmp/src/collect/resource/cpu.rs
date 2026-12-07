//! CPU 族执行器（docs/SNMP模块重构方案.md §5.6）：值列（percent）与
//! UCD ssCpuRaw 计数器差值（需上一轮状态）。
//!
//! 执行器返回「读数 + 可选行缓存元数据」；FamilySelection（含候选下标）
//! 由驱动层组装，执行器不感知自身下标。

use crate::vendor::model;
use async_snmp::{Oid, Value};

use super::ExecOutput;
use super::transform;
use super::{CandidateFailure, ExecArgs, numeric_u64};
use model::{CandidateKind, Column};

/// UCD-SNMP-MIB ssCpuRaw 计数器（1.3.6.1.4.1.2021.11），标量带 .0 实例后缀；
/// 编号：User(50)/Nice(51)/System(52)/Idle(53)/Wait(54)/Interrupt(56)。
/// SoftIRQ(61)/Steal(64)/Guest(65) 不参与求和（子集/重叠/客态）。
const UCD_CPU_ARCS: [u32; 6] = [50, 51, 52, 53, 54, 56];
/// Idle / Wait（iowait）下标：idle 分量 = Idle + Wait，与 top 口径一致
///（I/O 等待不算 CPU 使用率）。
const UCD_CPU_IDLE_IDX: usize = 3;
const UCD_CPU_WAIT_IDX: usize = 4;

/// UCD 计数器快照：保留六个原始 Counter32 分量。
///
/// 不能先求和再对总和做一次 2^32 回绕校正：六个独立计数器可能在同一周期
/// 只有部分回绕，总和的回绕次数与任一分量都不同。缺列用 None 表示，
/// 不能与“本轮读到 0”混为一谈。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CpuCounters {
    pub values: [Option<u64>; UCD_CPU_ARCS.len()],
}

/// Counter32 差值（回绕校正：cur < prev 时按 2^32 计数空间回绕）。
pub fn delta32(prev: u64, cur: u64) -> u64 {
    if cur >= prev {
        cur - prev
    } else {
        (u64::from(u32::MAX) - prev) + cur + 1
    }
}

/// CPU 使用率（%）：100×(1−Δidle/Δtotal)；Δtotal=0 或基线分量不可比时
/// 返回 None，结果钳制 [0, 100]。
///
/// 仅对两轮都存在的分量求差；若 idle 两列任一缺失，则不计算 idle 占比，
/// 避免把缺失误认为 0 而产生 100% 忙的假象。
pub fn cpu_usage_pct(prev: CpuCounters, cur: CpuCounters) -> Option<f64> {
    let mut total = 0u64;
    let mut busy_components_seen = false;
    for idx in 0..UCD_CPU_ARCS.len() {
        let (Some(p), Some(c)) = (prev.values[idx], cur.values[idx]) else {
            continue;
        };
        if idx != UCD_CPU_IDLE_IDX && idx != UCD_CPU_WAIT_IDX {
            busy_components_seen = true;
        }
        total = total.saturating_add(delta32(p, c));
    }
    // 只有 idle 两列可用时无法衡量忙时占比，不能把缺失的 busy 分量当作 0
    // 而报出虚假的 0% 使用率。
    if total == 0 || !busy_components_seen {
        return None;
    }
    let mut idle = 0u64;
    for idx in [UCD_CPU_IDLE_IDX, UCD_CPU_WAIT_IDX] {
        let (Some(p), Some(c)) = (prev.values[idx], cur.values[idx]) else {
            return None;
        };
        idle = idle.saturating_add(delta32(p, c));
    }
    Some((100.0 * (1.0 - idle as f64 / total as f64)).clamp(0.0, 100.0))
}

pub(super) async fn exec<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::CpuReading> {
    match &args.candidate.kind {
        CandidateKind::Columns(col) => exec_column(args, col).await,
        CandidateKind::UcdCpuCounters => exec_counters(args).await,
        _ => Err(CandidateFailure::Unsupported),
    }
}

/// 值列候选：LibreNMS processor_precision 语义（负值 = 上游上报空闲率）。
/// CPU 列无行名，skip 仅 value 维度；空列返回 Invalid（数值全无效）。
async fn exec_column<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    col: &Column,
) -> ExecOutput<super::CpuReading> {
    let to_pct = |index: u32, value: Value| -> Option<super::CpuReading> {
        let pct = transform::cpu_pct_value(&value, col.precision.unwrap_or(1))?;
        Some(super::CpuReading {
            index: index.to_string(),
            usage_pct: pct,
        })
    };

    let is_hr_processor = col.oid == crate::core::oids::hr_processor_load();
    let cache = args.cache;
    let output = super::exec_value_column(args, col, to_pct).await;
    if is_hr_processor && let Ok((rows, _)) = &output {
        // 与 CPU 候选共用同一次采集结果，不再另走 hrProcessorLoad。
        cache.set_hr_processor_cores(rows.len() as u64);
    }
    output
}

/// UCD 计数器候选：GET 六个计数器 → 差值算使用率；新计数器写回缓存
///（趋势路径下一轮 take 消费）。
async fn exec_counters<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::CpuReading> {
    args.cache.mark_cpu_counter_attempted();
    let cur = fetch_ucd_counters(args.reader).await?;
    let Some(prev) = args.prev_cpu else {
        // 无上一轮基线（进程重启/首轮采集）：先写回本次计数器，下一轮才有
        // 差值基准；本轮交给后续候选（如 hrProcessorLoad）产出读数，避免
        // require_prev 门控导致计数器永远没有机会播种。
        args.cache.set_cpu_counters(cur);
        return Err(CandidateFailure::Unsupported);
    };
    let pct = cpu_usage_pct(*prev, cur);
    // 无论能否算出使用率都推进基线：total 差值 0（间隔过短/计数器未变）
    // 时保留最新快照，避免下一轮仍以陈旧值做差。
    args.cache.set_cpu_counters(cur);
    let Some(pct) = pct else {
        return Err(CandidateFailure::Invalid);
    };
    Ok((
        vec![super::CpuReading {
            index: "ucd".to_string(),
            usage_pct: pct,
        }],
        None,
    ))
}

/// 读取 UCD 六列计数器并求和；全部列无有效值时返回 Unsupported。
async fn fetch_ucd_counters<R: crate::core::SnmpReader>(
    reader: &R,
) -> Result<CpuCounters, CandidateFailure> {
    let base = crate::core::oids::ucd_cpu_base();
    let oids: Vec<Oid> = UCD_CPU_ARCS
        .iter()
        .map(|arc| {
            let mut arcs = base.arcs().to_vec();
            arcs.push(*arc);
            arcs.push(0);
            Oid::new(arcs)
        })
        .collect();
    let binds = reader
        .get_many(&oids)
        .await
        .map_err(CandidateFailure::Error)?;
    // 按响应 OID 反查计数器下标：不依赖响应顺序，同时消除异常响应
    // 行数超过 6 时按下标写入的越界 panic
    let mut values = [None; 6];
    let mut any = false;
    for vb in binds.iter() {
        let Some(pos) = oids.iter().position(|oid| oid == &vb.oid) else {
            continue;
        };
        if let Some(v) = numeric_u64(&vb.value) {
            values[pos] = Some(v);
            any = true;
        }
    }
    if !any {
        return Err(CandidateFailure::Unsupported);
    }
    Ok(CpuCounters { values })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counter32差值_正常与回绕() {
        assert_eq!(delta32(100, 250), 150, "正常递增");
        assert_eq!(delta32(0, 0), 0, "无变化");
        // 回绕：prev=2^32−101 处回绕到 50，实际步进 = 100(到 MAX) + 1(归零) + 50
        assert_eq!(delta32(u64::from(u32::MAX) - 100, 50), 151);
    }

    fn counters(values: [u64; 6]) -> CpuCounters {
        CpuCounters {
            values: values.map(Some),
        }
    }

    #[test]
    fn cpu使用率_差值计算与边界() {
        let prev = counters([1000, 0, 0, 8000, 0, 1000]);
        let cur = counters([2000, 0, 0, 17000, 0, 1000]);
        // Δtotal=1000+9000=10000 Δidle=9000 → 10%
        let usage = cpu_usage_pct(prev, cur).unwrap();
        assert!((usage - 10.0).abs() < 1e-9);
        assert_eq!(cpu_usage_pct(cur, cur), None, "同值差值应判 None");
        // idle 零增长 → 100%
        let busy = counters([12_000, 0, 0, 17_000, 0, 1000]);
        assert_eq!(cpu_usage_pct(cur, busy), Some(100.0));
    }

    #[test]
    fn cpu使用率_单分量回绕按列校正() {
        // user 从 2^32-100 增长并回绕到 50（Δ=151），idle 从 9000 到 9500
        // （Δ=500），其余分量不变：Δtotal=651，Δidle=500。
        let prev = counters([u64::from(u32::MAX) - 100, 0, 0, 9000, 0, 0]);
        let cur = counters([50, 0, 0, 9500, 0, 0]);
        let usage = cpu_usage_pct(prev, cur).unwrap();
        let expected = 100.0 * (1.0 - 500.0 / 651.0);
        assert!((usage - expected).abs() < 1e-9);

        // 总和口径在 prev.total 远大于 cur.total 时会下溢；逐列计算必须正常。
        let prev = counters([u64::from(u32::MAX) - 100, 4_000_000_000, 0, 1000, 0, 0]);
        let cur = counters([50, 4_000_000_100, 0, 1100, 0, 0]);
        assert!(cpu_usage_pct(prev, cur).is_some());
    }

    #[test]
    fn cpu使用率_缺失idle分量不冒充零() {
        let mut prev = counters([100, 0, 0, 800, 0, 0]);
        let mut cur = counters([200, 0, 0, 900, 0, 0]);
        prev.values[UCD_CPU_WAIT_IDX] = None;
        cur.values[UCD_CPU_WAIT_IDX] = None;
        assert_eq!(cpu_usage_pct(prev, cur), None);
    }
}
