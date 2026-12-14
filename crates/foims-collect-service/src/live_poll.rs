//! SNMP 设备实时采集（秒级定向 GET，内存快照，不落库）。
//!
//! 与 [`crate::snmp_poll`] 的 5 分钟全量轮询互补：
//! - 全量轮询负责趋势落库（monitored_hosts / host_metrics_history）；
//! - 本模块按设备探测出的厂商 profile 只 GET 必需 OID（接口状态、64 位流量
//!   计数器、CPU/内存/温度），结果写入 [`LiveRegistry`] 供实时展示与 Top 榜，
//!   不写指标表；秒级读数就地进 [`crate::alert_episode`] 的告警评估，使告警
//!   延迟与展示同量级。
//!
//! 调度模型：每台设备一个常驻 worker（会话复用，v3 只做一次引擎发现），
//! 启动时按设备序号在采样间隔内错峰；全局信号量限制同时在途的设备数；
//! 单轮无响应即丢弃会话并指数退避（上限 `max_backoff_secs`），恢复后回到
//! 正常间隔。设备清单每 [`DEVICE_RELOAD_SECS`] 重载一次，新增/删除/凭据
//! 变更通过重起对应 worker 生效。
//!
//! 快照语义：只在设备有响应时覆盖注册表；不可达期间保留最后一份成功快照，
//! 消费方以 `snapshot.collected_at` 判断新鲜度，不要仅凭条目存在判定在线。
//!
//! 文件末尾另承载 Agent 上报来源的实时注册表（[`AgentLiveRegistry`]）：
//! 无采集 worker，写入方为 [`crate::ingest`]（合法上报入库成功即覆盖），
//! 与 SNMP/IPMI 快照并入同一 SSE/列表载荷按 `source` 区分。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_snmp::Client;
use async_snmp::transport::UdpHandle;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use tokio::task::JoinHandle;
use uuid::Uuid;

use foims_common::config::IpmiLiveConfig;
use foims_common::config::SnmpLiveConfig;
use foims_ipmi::{IpmiLiveSnapshot, IpmiParams};
use foims_snmp::core::SnmpParams;
use foims_snmp::live::{LiveCollector, LiveSampleSpec, LiveSnapshot, MAX_OIDS_PER_REQUEST, probe};

use crate::alert_episode::{AlertRuntime, HostRef};
use crate::alerts::MetricValues;
use crate::ipmi_poll::{
    IpmiDeviceRow, collect_device, ensure_ipmi_host_present, ipmi_machine_id, load_ipmi_devices,
    load_ipmi_host_id,
};
use crate::live_interest::{LiveCadence, LiveDemand, LiveInterest};
use crate::metrics_aggregator::MetricsAggregator;
use crate::snmp_poll::{
    SnmpDeviceRow, ensure_snmp_host_present, load_snmp_devices, load_snmp_host_id, snmp_machine_id,
};

/// 设备清单重载周期：新增/删除/凭据变更最迟在此时长内生效。
const DEVICE_RELOAD_SECS: u64 = 60;
/// 最后成功快照的最长保留时间：不可达时仍展示旧值，但删除主机/长期离线
/// 留下的内存条目不会永久驻留；消费方仍应先检查 collected_at 新鲜度。
pub(crate) const LIVE_SNAPSHOT_TTL_SECS: i64 = 86_400;

/// 单设备实时快照（设备身份 + 采集结果）。
#[derive(Debug, Clone)]
pub struct LiveDeviceSnapshot {
    pub device_id: Uuid,
    pub device_name: String,
    pub ip: String,
    pub snapshot: LiveSnapshot,
}

/// 实时快照注册表：设备 ID → 最近一次成功快照。
///
/// 只驻留内存，进程重启后由 worker 重新填充；写入方为各设备 worker，
/// 读取方为实时展示/Top 榜（后续阶段接入 SSE 与 HTTP）。
#[derive(Debug, Default)]
pub struct LiveRegistry {
    devices: DashMap<Uuid, Arc<LiveDeviceSnapshot>>,
    /// 写入代数：每次 upsert/remove 自增，SSE 端按变化推送而非空转。
    revision: AtomicU64,
}

impl LiveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, snapshot: LiveDeviceSnapshot) {
        self.devices.insert(snapshot.device_id, Arc::new(snapshot));
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// 当前写入代数（只增不减，消费方比对前后值判断是否有更新）。
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn get(&self, device_id: Uuid) -> Option<Arc<LiveDeviceSnapshot>> {
        self.devices
            .get(&device_id)
            .map(|entry| entry.value().clone())
    }

