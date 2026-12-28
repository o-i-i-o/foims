//! profile 资源族解释器：候选顺序、能力门控、缓存写回和失败中止语义。

use std::collections::BTreeSet;
use std::sync::Arc;

use super::cache::{FamilySelection, IndexCache, SelectionRows};
use super::protocol::{CandidateFailure, ExecArgs};
use super::types::{CpuReading, MemReading, SensorReading, TempReading};
use crate::core::SnmpReader;
use crate::vendor::PlatformCaps;
use crate::vendor::model::{Candidate, CandidateKind, Family, Pick};
use crate::vendor::registry::ResolvedCollectPlan;

use super::{cpu, mem, sensors, storage, temp};

/// 无 CPU 上一轮计数器时的候选策略：趋势路径允许先采集并播种，实时路径跳过。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuSeeding {
    SeedBaseline,
    SkipWithoutPrevious,
}

/// 候选失败前是否存在可定向采样的行缓存。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CachePresence {
    Cached,
    Discovered,
}

impl CachePresence {
    fn of<T>(selection: &Option<T>) -> Self {
        if selection.is_some() {
            Self::Cached
        } else {
            Self::Discovered
        }
    }
}

// 解释器入口

/// 解释器入口：绑定 reader、解析后计划与运行上下文。
/// `prev_cpu` 为上一轮 UCD 计数器（趋势路径传入）。
/// `cpu_seeding` 决定无上一轮计数器时是否允许候选先采集并写回基线：
/// 趋势路径播种，实时路径无跨轮差值消费而跳过，避免每轮重复 GET。
pub struct ResourceReader<'a, R: SnmpReader> {
    reader: &'a R,
    plan: &'a ResolvedCollectPlan,
    caps: PlatformCaps,
    prev_cpu: Option<&'a cpu::CpuCounters>,
    cpu_seeding: CpuSeeding,
    cache: &'a IndexCache,
}

impl<'a, R: SnmpReader> ResourceReader<'a, R> {
    pub fn new(
        reader: &'a R,
        plan: &'a ResolvedCollectPlan,
        caps: PlatformCaps,
        prev_cpu: Option<&'a cpu::CpuCounters>,
        cpu_seeding: CpuSeeding,
        cache: &'a IndexCache,
    ) -> Self {
        Self {
            reader,
            plan,
            caps,
            prev_cpu,
            cpu_seeding,
            cache,
        }
    }

