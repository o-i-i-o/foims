//! IPMI 实时快照注册表。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use uuid::Uuid;

use foims_ipmi::IpmiLiveSnapshot;

/// 单设备 IPMI 实时快照（设备身份 + 采集结果）。
#[derive(Debug, Clone)]
pub struct IpmiLiveDeviceSnapshot {
    pub device_id: Uuid,
    pub device_name: String,
    pub ip: String,
    pub snapshot: IpmiLiveSnapshot,
}

/// IPMI 实时快照注册表：设备 ID → 最近一次成功快照（结构对齐 [`LiveRegistry`]）。
#[derive(Debug, Default)]
pub struct IpmiLiveRegistry {
    devices: DashMap<Uuid, Arc<IpmiLiveDeviceSnapshot>>,
    /// 写入代数：每次 upsert/remove 自增，SSE 端按变化推送而非空转。
    revision: AtomicU64,
}

impl IpmiLiveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, snapshot: IpmiLiveDeviceSnapshot) {
        self.devices.insert(snapshot.device_id, Arc::new(snapshot));
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// 当前写入代数（只增不减，消费方比对前后值判断是否有更新）。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn get(&self, device_id: Uuid) -> Option<Arc<IpmiLiveDeviceSnapshot>> {
        self.devices
            .get(&device_id)
            .map(|entry| entry.value().clone())
    }

    /// 当前全部快照（按设备 ID 无序）。
    pub fn all(&self) -> Vec<Arc<IpmiLiveDeviceSnapshot>> {
        self.devices
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn remove(&self, device_id: Uuid) {
        if self.devices.remove(&device_id).is_some() {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 清理采集时刻早于 cutoff 的条目；有删除时推进一次写代数。
    pub fn retain_fresh(&self, cutoff: DateTime<Utc>) {
        let before = self.devices.len();
        self.devices
            .retain(|_, snapshot| snapshot.snapshot.collected_at >= cutoff);
        if self.devices.len() != before {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }
}