    /// 当前全部快照（按设备 ID 无序）。
    pub fn all(&self) -> Vec<Arc<LiveDeviceSnapshot>> {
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

/// 启动 SNMP 实时采集（`enabled = false` 时不启动）。
///
/// `registry` 由调用方持有用于后续查询；本函数启动的常驻 supervisor 与
/// 各设备 worker 也各持一份引用，调用方丢弃句柄不影响采集。
/// `alerts` 为告警 episode 运行时：设备每轮成功采样后就地评估 cpu/内存/温度
/// （磁盘只有 5 分钟全量轮询有读数，交由兜底扫描维护）。
pub fn start_live_poller(
    pool: PgPool,
    config: SnmpLiveConfig,
    registry: Arc<LiveRegistry>,
    alerts: Arc<AlertRuntime>,
    metrics: Arc<MetricsAggregator>,
    interest: Arc<LiveInterest>,
    shutdown: ShutdownReceiver<()>,
) {
    if !config.enabled {
        return;
    }
    tokio::spawn(run_supervisor(
        pool, config, registry, alerts, metrics, interest, shutdown,
    ));
}

/// 事件循环状态：跨轮保留的会话、profile 与采样节拍。
struct WorkerState {
    client: Option<Client<UdpHandle>>,
    collector: Option<LiveCollector>,
    last_probe: Option<Instant>,
    timeout: Duration,
}

/// 单个设备 worker 的不可变上下文。
struct WorkerContext {
    device_id: Uuid,
    /// 告警 episode 主体（`monitored_hosts.id`），与设备 id 不同源
    host_id: Uuid,
    device_name: String,
    ip: String,
    /// 实时流量采集端口名（未配置时采集器回落首端口）
    monitor_if: Option<String>,
    params: SnmpParams,
    config: SnmpLiveConfig,
    registry: Arc<LiveRegistry>,
    alerts: Arc<AlertRuntime>,
    /// 指标降采样聚合器（5min 桶趋势层，秒级读数喂入）
    metrics: Arc<MetricsAggregator>,
    semaphore: Arc<Semaphore>,
    initial_delay: Duration,
    interest: Arc<LiveInterest>,
}

/// 已启动 worker 的句柄：凭据/地址/主机行变化时用于比对与重启。
struct WorkerHandle {
    params: SnmpParams,
    /// 展示/告警 HostRef 使用的设备名：改名后重启 worker 刷新上下文。
    device_name: String,
    monitor_if: Option<String>,
    /// 告警主体 id：删除主机行后重建会得到新 id，必须让旧 worker 重启，
    /// 否则指标/告警会继续写入已失效的 agent_id。
    host_id: Uuid,
    task: JoinHandle<()>,
}

/// supervisor：周期重载设备清单并按差异增删/重启 worker。
async fn run_supervisor(
    pool: PgPool,
    config: SnmpLiveConfig,
    registry: Arc<LiveRegistry>,
    alerts: Arc<AlertRuntime>,
    metrics: Arc<MetricsAggregator>,
    interest: Arc<LiveInterest>,
    mut shutdown: ShutdownReceiver<()>,
) {
    let semaphore = Arc::new(Semaphore::new(config.max_concurrency.max(1)));
    let mut workers: HashMap<Uuid, WorkerHandle> = HashMap::new();
    let mut started = false;

    loop {
        match load_snmp_devices(&pool).await {
            Ok(rows) => {
                reconcile(
                    &pool,
                    &rows,
                    &config,
                    &SnmpReconcileDeps {
                        registry: &registry,
                        alerts: &alerts,
                        metrics: &metrics,
                        semaphore: &semaphore,
                        interest: &interest,
                    },
                    &mut workers,
                )
                .await;
                if !started {
                    started = true;
                    foims_common::log_info!(
                        "system.snmp_live_started",
                        devices = workers.len(),
                        interval = config.baseline_interval_secs
                    );
                }
            }
            Err(e) => {
                foims_common::log_error!("system.snmp_live_devices_load_failed", error = e);
            }
        }

        tokio::select! {
            _ = shutdown.recv() => break,
            _ = tokio::time::sleep(Duration::from_secs(DEVICE_RELOAD_SECS)) => {}
        }
    }

    for (_, worker) in workers.drain() {
        worker.task.abort();
    }
    foims_common::log_info!("system.snmp_live_stopped");
}

/// SNMP reconcile 依赖束：registry/告警运行时/聚合器/并发许可共享句柄，
/// 收拢函数参数数量。
struct SnmpReconcileDeps<'a> {
    registry: &'a Arc<LiveRegistry>,
    alerts: &'a Arc<AlertRuntime>,
    metrics: &'a Arc<MetricsAggregator>,
    semaphore: &'a Arc<Semaphore>,
    interest: &'a Arc<LiveInterest>,
}

/// 对比数据库设备清单与运行中的 worker：新增/变更重启，删除清理。
async fn reconcile(
    pool: &PgPool,
    rows: &[SnmpDeviceRow],
    config: &SnmpLiveConfig,
    deps: &SnmpReconcileDeps<'_>,
    workers: &mut HashMap<Uuid, WorkerHandle>,
) {
    let total = rows.len();
    let mut seen = HashSet::with_capacity(total);

    for (index, row) in rows.iter().enumerate() {
        let device_id = row.device.id;
        seen.insert(device_id);

        // 告警 episode 以监控主机行为主体：基线行缺失时补建并即刻回填 id，
        // 使新配置 SNMP 的设备首轮就进入采集与告警，不必等 5 分钟轮询
        let host_id = match row.host_id {
            Some(id) => id,
            None => {
                ensure_snmp_host_present(
                    pool,
                    &snmp_machine_id(device_id),
                    device_id,
                    &row.device.name,
                    &row.ip,
                )
                .await;
                match load_snmp_host_id(pool, device_id).await {
                    Some(id) => id,
                    None => continue,
                }
            }
        };

        // 参数构造含凭据解密：失败时保留旧 worker（凭据可能只是暂时不可解密），
        // 从未启动过的设备等下一轮重载再试
        let params = match row.device.to_snmp_params_async(&row.ip).await {
            Ok(params) => params,
            Err(e) => {
                tracing::warn!(
                    "SNMP 实时采集参数构造失败: 设备 {}（{device_id}）: {e}",
                    row.device.name
                );
                continue;
            }
        };

        if workers.get(&device_id).is_some_and(|worker| {
            worker.params == params
                && worker.device_name == row.device.name
                && worker.monitor_if == row.monitor_if
                && worker.host_id == host_id
        }) {
            continue;
        }
        if let Some(worker) = workers.remove(&device_id) {
            worker.task.abort();
        }

        let context = WorkerContext {
            device_id,
            host_id,
            device_name: row.device.name.clone(),
            ip: row.ip.clone(),
            monitor_if: row.monitor_if.clone(),
            params: params.clone(),
            config: config.clone(),
            registry: deps.registry.clone(),
            alerts: deps.alerts.clone(),
            metrics: deps.metrics.clone(),
            semaphore: deps.semaphore.clone(),
            initial_delay: stagger_delay(config.baseline_interval_secs.clamp(1, 5), index, total),
            interest: deps.interest.clone(),
        };
        workers.insert(
            device_id,
            WorkerHandle {
                params,
                device_name: row.device.name.clone(),
                monitor_if: row.monitor_if.clone(),
                host_id,
                task: tokio::spawn(run_device_worker(context)),
            },
        );
    }

    workers.retain(|device_id, worker| {
        if seen.contains(device_id) {
            true
        } else {
            worker.task.abort();
            deps.registry.remove(*device_id);
            false
        }
    });
}

/// 错峰延迟：把 `total` 台设备的首轮采集均匀铺在 `interval_secs` 内。
fn stagger_delay(interval_secs: u64, index: usize, total: usize) -> Duration {
    if total <= 1 || index == 0 {
        return Duration::ZERO;
    }
    let slot_millis = interval_secs.max(1).saturating_mul(1000) / total as u64;
    Duration::from_millis(slot_millis.saturating_mul(index as u64))
}

/// 单设备常驻采集循环：每轮先取全局许可，结束后按结果正常间隔或退避休眠。
///
/// 采样档位与间隔由 [`LiveInterest`] 决定：无人观察时走基线，仪表盘/主机列表/
/// 设备详情分别升级到各自档位；休眠期间按秒检查档位变化，用户打开页面后
/// 最多 1 秒内切换到实时档。
///
/// 关闭由 supervisor 统一 abort（sleep/probe/sample 任意点被丢弃都安全）。
async fn run_device_worker(context: WorkerContext) {
    tokio::time::sleep(context.initial_delay).await;

    let baseline = Duration::from_secs(context.config.baseline_interval_secs.max(1));
    let timeout = Duration::from_secs(context.config.timeout_secs.max(1));
    let probe_interval = Duration::from_secs(
        context
            .config
            .inventory_refresh_secs
            .max(context.config.baseline_interval_secs.max(1)),
    );
    let max_backoff = Duration::from_secs(context.config.max_backoff_secs.max(baseline.as_secs()));

    let mut state = WorkerState {
        client: None,
        collector: None,
        last_probe: None,
        timeout,
    };
    let mut backoff = baseline;

    loop {
        let cycle_start = Instant::now();
        let demand = context.interest.demand_for(context.device_id);
        let interval = live_interval(&context.config, demand);
        let spec = live_spec(demand);

        // 索引刷新：网络重建/堆叠变化后 ifIndex 可能重排，重新探测一次
        if state
            .last_probe
            .is_some_and(|at| at.elapsed() >= probe_interval)
        {
            state.collector = None;
        }

        let permit = match context.semaphore.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => return,
        };
        let ok = run_cycle(&context, &mut state, spec).await;
        drop(permit);

        let wait = if ok {
            backoff = interval;
            interval
        } else {
            let wait = backoff;
            backoff = backoff.saturating_mul(2).min(max_backoff);
            wait
        };

        let mut remaining = wait.saturating_sub(cycle_start.elapsed());
        while !remaining.is_zero() {
            let step = remaining.min(Duration::from_secs(1));
            tokio::time::sleep(step).await;
            remaining = remaining.saturating_sub(step);
            // 成功轮次才响应档位变化提前唤醒；失败退避期间保持退避，
            // 避免设备不可达时被页面切换反复触发重连。
            if ok && context.interest.demand_for(context.device_id) != demand {
                break;
            }
        }
    }
}

