//! 候选行选择、行元数据与跨轮资源缓存。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::cpu;
use super::types::{RowIndex, SensorReading};
use crate::vendor::model::{Family, SensorKind};

/// 行级缓存元数据：定向 GET 后仍需要的换算信息。
#[derive(Debug, Clone)]
pub(crate) enum RowMeta {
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
pub(crate) type SelectionRows = BTreeMap<RowIndex, RowMeta>;

/// 单族已选候选：候选下标 + 行索引 → 元数据。
#[derive(Debug, Clone)]
pub(crate) struct FamilySelection {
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
pub(crate) struct EntitySensorSample {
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

    pub(crate) fn drop_candidate(&self, family: Family, candidate: usize) {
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
    pub(crate) fn hr_processor_cores(&self) -> Option<u64> {
        *self
            .hr_processor_cores
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn mark_hr_processor_attempted(&self) {
        *self
            .hr_processor_attempted
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
    }

    pub(crate) fn hr_processor_attempted(&self) -> bool {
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
