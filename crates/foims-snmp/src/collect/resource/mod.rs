//! 资源采集解释器：唯一消费
//! ResolvedCollectPlan 的地方——候选按声明顺序尝试，首个 Success 生效，
//! 空结果继续下一条，Error 中止该族，抽象不可用跳过。
//!
//! 两条调用路径共用本解释器：
//! - 秒级实时（live/collector.rs）：探测期一次全量发现（walk），候选与行索引
//!   缓存进 [`IndexCache`]，此后每轮按缓存定向 GET；缓存失效自动重新发现；
//! - 5 分钟趋势（foims-collect-service snmp_poll）：每轮全新缓存，一遍走完。
//!
//! 候选结果五分类：Success / Empty（walk 无数据，试下一候选）/
//! Invalid（数值无效，试下一候选）/ Unsupported（OID 不支持，试下一候选）/
//! Error（超时/不可达，中止该族——防止一次失败把所有候选探一遍）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_snmp::{Oid, Value, VarBind};
use futures_util::future::join_all;

use crate::core::SnmpGetError;
use crate::core::SnmpReader;
use crate::vendor::PlatformCaps;
use crate::vendor::model::{Candidate, CandidateKind, Column, Family, Pick, SensorKind};
use crate::vendor::registry::ResolvedCollectPlan;

pub mod cpu;
pub mod mem;
pub mod sensors;
pub mod storage;
pub mod temp;
pub mod transform;

// 读数输出

/// CPU 读数。
#[derive(Debug, Clone)]
pub struct CpuReading {
    pub index: String,
    pub usage_pct: f64,
}

/// 内存/存储读数（字节口径）。
#[derive(Debug, Clone, Default)]
pub struct MemReading {
    pub index: String,
    pub name: Option<String>,
    pub used: Option<u64>,
    pub free: Option<u64>,
    pub total: Option<u64>,
    pub usage_percent: Option<f64>,
}

/// 温度读数（摄氏度）。
#[derive(Debug, Clone)]
pub struct TempReading {
    pub index: String,
    pub name: Option<String>,
    pub celsius: f64,
}

/// 传感器读数。
#[derive(Debug, Clone)]
pub struct SensorReading {
    pub index: String,
    pub kind: SensorKind,
    pub name: Option<String>,
    pub value: f64,
    pub unit: &'static str,
}

// 缓存

/// 行级缓存元数据：定向 GET 后仍需要的换算信息。
#[derive(Debug, Clone)]
pub(super) enum RowMeta {
    /// 仅行索引
    Plain,
    /// 该行总量（字节；实体/百分比候选的 size 列缓存）
    Total(u64),
    /// 该行分配单元（hrStorage units 列缓存）
    Units(u64),
    /// 该行传感器标定（ENTITY-SENSOR kind/scale/precision 与静态行名缓存；
    /// 名称缓存避免实时路径每轮重走 entPhysicalName 全表）
    Sensor {
        kind: SensorKind,
        scale: i32,
        precision: i32,
        name: Option<String>,
    },
}

/// 表行完整索引弧。普通 MIB 表只有一个 ifIndex/hrStorageIndex，华为
/// hwFanStatusTable 等厂商表含多个索引列，必须保留完整后缀才能定向 GET。
pub(super) type RowIndex = Vec<u32>;

/// 单族已选候选：候选下标 + 行索引 → 元数据。
#[derive(Debug, Clone)]
pub(super) struct FamilySelection {
    pub candidate: usize,
    pub rows: BTreeMap<RowIndex, RowMeta>,
}

/// 探测期缓存（候选选择 + 行索引），实时路径跨轮复用、趋势路径单轮内复用。
/// 内部可变：所有采集走 &self。
#[derive(Debug, Default)]
pub struct IndexCache {
    /// 行缓存以 `Arc` 共享，键为（族，候选下标）：sensors 可同时保留
    /// 厂商风扇候选与通用全类型候选，不能让后成功者覆盖前者的行索引。
    families: Mutex<BTreeMap<(Family, usize), Arc<FamilySelection>>>,
    /// CPU 计数器差值候选的写回状态（下一轮 diff 的基准，仅趋势路径消费）。
    cpu_counters: Mutex<Option<cpu::CpuCounters>>,
    /// 本轮是否实际执行过 UCD 计数器候选（即使失败）：用于区分“采集失败”
    /// 与“当前 profile 没有该候选”，前者应保留上一轮基线。
    cpu_counter_attempted: Mutex<bool>,
    /// 本轮 hrProcessorLoad 候选的有效行数，供趋势核数避免重复 walk。
    hr_processor_cores: Mutex<Option<u64>>,
    /// 本轮是否已尝试（含能力门控跳过）hrProcessorLoad 候选。
    hr_processor_attempted: Mutex<bool>,
    /// sensors 本轮刚发现的 ENTITY-SENSOR 全类型结果，供随后 temp 族复用。
    entity_sensors: Mutex<Option<Arc<EntitySensorSample>>>,
}