/// 档位 → 采样间隔。
fn live_interval(config: &SnmpLiveConfig, demand: LiveDemand) -> Duration {
    let secs = match demand.cadence {
        LiveCadence::Baseline => config.baseline_interval_secs,
        LiveCadence::Overview => config.overview_interval_secs,
        LiveCadence::Watch => config.watch_interval_secs,
        LiveCadence::Detail => config.detail_interval_secs,
    };
    Duration::from_secs(secs.max(1))
}

/// 合并后的采集范围：任一观察面需要的数据都不能被另一档位关掉。
fn live_spec(demand: LiveDemand) -> LiveSampleSpec {
    LiveSampleSpec {
        ports: demand.ports,
        traffic: demand.traffic,
        sensors: demand.sensors,
    }
}

/// 执行一轮：按需建连/探测，再按 `spec` 采样并写入注册表；返回本轮是否成功。
async fn run_cycle(context: &WorkerContext, state: &mut WorkerState, spec: LiveSampleSpec) -> bool {
    if state.client.is_none() {
        match connect_live(&context.params, state.timeout).await {
            Ok(client) => {
                tracing::debug!(
                    "SNMP 实时会话已建立: 设备 {}（{}，{}）",
                    context.device_name,
                    context.device_id,
                    context.ip
                );
                state.client = Some(client);
            }
            Err(e) => {
                tracing::debug!(
                    "SNMP 实时会话建立失败: 设备 {}（{}，{}）: {e}",
                    context.device_name,
                    context.device_id,
                    context.ip
                );
                return false;
            }
        }
    }
    let Some(client) = state.client.as_ref() else {
        return false;
    };

    if state.collector.is_none() {
        match probe(client).await {
            Ok(profile) => {
                tracing::debug!(
                    "SNMP 实时 profile 探测完成: 设备 {}（{}）: 品牌 {}, 端口 {}",
                    context.device_name,
                    context.device_id,
                    profile.identity.profile.brand,
                    profile.ports.len()
                );
                let mut collector = LiveCollector::new(profile, context.monitor_if.as_deref());
                collector.detect_counter_width(client).await;
                tracing::debug!(
                    "SNMP 实时采集口确定: 设备 {}（{}）: {:?}, HC={}",
                    context.device_name,
                    context.device_id,
                    collector.monitor_if(),
                    collector.profile().use_hc
                );
                state.collector = Some(collector);
                state.last_probe = Some(Instant::now());
            }
            Err(e) => {
                tracing::debug!(
                    "SNMP 实时 profile 探测失败: 设备 {}（{}，{}）: {e}",
                    context.device_name,
                    context.device_id,
                    context.ip
                );
                return false;
            }
        }
    }

    let Some(collector) = state.collector.as_mut() else {
        return false;
    };
    let snapshot = collector.sample(client, Utc::now(), spec).await;

    if !snapshot.responded {
        tracing::debug!(
            "SNMP 实时采集无响应: 设备 {}（{}，{}）",
            context.device_name,
            context.device_id,
            context.ip
        );
        // 丢弃会话：下一轮重连，重新走 v3 引擎发现
        state.client = None;
        return false;
    }
    // 端口状态全缺说明探测期的 ifIndex 已失效，下一轮重建 profile。
    // 仅在确实读取端口状态的档位判断，避免基线/列表轮次误触发探测。
    if spec.includes_ports()
        && !snapshot.ports.is_empty()
        && snapshot
            .ports
            .iter()
            .all(|port| port.admin_up.is_none() && port.oper_up.is_none())
    {
        tracing::debug!(
            "SNMP 实时端口状态全部缺失，下一轮重新探测: 设备 {}（{}）",
            context.device_name,
            context.device_id
        );
        state.collector = None;
    }

    let cpu_pct = snapshot.cpu_usage_pct;
    let mem_pct = snapshot.mem_usage_pct;
    let temp_c = snapshot.temperature_c;
    // 喂入降采样聚合器（5min 桶趋势层）：秒级读数。实时路径无磁盘读数，
    // disk 恒 null 占位——指纹含 null 值键、null 不进桶，与轮询路径
    //（disk 有值）键集一致、共用同一指纹不拆桶（快照入注册表前完成，
    // snapshot 随后 move）
    context.metrics.ingest(
        context.host_id,
        snapshot.collected_at,
        &serde_json::json!({
            "cpu": cpu_pct,
            "mem": mem_pct,
            "disk": serde_json::Value::Null,
            "temp": temp_c,
            "rx_bps": snapshot.rx_bps,
            "tx_bps": snapshot.tx_bps,
        }),
    );
    context.registry.upsert(LiveDeviceSnapshot {
        device_id: context.device_id,
        device_name: context.device_name.clone(),
        ip: context.ip.clone(),
        snapshot,
    });

    // 告警评估：秒级读数进 episode 运行时（磁盘指标实时路径无读数，置 None
    // 保持既有状态，由兜底扫描按 5 分钟快照维护）；失败在运行时内部记日志
    context
        .alerts
        .evaluate_host(
            &HostRef {
                id: context.host_id,
                hostname: context.device_name.clone(),
                ip: context.ip.clone(),
            },
            MetricValues {
                cpu_pct,
                mem_pct,
                disk_pct: None,
                temp_c,
            },
        )
        .await;
    true
}

