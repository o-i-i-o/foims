//! 实时采集订阅登记：把「谁正在看哪些设备」转成每台设备的采样档位。
//!
//! 前端 SSE 连接持有 [`InterestLease`]，每个心跳刷新有效期；租约释放（连接断开）
//! 后自动消失。采集 worker 每轮按 [`LiveInterest::demand_for`] 选择采样范围与间隔，
//! 无人观察的设备回落到低频基线。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use uuid::Uuid;

/// 采样节奏档位。不同观察面的间隔与数据需求必须分开合并：主机列表的
/// 1 秒节奏不能覆盖仪表盘的流量需求，反之亦然。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum LiveCadence {
    #[default]
    Baseline = 0,
    Overview = 1,
    Watch = 2,
    Detail = 3,
}

/// 某台设备当前的合并需求：节奏取最高档，采集范围取各订阅的并集。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveDemand {
    pub cadence: LiveCadence,
    pub traffic: bool,
    pub ports: bool,
    pub sensors: bool,
}

impl LiveDemand {
    /// 仪表盘订阅：列表节奏与流量；设备列表：仅提高采样节奏；
    /// 设备详情：流量、端口与传感器全量采集。
    const OVERVIEW: Self = Self {
        cadence: LiveCadence::Overview,
        traffic: true,
        ports: false,
        sensors: false,
    };
    const WATCH: Self = Self {
        cadence: LiveCadence::Watch,
        traffic: false,
        ports: false,
        sensors: false,
    };
    const DETAIL: Self = Self {
        cadence: LiveCadence::Detail,
        traffic: true,
        ports: true,
        sensors: true,
    };

    fn merge(&mut self, required: Self) {
        self.cadence = self.cadence.max(required.cadence);
        self.traffic |= required.traffic;
        self.ports |= required.ports;
        self.sensors |= required.sensors;
    }
}

/// 一条订阅覆盖的范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterestScope {
    /// 仪表盘：对全部设备生效。
    Dashboard,
    /// 主机列表：只对列出的设备生效。
    Devices,
    /// 单设备详情。
    Detail(Uuid),
}

struct Entry {
    scope: InterestScope,
    devices: HashSet<Uuid>,
    expires: Instant,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<u64, Entry>,
}

/// 进程内实时订阅表。
pub struct LiveInterest {
    inner: Mutex<Inner>,
    next_id: AtomicU64,
    ttl: Duration,
}

impl LiveInterest {
    /// `ttl` 是租约有效期；SSE 每个心跳调用 [`InterestLease::touch`] 续期。
    pub fn new(ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            next_id: AtomicU64::new(0),
            ttl: ttl.max(Duration::from_secs(1)),
        }
    }

    /// 登记一条订阅；返回的租约在 drop 时自动注销。
    pub fn lease(
        self: &Arc<Self>,
        scope: InterestScope,
        devices: impl IntoIterator<Item = Uuid>,
    ) -> InterestLease {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let now = Instant::now();
        let mut inner = self.lock();
        inner.entries.retain(|_, entry| entry.expires > now);
        inner.entries.insert(
            id,
            Entry {
                scope,
                devices: devices.into_iter().collect(),
                expires: now + self.ttl,
            },
        );
        InterestLease {
            registry: Arc::clone(self),
            id,
        }
    }

    /// 某台设备当前的合并采样需求。
    pub fn demand_for(&self, device: Uuid) -> LiveDemand {
        let now = Instant::now();
        let inner = self.lock();
        let mut demand = LiveDemand::default();
        for entry in inner.entries.values() {
            if entry.expires <= now {
                continue;
            }
            match &entry.scope {
                InterestScope::Dashboard => demand.merge(LiveDemand::OVERVIEW),
                InterestScope::Devices => {
                    if entry.devices.contains(&device) {
                        demand.merge(LiveDemand::WATCH);
                    }
                }
                InterestScope::Detail(id) => {
                    if *id == device {
                        demand.merge(LiveDemand::DETAIL);
                    }
                }
            }
        }
        demand
    }

    fn touch(&self, id: u64) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&id) {
            entry.expires = Instant::now() + self.ttl;
        }
    }

    fn release(&self, id: u64) {
        self.lock().entries.remove(&id);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }
}

/// SSE 连接持有的订阅租约。
pub struct InterestLease {
    registry: Arc<LiveInterest>,
    id: u64,
}

impl InterestLease {
    /// 心跳续期；连接断开后由 Drop 注销。
    pub fn touch(&self) {
        self.registry.touch(self.id);
    }
}

impl Drop for InterestLease {
    fn drop(&mut self) {
        self.registry.release(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn demand_priority_and_scope() {
        let interest = Arc::new(LiveInterest::new(Duration::from_secs(30)));
        let target = device(1);
        assert_eq!(interest.demand_for(target), LiveDemand::default());

        let dashboard = interest.lease(InterestScope::Dashboard, std::iter::empty::<Uuid>());
        let overview = interest.demand_for(device(2));
        assert_eq!(overview.cadence, LiveCadence::Overview);
        assert!(overview.traffic);

        let watch = interest.lease(InterestScope::Devices, [target]);
        let merged = interest.demand_for(target);
        assert_eq!(merged.cadence, LiveCadence::Watch);
        assert!(merged.traffic, "列表快节奏不能关掉仪表盘流量");
        assert!(!merged.ports && !merged.sensors);
        assert_eq!(
            interest.demand_for(device(2)).cadence,
            LiveCadence::Overview
        );

        let detail = interest.lease(InterestScope::Detail(target), std::iter::empty::<Uuid>());
        let detailed = interest.demand_for(target);
        assert_eq!(detailed.cadence, LiveCadence::Detail);
        assert!(detailed.traffic && detailed.ports && detailed.sensors);

        drop(detail);
        assert_eq!(interest.demand_for(target).cadence, LiveCadence::Watch);
        drop(watch);
        assert_eq!(interest.demand_for(target).cadence, LiveCadence::Overview);
        drop(dashboard);
        assert_eq!(interest.demand_for(target), LiveDemand::default());
    }

    #[test]
    fn unreferenced_devices_stay_baseline() {
        let interest = Arc::new(LiveInterest::new(Duration::from_secs(30)));
        let _watch = interest.lease(InterestScope::Devices, [device(1)]);
        assert_eq!(interest.demand_for(device(1)).cadence, LiveCadence::Watch);
        assert_eq!(
            interest.demand_for(device(2)).cadence,
            LiveCadence::Baseline
        );
    }
}