    /// 组装候选执行入参。
    fn args<'b>(
        &'b self,
        candidate: &'b Candidate,
        selection: Option<&'b FamilySelection>,
    ) -> ExecArgs<'a, 'b, R> {
        ExecArgs {
            reader: self.reader,
            candidate,
            selection,
            prev_cpu: self.prev_cpu,
            cache: self.cache,
        }
    }

    /// CPU 读数（族 pick 已聚合）。
    pub async fn cpu(&self) -> Vec<CpuReading> {
        let resolved = self.plan.family(Family::Cpu);
        for (idx, candidate) in resolved.candidates.iter().enumerate() {
            if is_hr_processor_candidate(candidate) {
                self.cache.mark_hr_processor_attempted();
            }
            if self.gated(candidate) {
                continue;
            }
            let cached = self.cached(idx, Family::Cpu);
            match cpu::exec(self.args(candidate, cached.as_deref())).await {
                Ok((rows, cached_rows)) => {
                    self.store(Family::Cpu, idx, cached_rows);
                    return aggregate(resolved.pick, rows, |r| r.usage_pct);
                }
                Err(failure) => {
                    if !self.on_failure(Family::Cpu, idx, CachePresence::of(&cached), failure) {
                        return Vec::new();
                    }
                }
            }
        }
        Vec::new()
    }

    /// 内存读数（首个成功候选；多行读数（实体多 DIMM）按使用率最高保留为主读数）。
    pub async fn mem(&self) -> Option<MemReading> {
        let resolved = self.plan.family(Family::Mem);
        for (idx, candidate) in resolved.candidates.iter().enumerate() {
            if self.gated(candidate) {
                continue;
            }
            let cached = self.cached(idx, Family::Mem);
            match mem::exec(self.args(candidate, cached.as_deref())).await {
                Ok((mut readings, cached_rows)) => {
                    self.store(Family::Mem, idx, cached_rows);
                    readings.sort_by(|a, b| {
                        b.usage_percent
                            .unwrap_or(f64::NEG_INFINITY)
                            .total_cmp(&a.usage_percent.unwrap_or(f64::NEG_INFINITY))
                    });
                    return readings.into_iter().next();
                }
                Err(failure) => {
                    if !self.on_failure(Family::Mem, idx, CachePresence::of(&cached), failure) {
                        return None;
                    }
                }
            }
        }
        None
    }

    /// 温度读数（全部有效行；族 pick=max 时取最热一行）。
    pub async fn temp(&self) -> Vec<TempReading> {
        let resolved = self.plan.family(Family::Temp);
        for (idx, candidate) in resolved.candidates.iter().enumerate() {
            if self.gated(candidate) {
                continue;
            }
            let cached = self.cached(idx, Family::Temp);
            match temp::exec(self.args(candidate, cached.as_deref())).await {
                Ok((rows, cached_rows)) => {
                    self.store(Family::Temp, idx, cached_rows);
                    return aggregate(resolved.pick, rows, |r| r.celsius);
                }
                Err(failure) => {
                    if !self.on_failure(Family::Temp, idx, CachePresence::of(&cached), failure) {
                        return Vec::new();
                    }
                }
            }
        }
        Vec::new()
    }

    /// 存储读数（全部有效磁盘行）。
    pub async fn storage(&self) -> Vec<MemReading> {
        let resolved = self.plan.family(Family::Storage);
        for (idx, candidate) in resolved.candidates.iter().enumerate() {
            if self.gated(candidate) {
                continue;
            }
            let cached = self.cached(idx, Family::Storage);
            match storage::exec(self.args(candidate, cached.as_deref())).await {
                Ok((rows, cached_rows)) => {
                    self.store(Family::Storage, idx, cached_rows);
                    return rows;
                }
                Err(failure) => {
                    if !self.on_failure(Family::Storage, idx, CachePresence::of(&cached), failure) {
                        return Vec::new();
                    }
                }
            }
        }
        Vec::new()
    }

    /// 传感器读数（全部有效行）。sensors 按类型合并：专用 fan 候选成功后
    /// 仍允许通用 ENTITY-SENSOR 提供电压/温度等其他类型，每种类型只取
    /// 第一个成功候选，避免一个 fan 表遮蔽整族其他传感器。
    pub async fn sensors(&self) -> Vec<SensorReading> {
        // 上一轮遗留的共享样本不得跨轮使用；本轮全类型发现成功时会重新写入。
        self.cache.take_entity_sensors();
        let resolved = self.plan.family(Family::Sensors);
        let mut readings = Vec::new();
        let mut covered = BTreeSet::new();
        for (idx, candidate) in resolved.candidates.iter().enumerate() {
            if candidate.sensor.is_some_and(|kind| covered.contains(&kind)) || self.gated(candidate)
            {
                continue;
            }
            let cached = self.cached(idx, Family::Sensors);
            match sensors::exec(self.args(candidate, cached.as_deref())).await {
                Ok((rows, cached_rows)) => {
                    self.store(Family::Sensors, idx, cached_rows);
                    // 同一候选可返回多个同类行（多个风扇/电压），全部保留；
                    // 已被前一候选接管的类型（如厂商 fan 后的通用 fan）整体跳过。
                    let accepted: BTreeSet<_> = rows
                        .iter()
                        .map(|row| row.kind)
                        .filter(|kind| !covered.contains(kind))
                        .collect();
                    readings.extend(rows.into_iter().filter(|row| accepted.contains(&row.kind)));
                    covered.extend(accepted);
                }
                Err(failure) => {
                    if !self.on_failure(Family::Sensors, idx, CachePresence::of(&cached), failure) {
                        return readings;
                    }
                }
            }
        }
        readings
    }

    // ── 驱动辅助 ──

    /// 趋势核数的按需补充：UCD 计数器候选成功时 CPU 族不会走到 hrProcessor
    /// 候选，此时才额外读一次同一 OID；CPU 族已尝试过则不重复 walk。
    pub async fn ensure_hr_processor_cores(&self) -> Option<u64> {
        if let Some(cores) = self.cache.hr_processor_cores() {
            return Some(cores);
        }
        if self.cache.hr_processor_attempted() {
            return None;
        }
        let resolved = self.plan.family(Family::Cpu);
        let (idx, candidate) = resolved
            .candidates
            .iter()
            .enumerate()
            .find(|(_, candidate)| {
                is_hr_processor_candidate(candidate) && !self.gated(candidate)
            })?;
        self.cache.mark_hr_processor_attempted();
        let cached = self.cached(idx, Family::Cpu);
        if let Ok((rows, cached_rows)) = cpu::exec(self.args(candidate, cached.as_deref())).await {
            self.store(Family::Cpu, idx, cached_rows);
            let cores = rows.len() as u64;
            self.cache.set_hr_processor_cores(cores);
            return Some(cores);
        }
        None
    }

    /// 门控：能力缺失（已知不可用，跳过而非空走）；需要上一轮状态而当前
    /// 没有且不允许播种时跳过（计数器候选在趋势路径允许先播种基线）。
    fn gated(&self, candidate: &Candidate) -> bool {
        candidate
            .require_caps
            .iter()
            .any(|cap| !self.caps.has(*cap))
            || (candidate.require_prev
                && self.prev_cpu.is_none()
                && self.cpu_seeding == CpuSeeding::SkipWithoutPrevious)
    }

    fn cached(&self, idx: usize, family: Family) -> Option<Arc<FamilySelection>> {
        self.cache.get_for(family, idx)
    }

    /// 缓存写回：仅发现模式产出行缓存的候选入缓存（标量/计数器候选无需缓存，
    /// 空选择入缓存会让下轮误走定向路径）。
    fn store(&self, family: Family, idx: usize, rows: Option<SelectionRows>) {
        if let Some(rows) = rows {
            self.cache.put(
                family,
                FamilySelection {
                    candidate: idx,
                    rows,
                },
            );
        }
    }

    /// 失败处置：返回 true 表示继续试下一候选。Error（超时/不可达）中止
    /// 该族，防止一次故障把全部候选探一遍。
    fn on_failure(
        &self,
        family: Family,
        idx: usize,
        cache_presence: CachePresence,
        failure: CandidateFailure,
    ) -> bool {
        let was_cached = cache_presence == CachePresence::Cached;
        match failure {
            CandidateFailure::Error(msg) => {
                if was_cached {
                    // 定向采样失败说明该候选的行索引已失效（行被删/v1
                    // noSuchName），只丢本候选；其他类型的候选缓存仍有效。
                    self.cache.drop_candidate(family, idx);
                }
                tracing::warn!(
                    "SNMP 采集 {} 候选 {idx} 失败（{msg}），本族中止",
                    family.key()
                );
                false
            }
            CandidateFailure::Empty => {
                if was_cached {
                    // 缓存行全空：索引可能已变，丢弃缓存（本候选重发现/下候选接管）
                    self.cache.drop_candidate(family, idx);
                }
                true
            }
            CandidateFailure::Invalid => {
                if was_cached {
                    // 定向采样值长期无效（如行索引漂移/值域变化）：丢弃缓存
                    // 以便下轮重新发现，避免每轮都带着同一份失效索引重试
                    self.cache.drop_candidate(family, idx);
                }
                tracing::debug!(
                    "SNMP 采集 {} 候选 {idx} 数值无效，尝试下一候选",
                    family.key()
                );
                true
            }
            CandidateFailure::Unsupported => {
                tracing::debug!("SNMP 采集 {} 候选 {idx} 不支持，尝试下一候选", family.key());
                true
            }
        }
    }
}

/// 是否为 HOST-RESOURCES hrProcessorLoad 值列候选。
fn is_hr_processor_candidate(candidate: &Candidate) -> bool {
    matches!(&candidate.kind, CandidateKind::Columns(col) if col.oid == crate::core::oids::hr_processor_load())
}

/// pick 行聚合：多索引行 → 单读数（Max/First）。
pub(crate) fn aggregate<T>(pick: Pick, rows: Vec<T>, score: impl Fn(&T) -> f64) -> Vec<T> {
    match pick {
        Pick::Max => rows
            .into_iter()
            .max_by(|a, b| score(a).total_cmp(&score(b)))
            .into_iter()
            .collect(),
        Pick::First => rows.into_iter().take(1).collect(),
    }
}
