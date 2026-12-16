//! Agent 上报来源的实时快照注册表。
//!
//! Agent 主机没有轮询 worker：上报入库成功后由 ingest 覆盖；以 machine_id
//! 为键使删除主机后的同机首报自愈，不残留旧 host_id 幽灵条目。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use uuid::Uuid;

// Agent 上报实时注册表
//
// Agent 主机无轮询 worker：上报到达即有新读数，ingest 入库成功后覆盖本注册表，
// SSE 下一节拍推送。注册表以 machine_id 为键（而非 host_id）：删除主机后同机
// 首报会以新 monitored_hosts.id 重新注册，同键覆盖使条目自愈，不残留旧 id 幽灵行。

/// 单帧上报的实时读数（入库快照列同源：CPU/内存/磁盘/温度/运行时长/网卡流量合计）。
#[derive(Debug, Clone)]
pub struct AgentLiveSnapshot {
    pub collected_at: DateTime<Utc>,
    pub cpu_usage_pct: Option<f64>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub mem_usage_pct: Option<f64>,
    pub disk_usage_pct: Option<f64>,
    pub temperature_c: Option<f64>,
    pub uptime_secs: Option<i64>,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
}

/// 单主机 Agent 实时快照（主机身份 + 采集结果）。
#[derive(Debug, Clone)]
pub struct AgentLiveDeviceSnapshot {
    /// 告警与列表行的主体（`monitored_hosts.id`），随每次成功上报刷新
    pub host_id: Uuid,
    pub machine_id: String,
    pub device_name: String,
    pub ip: String,
    /// 操作系统名（摘要行 vendor 列的展示来源）
    pub os: String,
    pub snapshot: AgentLiveSnapshot,
}

/// Agent 实时快照注册表：machine_id → 最近一次成功上报的快照
/// （结构对齐 [`LiveRegistry`]；主机删除后 agent 停报的残留条目由消费方
/// 按 `collected_at` 新鲜度过滤，进程重启自然清空）。
#[derive(Debug, Default)]
pub struct AgentLiveRegistry {
    hosts: DashMap<String, Arc<AgentLiveDeviceSnapshot>>,
    /// 写入代数：每次 upsert/remove 自增，SSE 端按变化推送而非空转。
    revision: AtomicU64,
}

impl AgentLiveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 覆盖写入：仅当新快照采集时刻更新时生效（单调合并）。
    ///
    /// 批量入库路径与实时通道并发写同一注册表：实时帧先到、批量帧（同帧
    /// 或更旧）后到的场景下，防止旧帧回退快照。未更新时静默跳过——代数
    /// 不变，SSE 不产生空推送。
    pub fn upsert(&self, snapshot: AgentLiveDeviceSnapshot) {
        let mut replaced = false;
        self.hosts
            .entry(snapshot.machine_id.clone())
            .and_modify(|existing| {
                if snapshot.snapshot.collected_at > existing.snapshot.collected_at {
                    *existing = Arc::new(snapshot.clone());
                    replaced = true;
                }
            })
            .or_insert_with(|| {
                replaced = true;
                Arc::new(snapshot.clone())
            });
        if replaced {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 当前写入代数（只增不减，消费方比对前后值判断是否有更新）。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn get(&self, machine_id: &str) -> Option<Arc<AgentLiveDeviceSnapshot>> {
        self.hosts
            .get(machine_id)
            .map(|entry| entry.value().clone())
    }

    /// 当前全部快照（按 machine_id 无序）。
    pub fn all(&self) -> Vec<Arc<AgentLiveDeviceSnapshot>> {
        self.hosts
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn remove(&self, machine_id: &str) {
        if self.hosts.remove(machine_id).is_some() {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 按 monitored_hosts.id 清理旧主机条目；同机删除后重新注册会使用新
    /// host_id，不能误删新主机刚写入的快照。
    pub fn remove_host(&self, host_id: Uuid) {
        let mut removed = false;
        self.hosts.retain(|_, snapshot| {
            let keep = snapshot.host_id != host_id;
            removed |= !keep;
            keep
        });
        if removed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 清理采集时刻早于 cutoff 的条目；有删除时推进一次写代数。
    pub fn retain_fresh(&self, cutoff: DateTime<Utc>) {
        let before = self.hosts.len();
        self.hosts
            .retain(|_, host| host.snapshot.collected_at >= cutoff);
        if self.hosts.len() != before {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }
}