/// 建立实时采集会话：超时取实时配置（默认 2s），重传次数与间隔沿用
/// `[snmp].retries`（间隔等于本路径超时，避免拖慢采样周期），
/// 单请求 OID 上限与采集器分块口径一致（IPv6 载荷安全）。
async fn connect_live(params: &SnmpParams, timeout: Duration) -> Result<Client<UdpHandle>, String> {
    foims_snmp::core::open_session_with(params, timeout, Some(MAX_OIDS_PER_REQUEST))
        .await
        .map_err(|e| format!("创建SNMP实时会话失败: {}", e.message().log_string()))
}

// IPMI 实时采集
//
// 与 SNMP 实时路径结构对齐（每设备 worker + 错峰 + 指数退避 + 60s 清单重载），
// 但采集本体是「采样即建会话、结束后关闭」（`collect_device`），无会话/探测
// 复用状态；IPMI 无端口/CPU/内存语义，只就温度读数进告警评估。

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

/// 单个 IPMI 设备 worker 的不可变上下文。
struct IpmiWorkerContext {
    device_id: Uuid,
    /// 告警 episode 主体（`monitored_hosts.id`，source='ipmi' 行）
    host_id: Uuid,
    device_name: String,
    ip: String,
    params: IpmiParams,
    config: IpmiLiveConfig,
    registry: Arc<IpmiLiveRegistry>,
    alerts: Arc<AlertRuntime>,
    /// 指标降采样聚合器（5min 桶趋势层，秒级读数喂入）
    metrics: Arc<MetricsAggregator>,
    semaphore: Arc<Semaphore>,
    initial_delay: Duration,
}