/// ENTITY-SENSOR 同轮共享样本：读数与定向采样所需行元数据。
#[derive(Debug)]
pub(super) struct EntitySensorSample {
    pub readings: Vec<SensorReading>,
    pub rows: SelectionRows,
}

impl IndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_families(&self) -> MutexGuard<'_, BTreeMap<(Family, usize), Arc<FamilySelection>>> {
        self.families.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 取指定候选命中的行缓存：一次加锁内完成比对，命中仅克隆 `Arc`，
    /// 不再深拷贝整族行表。
    pub(super) fn get_for(&self, family: Family, candidate: usize) -> Option<Arc<FamilySelection>> {
        self.lock_families().get(&(family, candidate)).cloned()
    }

    pub(super) fn put(&self, family: Family, selection: FamilySelection) {
        let candidate = selection.candidate;
        self.lock_families()
            .insert((family, candidate), Arc::new(selection));
    }

    fn drop_candidate(&self, family: Family, candidate: usize) {
        self.lock_families().remove(&(family, candidate));
    }

    /// 取出并清空 CPU 计数器写回状态，同时返回本轮是否尝试过计数器候选。
    pub fn take_cpu_counter_result(&self) -> (bool, Option<cpu::CpuCounters>) {
        let mut counters = self
            .cpu_counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut attempted = self
            .cpu_counter_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let result = (*attempted, counters.take());
        *attempted = false;
        result
    }

    pub(super) fn mark_cpu_counter_attempted(&self) {
        let mut attempted = self
            .cpu_counter_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *attempted = true;
    }

    pub(super) fn set_cpu_counters(&self, counters: cpu::CpuCounters) {
        *self
            .cpu_counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(counters);
    }

    /// 读取本轮已采集的 hrProcessorLoad 有效行数。
    fn hr_processor_cores(&self) -> Option<u64> {
        *self
            .hr_processor_cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn mark_hr_processor_attempted(&self) {
        *self
            .hr_processor_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
    }

    fn hr_processor_attempted(&self) -> bool {
        *self
            .hr_processor_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn set_hr_processor_cores(&self, cores: u64) {
        *self
            .hr_processor_cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(cores);
    }

    /// 新一轮资源采集前清除上一轮的核数观测。
    pub fn clear_hr_processor_cores(&self) {
        *self
            .hr_processor_cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self
            .hr_processor_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = false;
    }

    pub(super) fn take_entity_sensors(&self) -> Option<Arc<EntitySensorSample>> {
        self.entity_sensors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub(super) fn set_entity_sensors(&self, sample: Arc<EntitySensorSample>) {
        *self
            .entity_sensors
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(sample);
    }
}

// 解释器入口

/// 解释器入口：绑定 reader、解析后计划与运行上下文。
/// `prev_cpu` 为上一轮 UCD 计数器（趋势路径传入）。
/// `seed_cpu` 表示无上一轮计数器时是否允许计数器候选先采集并写回基线
/// （趋势路径 true；实时路径无跨轮差值消费，false 以避免每轮重复 GET）。
pub struct ResourceReader<'a, R: SnmpReader> {
    reader: &'a R,
    plan: &'a ResolvedCollectPlan,
    caps: PlatformCaps,
    prev_cpu: Option<&'a cpu::CpuCounters>,
    seed_cpu: bool,
    cache: &'a IndexCache,
}

impl<'a, R: SnmpReader> ResourceReader<'a, R> {
    pub fn new(
        reader: &'a R,
        plan: &'a ResolvedCollectPlan,
        caps: PlatformCaps,
        prev_cpu: Option<&'a cpu::CpuCounters>,
        seed_cpu: bool,
        cache: &'a IndexCache,
    ) -> Self {
        Self {
            reader,
            plan,
            caps,
            prev_cpu,
            seed_cpu,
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
                    if !self.on_failure(Family::Cpu, idx, cached.is_some(), failure) {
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
                    if !self.on_failure(Family::Mem, idx, cached.is_some(), failure) {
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
                    if !self.on_failure(Family::Temp, idx, cached.is_some(), failure) {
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
                    if !self.on_failure(Family::Storage, idx, cached.is_some(), failure) {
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
                    if !self.on_failure(Family::Sensors, idx, cached.is_some(), failure) {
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
            || (candidate.require_prev && self.prev_cpu.is_none() && !self.seed_cpu)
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
        was_cached: bool,
        failure: CandidateFailure,
    ) -> bool {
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
fn aggregate<T>(pick: Pick, rows: Vec<T>, score: impl Fn(&T) -> f64) -> Vec<T> {
    match pick {
        Pick::Max => rows
            .into_iter()
            .max_by(|a, b| score(a).total_cmp(&score(b)))
            .into_iter()
            .collect(),
        Pick::First => rows.into_iter().take(1).collect(),
    }
}

// 执行器公共协议

/// 候选失败分类。
#[derive(Debug, PartialEq)]
pub(super) enum CandidateFailure {
    /// walk 无数据 / 候选行全空
    Empty,
    /// 数值全部无效（变换后过滤掉）
    Invalid,
    /// OID 无响应（设备不支持该 MIB）
    Unsupported,
    /// 超时/网络/协议错误——中止该族
    Error(String),
}

/// 行缓存元数据表（发现模式的产物；None = 该候选无需缓存）。
pub(super) type SelectionRows = BTreeMap<RowIndex, RowMeta>;

/// 执行器输出：读数 + 可选行缓存元数据。FamilySelection（含候选下标）
/// 由驱动层组装。
pub(super) type ExecOutput<T> = Result<(Vec<T>, Option<SelectionRows>), CandidateFailure>;

/// 执行器入参：reader + 候选 + 缓存选择（None = 发现模式，Some = 定向采样）。
pub(super) struct ExecArgs<'r, 'c, R: SnmpReader> {
    pub reader: &'r R,
    pub candidate: &'c Candidate,
    /// Some → 按缓存行定向 GET；None → 全量发现
    pub selection: Option<&'c FamilySelection>,
    /// 上一轮 UCD 计数器（counters 候选用）
    pub prev_cpu: Option<&'r cpu::CpuCounters>,
    /// 缓存句柄（counters 候选写回新计数器）
    pub cache: &'r IndexCache,
}

/// 响应值过滤：异常值（noSuchObject/noSuchInstance 等）视为无数据。
pub(super) fn varbind_value(vb: &VarBind) -> Option<Value> {
    (!vb.value.is_exception()).then(|| vb.value.clone())
}

/// 响应值文本（探测比对 / 行名 / 状态映射用）。
pub(super) fn varbind_text(value: &Value) -> Option<String> {
    match value {
        Value::OctetString(s) => Some(String::from_utf8_lossy(s).trim().to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Counter32(v) | Value::Gauge32(v) | Value::UInteger32(v) | Value::TimeTicks(v) => {
            Some(v.to_string())
        }
        Value::Counter64(v) => Some(v.to_string()),
        Value::ObjectIdentifier(o) => Some(o.to_string()),
        Value::IpAddress(v) => Some(v.iter().map(u8::to_string).collect::<Vec<_>>().join(".")),
        _ => None,
    }
}

/// 数值提取：有符号（温度可能为负）优先，其次无符号计数。
pub(super) fn numeric(value: &Value) -> Option<f64> {
    value
        .as_i32()
        .map(f64::from)
        .or_else(|| value.as_u64().map(|v| v as f64))
}

/// 无符号提取（计数器/总量列）。
pub(super) fn numeric_u64(value: &Value) -> Option<u64> {
    value.as_u64()
}

// 共享 IO 原语

/// 单弧索引 walk（容错版）：walk 失败记告警并返回空映射，供辅助列使用
/// （辅助列缺失只降级对应字段，不中止候选）。
pub(crate) async fn walk_indexed_column<R: SnmpReader>(
    reader: &R,
    base: &Oid,
) -> BTreeMap<RowIndex, Value> {
    match walk_indexed_column_checked(reader, base).await {
        Ok(rows) => rows,
        Err(CandidateFailure::Error(e)) => {
            tracing::warn!("SNMP walk 失败，按空结果处理: oid={base}, error={e}");
            BTreeMap::new()
        }
        Err(_) => BTreeMap::new(),
    }
}

/// 单弧索引 walk（校验版）：walk 失败返回 [`CandidateFailure::Error`]，
/// 供主值列使用——区分「空表」与「采集失败」，避免截断/失败被当作空集。
pub(super) async fn walk_indexed_column_checked<R: SnmpReader>(
    reader: &R,
    base: &Oid,
) -> Result<BTreeMap<RowIndex, Value>, CandidateFailure> {
    let varbinds = reader.walk(base).await.map_err(CandidateFailure::Error)?;
    let mut rows = BTreeMap::new();
    for vb in varbinds {
        let Some(value) = varbind_value(&vb) else {
            continue;
        };
        let Some(index) = index_after(&vb.oid, base) else {
            continue;
        };
        rows.insert(index, value);
    }
    Ok(rows)
}

/// 标量 GET（OID 已含实例后缀）。
pub(crate) async fn get_one<R: SnmpReader>(reader: &R, oid: &Oid) -> Option<Value> {
    let binds = reader.get_many(std::slice::from_ref(oid)).await.ok()?;
    binds.first().and_then(varbind_value)
}

/// 标量 GET（校验版）：传输失败返回 Error；设备明确不返回该 OID 时为 None。
pub(super) async fn get_one_checked<R: SnmpReader>(
    reader: &R,
    oid: &Oid,
) -> Result<Option<Value>, CandidateFailure> {
    let binds = reader
        .get_many(std::slice::from_ref(oid))
        .await
        .map_err(CandidateFailure::Error)?;
    Ok(binds.first().and_then(varbind_value))
}

/// 行索引的稳定展示形式：单索引仍为 "1"，复合索引为 "30.1"。
pub(super) fn row_index_text(index: &[u32]) -> String {
    index
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// base + 完整行索引 → 实例 OID。
pub(super) fn child_oid(base: &Oid, index: &[u32]) -> Oid {
    let mut arcs = base.arcs().to_vec();
    arcs.extend_from_slice(index);
    Oid::new(arcs)
}

/// 响应 OID 相对 base 的完整索引后缀；复合索引保留全部弧。
pub(super) fn index_after(response: &Oid, base: &Oid) -> Option<RowIndex> {
    let base_arcs = base.arcs();
    let arcs = response.arcs();
    (arcs.len() > base_arcs.len() && arcs.starts_with(base_arcs))
        .then(|| arcs[base_arcs.len()..].to_vec())
}

/// 单块隔离 GET：块内任一 OID 触发代理错误状态时二分重试定位并剔除该
/// OID（v1 设备单行缺失不再中止整族）；剔除以 debug
/// 留痕。返回（响应 varbind，剔除数）。
async fn get_many_isolated<R: SnmpReader>(
    reader: &R,
    oids: &[Oid],
) -> Result<(Vec<async_snmp::VarBind>, usize), CandidateFailure> {
    match reader.get_many_classified(oids).await {
        Ok(binds) => Ok((binds, 0)),
        Err(SnmpGetError::Transport(detail)) => Err(CandidateFailure::Error(detail)),
        Err(SnmpGetError::Protocol(detail)) => {
            if let [oid] = oids {
                tracing::debug!(oid = %oid, error = %detail, "SNMP 定向 GET 单 OID 被代理拒绝，剔除该行");
                return Ok((Vec::new(), 1));
            }
            let (left, right) = oids.split_at(oids.len() / 2);
            // 递归 async fn 需装箱定尺寸
            let left = Box::pin(get_many_isolated(reader, left));
            let right = Box::pin(get_many_isolated(reader, right));
            let (mut binds, mut skipped) = left.await?;
            let (right_binds, right_skipped) = right.await?;
            binds.extend(right_binds);
            skipped += right_skipped;
            Ok((binds, skipped))
        }
    }
}

/// 批量定向 GET：列（OID + 是否表列）× 行索引 → 实例值表（键为
/// (列下标, 行索引)）。表列拼子实例 OID；标量列（`indexed = false`）直取
/// 原始 OID——标量 OID 被拼上行索引会采到不存在的实例。
///
/// 全部实例都被代理拒绝时返回 Empty（该候选无数据，交后续候选），
/// 传输失败返回 Error。
pub(super) async fn get_rows<R: SnmpReader>(
    reader: &R,
    columns: &[(Oid, bool)],
    indexes: impl Iterator<Item = RowIndex>,
) -> Result<BTreeMap<(usize, RowIndex), Value>, CandidateFailure> {
    let mut pairs: Vec<((usize, RowIndex), Oid)> = Vec::new();
    for index in indexes {
        for (ci, (base, indexed)) in columns.iter().enumerate() {
            let oid = if *indexed {
                child_oid(base, &index)
            } else {
                base.clone()
            };
            pairs.push(((ci, index.clone()), oid));
        }
    }
    // 分块并发：库层 get_many 会按单请求上限把 OID 串行切片，行数多时
    // 单轮采样被拖到秒级。按实时采集同口径分块并并发下发（各块不相交）。
    let batches = join_all(
        pairs
            .chunks(crate::live::MAX_OIDS_PER_REQUEST)
            .map(|chunk| {
                let oids: Vec<Oid> = chunk.iter().map(|(_, oid)| oid.clone()).collect();
                async move {
                    let (binds, skipped) = get_many_isolated(reader, &oids).await?;
                    if skipped > 0 {
                        tracing::debug!(
                            skipped,
                            total = oids.len(),
                            "SNMP 定向采样剔除被代理拒绝的 OID"
                        );
                    }
                    // 按响应 OID 反查实例键：async-snmp 明确不保证响应与
                    // 请求的位置对应（只保留收到顺序），位置 zip 会在多列
                    // 或代理重排时把值错配到其他列/行。
                    let mut out = Vec::with_capacity(binds.len());
                    for vb in binds {
                        if let Some((key, _)) = chunk.iter().find(|(_, oid)| oid == &vb.oid) {
                            out.push((key.clone(), vb));
                        }
                    }
                    Ok::<_, CandidateFailure>((out, skipped, oids.len()))
                }
            }),
    )
    .await;
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    let mut skipped = 0usize;
    for batch in batches {
        let (batch_out, batch_skipped, batch_total) = batch?;
        total += batch_total;
        skipped += batch_skipped;
        for (key, vb) in batch_out {
            if let Some(value) = varbind_value(&vb) {
                out.insert(key, value);
            }
        }
    }
    if out.is_empty() && skipped == total {
        return Err(CandidateFailure::Empty);
    }
    Ok(out)
}

/// 值列执行骨架：定向 GET 缓存行 → 全量 walk / 标量 GET，产出读数。
///
/// cpu / temp / sensors 共用同一骨架，`to_reading` 只负责列语义变换
///（百分比/摄氏度/传感器换算）。skip 过滤按值文本维度（值列无行名）。
pub(super) async fn exec_value_column<R, T, F>(
    args: ExecArgs<'_, '_, R>,
    col: &Column,
    to_reading: F,
) -> ExecOutput<T>
where
    R: SnmpReader,
    F: Fn(RowIndex, Value) -> Option<T>,
{
    // 定向采样：缓存行索引 GET（行名不重采）
    if let Some(selection) = args.selection {
        let values = get_rows(
            args.reader,
            &[(col.oid.clone(), col.indexed)],
            selection.rows.keys().cloned(),
        )
        .await?;
        let readings: Vec<_> = values
            .into_iter()
            .filter_map(|((_, index), value)| to_reading(index, value))
            .collect();
        if readings.is_empty() {
            return Err(CandidateFailure::Empty);
        }
        return Ok((readings, None));
    }

    if col.indexed {
        let rows = walk_indexed_column_checked(args.reader, &col.oid).await?;
        if rows.is_empty() {
            return Err(CandidateFailure::Empty);
        }
        let mut readings = Vec::new();
        let mut cached = SelectionRows::new();
        for (index, value) in rows {
            // skip 过滤（value 维度，值列无行名）
            if transform::skip_hit(
                &args.candidate.skip,
                None,
                Some(value.to_string()).as_deref(),
            ) {
                continue;
            }
            cached.insert(index.clone(), RowMeta::Plain);
            if let Some(reading) = to_reading(index, value) {
                readings.push(reading);
            }
        }
        if readings.is_empty() {
            return Err(CandidateFailure::Invalid);
        }
        Ok((readings, Some(cached)))
    } else {
        let Some(value) = get_one(args.reader, &col.oid).await else {
            return Err(CandidateFailure::Unsupported);
        };
        let Some(reading) = to_reading(vec![0], value) else {
            return Err(CandidateFailure::Invalid);
        };
        Ok((vec![reading], None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick聚合_max_first() {
        let rows = vec![1.0, 5.0, 3.0];
        let got = aggregate(Pick::Max, rows.clone(), |v| *v);
        assert_eq!(got, vec![5.0]);
        let got = aggregate(Pick::First, rows.clone(), |v| *v);
        assert_eq!(got, vec![1.0]);
    }

    #[test]
    fn index提取() {
        let base = Oid::new([1, 3, 6, 1, 2, 1, 25, 3, 3, 1, 2]);
        let resp = Oid::new([1, 3, 6, 1, 2, 1, 25, 3, 3, 1, 2, 768]);
        assert_eq!(index_after(&resp, &base), Some(vec![768]));
        assert_eq!(index_after(&base, &base), None);
        let composite = Oid::new([1, 3, 6, 1, 4, 1, 2011, 5, 25, 31, 1, 1, 10, 1, 5, 30, 1]);
        let fan_speed = Oid::new([1, 3, 6, 1, 4, 1, 2011, 5, 25, 31, 1, 1, 10, 1, 5]);
        assert_eq!(index_after(&composite, &fan_speed), Some(vec![30, 1]));
    }
}