/// 已启动 IPMI worker 的句柄：凭据/地址/主机行变化时用于比对与重启。
struct IpmiWorkerHandle {
    params: IpmiParams,
    /// 展示/告警 HostRef 使用的设备名：改名后重启 worker 刷新上下文。
    device_name: String,
    /// 告警主体 id：主机行重建后必须重启旧 worker（同 SNMP 路径）。
    host_id: Uuid,
    task: JoinHandle<()>,
}

/// 启动 IPMI 实时采集（`enabled = false` 时不启动）。句柄丢弃不影响采集。
pub fn start_ipmi_live_poller(
    pool: PgPool,
    config: IpmiLiveConfig,
    registry: Arc<IpmiLiveRegistry>,
    alerts: Arc<AlertRuntime>,
    metrics: Arc<MetricsAggregator>,
    shutdown: ShutdownReceiver<()>,
) {
    if !config.enabled {
        return;
    }
    tokio::spawn(run_ipmi_supervisor(
        pool, config, registry, alerts, metrics, shutdown,
    ));
}

/// IPMI supervisor：周期重载设备清单并按差异增删/重启 worker。
async fn run_ipmi_supervisor(
    pool: PgPool,
    config: IpmiLiveConfig,
    registry: Arc<IpmiLiveRegistry>,
    alerts: Arc<AlertRuntime>,
    metrics: Arc<MetricsAggregator>,
    mut shutdown: ShutdownReceiver<()>,
) {
    let semaphore = Arc::new(Semaphore::new(config.max_concurrency.max(1)));
    let mut workers: HashMap<Uuid, IpmiWorkerHandle> = HashMap::new();
    let mut started = false;

    loop {
        match load_ipmi_devices(&pool).await {
            Ok(rows) => {
                reconcile_ipmi(
                    &pool,
                    &rows,
                    &config,
                    &IpmiReconcileDeps {
                        registry: &registry,
                        alerts: &alerts,
                        metrics: &metrics,
                        semaphore: &semaphore,
                    },
                    &mut workers,
                )
                .await;
                if !started {
                    started = true;
                    foims_common::log_info!(
                        "system.ipmi_live_started",
                        devices = workers.len(),
                        interval = config.interval_secs
                    );
                }
            }
            Err(e) => {
                foims_common::log_error!("system.ipmi_live_devices_load_failed", error = e);
            }
        }

        tokio::select! {
            _ = shutdown.recv() => break,
            _ = tokio::time::sleep(Duration::from_secs(DEVICE_RELOAD_SECS)) => {}
        }
    }

    for (_, worker) in workers.drain() {
        worker.task.abort();
    }
    foims_common::log_info!("system.ipmi_live_stopped");
}

/// IPMI reconcile 依赖束：registry/告警运行时/聚合器/并发许可共享句柄，
/// 收拢函数参数数量。
struct IpmiReconcileDeps<'a> {
    registry: &'a Arc<IpmiLiveRegistry>,
    alerts: &'a Arc<AlertRuntime>,
    metrics: &'a Arc<MetricsAggregator>,
    semaphore: &'a Arc<Semaphore>,
}

/// 对比数据库 IPMI 设备清单与运行中的 worker：新增/变更重启，删除清理。
async fn reconcile_ipmi(
    pool: &PgPool,
    rows: &[IpmiDeviceRow],
    config: &IpmiLiveConfig,
    deps: &IpmiReconcileDeps<'_>,
    workers: &mut HashMap<Uuid, IpmiWorkerHandle>,
) {
    let total = rows.len();
    let mut seen = HashSet::with_capacity(total);

    for (index, row) in rows.iter().enumerate() {
        let device_id = row.device.id;
        seen.insert(device_id);

        // 告警 episode 以监控主机行为主体：基线行缺失时补建并即刻回填 id
        let host_id = match row.host_id {
            Some(id) => id,
            None => {
                ensure_ipmi_host_present(
                    pool,
                    &ipmi_machine_id(device_id),
                    device_id,
                    &row.device.name,
                    &row.ip,
                )
                .await;
                match load_ipmi_host_id(pool, device_id).await {
                    Some(id) => id,
                    None => continue,
                }
            }
        };

        // 参数构造含凭据解密；未配置（用户名/口令缺失）时清理快照并跳过
        let params = match row.device.to_ipmi_params_async(&row.ip).await {
            Ok(Some(params)) => params,
            Ok(None) => {
                // 凭据被清空：不仅清快照，必须停掉旧 worker，否则会继续用
                // 已失效的参数采集并写入指标/告警
                if let Some(worker) = workers.remove(&device_id) {
                    worker.task.abort();
                }
                deps.registry.remove(device_id);
                continue;
            }
            Err(e) => {
                tracing::warn!(
                    "IPMI 实时采集参数构造失败: 设备 {}（{device_id}）: {e}",
                    row.device.name
                );
                continue;
            }
        };

        if workers.get(&device_id).is_some_and(|worker| {
            worker.params == params
                && worker.device_name == row.device.name
                && worker.host_id == host_id
        }) {
            continue;
        }
        if let Some(worker) = workers.remove(&device_id) {
            worker.task.abort();
        }

        let context = IpmiWorkerContext {
            device_id,
            host_id,
            device_name: row.device.name.clone(),
            ip: row.ip.clone(),
            params: params.clone(),
            config: config.clone(),
            registry: deps.registry.clone(),
            alerts: deps.alerts.clone(),
            metrics: deps.metrics.clone(),
            semaphore: deps.semaphore.clone(),
            initial_delay: stagger_delay(config.interval_secs, index, total),
        };
        workers.insert(
            device_id,
            IpmiWorkerHandle {
                params,
                device_name: row.device.name.clone(),
                host_id,
                task: tokio::spawn(run_ipmi_worker(context)),
            },
        );
    }

    workers.retain(|device_id, worker| {
        if seen.contains(device_id) {
            true
        } else {
            worker.task.abort();
            deps.registry.remove(*device_id);
            false
        }
    });
}

/// 单设备常驻采集循环：每轮先取全局许可，结束后按结果正常间隔或退避休眠。
async fn run_ipmi_worker(context: IpmiWorkerContext) {
    tokio::time::sleep(context.initial_delay).await;

    let interval = Duration::from_secs(context.config.interval_secs.max(1));
    let max_backoff = Duration::from_secs(context.config.max_backoff_secs.max(interval.as_secs()));
    let mut backoff = interval;

    loop {
        let cycle_start = Instant::now();
        let permit = match context.semaphore.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => return,
        };
        let ok = run_ipmi_cycle(&context).await;
        drop(permit);

        let wait = if ok {
            backoff = interval;
            interval
        } else {
            let wait = backoff;
            backoff = backoff.saturating_mul(2).min(max_backoff);
            wait
        };
        tokio::time::sleep(wait.saturating_sub(cycle_start.elapsed())).await;
    }
}

/// 执行一轮：建会话采样（外层 timeout 封顶整个 SDR 枚举），成功则覆盖注册表
/// 并就温度读数进告警评估；失败返回 false（保留上一份成功快照，由退避重试）。
async fn run_ipmi_cycle(context: &IpmiWorkerContext) -> bool {
    let timeout = Duration::from_secs(context.config.timeout_secs.max(1));
    let reading = match tokio::time::timeout(timeout, collect_device(&context.params)).await {
        Ok(Ok(reading)) => reading,
        Ok(Err(e)) => {
            tracing::debug!(
                "IPMI 实时采集失败: 设备 {}（{}，{}）: {e}",
                context.device_name,
                context.device_id,
                context.ip
            );
            return false;
        }
        Err(_) => {
            tracing::debug!(
                "IPMI 实时采集超时: 设备 {}（{}，{}）",
                context.device_name,
                context.device_id,
                context.ip
            );
            return false;
        }
    };

    let temp_c = reading.max_temp;
    let snapshot = IpmiLiveSnapshot::from_reading(&reading, Utc::now());
    // 喂入降采样聚合器（5min 桶趋势层）：IPMI 仅温度读数
    context.metrics.ingest(
        context.host_id,
        snapshot.collected_at,
        &serde_json::json!({ "temp": temp_c }),
    );
    context.registry.upsert(IpmiLiveDeviceSnapshot {
        device_id: context.device_id,
        device_name: context.device_name.clone(),
        ip: context.ip.clone(),
        snapshot,
    });

    // 告警评估：IPMI 仅温度有实时读数，cpu/mem/disk 置 None 保持既有状态
    context
        .alerts
        .evaluate_host(
            &HostRef {
                id: context.host_id,
                hostname: context.device_name.clone(),
                ip: context.ip.clone(),
            },
            MetricValues {
                cpu_pct: None,
                mem_pct: None,
                disk_pct: None,
                temp_c,
            },
        )
        .await;
    true
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(device_id: Uuid) -> LiveDeviceSnapshot {
        LiveDeviceSnapshot {
            device_id,
            device_name: "sw-test".to_string(),
            ip: "192.0.2.1".to_string(),
            snapshot: LiveSnapshot {
                collected_at: Utc::now(),
                brand: "generic".to_string(),
                cpu_usage_pct: None,
                mem_total: None,
                mem_used: None,
                mem_usage_pct: None,
                temperature_c: None,
                sensors: Vec::new(),
                fans_required: false,
                uptime_secs: Some(100),
                monitor_if: None,
                ports: Vec::new(),
                rx_bps: None,
                tx_bps: None,
                responded: true,
                partial: false,
            },
        }
    }

    #[test]
    fn 错峰延迟_均布且不超间隔() {
        assert_eq!(stagger_delay(5, 0, 500), Duration::ZERO);
        assert_eq!(stagger_delay(5, 250, 500), Duration::from_millis(2500));
        assert_eq!(stagger_delay(5, 499, 500), Duration::from_millis(4990));
        assert_eq!(stagger_delay(5, 0, 1), Duration::ZERO);
    }

    #[test]
    fn 注册表_写入读取与删除() {
        let registry = LiveRegistry::new();
        let id = Uuid::new_v4();
        assert!(registry.is_empty());
        registry.upsert(snapshot(id));
        assert_eq!(registry.len(), 1);
        let entry = registry.get(id).expect("刚写入的快照应可读");
        assert_eq!(entry.device_name, "sw-test");
        assert_eq!(
            (Utc::now() - entry.snapshot.collected_at)
                .num_seconds()
                .max(0),
            0
        );
        assert_eq!(registry.all().len(), 1);
        registry.remove(id);
        assert!(registry.is_empty());
        assert!(registry.get(id).is_none());
    }

    /// Agent 注册表按 machine_id 覆盖：同机重注册（新 host_id）不残留旧条目
    #[test]
    fn agent注册表_同机覆盖且代数推进() {
        let registry = AgentLiveRegistry::new();
        let machine_id = "m-1234567890abcdef";
        let mk = |host_id: Uuid, collected_at: DateTime<Utc>| AgentLiveDeviceSnapshot {
            host_id,
            machine_id: machine_id.to_string(),
            device_name: "web-01".to_string(),
            ip: "192.0.2.20".to_string(),
            os: "Ubuntu".to_string(),
            snapshot: AgentLiveSnapshot {
                collected_at,
                cpu_usage_pct: Some(12.5),
                mem_used: Some(256),
                mem_total: Some(1024),
                mem_usage_pct: Some(25.0),
                disk_usage_pct: Some(50.0),
                temperature_c: Some(48.0),
                uptime_secs: Some(3600),
                rx_bps: None,
                tx_bps: None,
            },
        };
        assert!(registry.is_empty());
        let base = Utc::now();
        registry.upsert(mk(Uuid::new_v4(), base));
        assert_eq!(registry.len(), 1);
        assert!(registry.revision() >= 1);
        // 删除主机后同机重注册：host_id 更新、条目数不变
        let new_host = Uuid::new_v4();
        registry.upsert(mk(new_host, base + chrono::Duration::seconds(5)));
        assert_eq!(registry.len(), 1);
        let entry = registry.get(machine_id).expect("同键覆盖后应可读");
        assert_eq!(entry.host_id, new_host);
        // 批量帧晚于实时帧到达（采集时刻更旧）：不得回退快照，也不推进代数
        let revision = registry.revision();
        registry.upsert(mk(new_host, base));
        let entry = registry.get(machine_id).expect("旧帧不应删除条目");
        assert_eq!(
            entry.snapshot.collected_at,
            base + chrono::Duration::seconds(5)
        );
        assert_eq!(registry.revision(), revision);
        registry.remove(machine_id);
        assert!(registry.is_empty());
    }
}
