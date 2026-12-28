//! 单 SNMP 设备的常驻采样循环、按需探测与快照/告警写入。

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_snmp::Client;
use async_snmp::transport::UdpHandle;
use chrono::Utc;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use uuid::Uuid;

use foims_common::config::SnmpLiveConfig;
use foims_snmp::core::SnmpParams;
use foims_snmp::live::{LiveCollector, LiveSampleSpec, MAX_OIDS_PER_REQUEST, probe};

use crate::alert_episode::{AlertRuntime, HostRef};
use crate::alerts::MetricValues;
use crate::live_interest::{LiveCadence, LiveDemand, LiveInterest};
use crate::live_poll::registry::{LiveDeviceSnapshot, LiveRegistry};
use crate::metrics_aggregator::MetricsAggregator;

/// 所有 SNMP worker 共享的采集服务句柄。
pub(super) struct WorkerDeps {
    pub(super) registry: Arc<LiveRegistry>,
    pub(super) alerts: Arc<AlertRuntime>,
    pub(super) metrics: Arc<MetricsAggregator>,
    pub(super) semaphore: Arc<Semaphore>,
    pub(super) interest: Arc<LiveInterest>,
}

/// 单个设备 worker 的不可变上下文；运行句柄与采样任务共享同一份 Arc。
pub(super) struct WorkerContext {
    pub(super) device_id: Uuid,
    /// 告警 episode 主体（`monitored_hosts.id`），与设备 id 不同源
    pub(super) host_id: Uuid,
    pub(super) device_name: String,
    pub(super) ip: String,
    /// 实时流量采集端口名（未配置时采集器回落首端口）
    pub(super) monitor_if: Option<String>,
    pub(super) params: SnmpParams,
    pub(super) config: SnmpLiveConfig,
    pub(super) deps: Arc<WorkerDeps>,
    pub(super) initial_delay: Duration,
}

/// 已启动 worker 的句柄：凭据/地址/主机行变化时用于比对与重启。
pub(super) struct WorkerHandle {
    pub(super) context: Arc<WorkerContext>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn spawn_worker(context: Arc<WorkerContext>) -> JoinHandle<()> {
    tokio::spawn(run_device_worker(context))
}

/// 事件循环状态：跨轮保留的会话、profile 与采样节拍。
struct WorkerState {
    client: Option<Client<UdpHandle>>,
    collector: Option<LiveCollector>,
    last_probe: Option<Instant>,
    timeout: Duration,
}

/// 单设备常驻采集循环：每轮先取全局许可，结束后按结果正常间隔或退避休眠。
///
/// 采样档位与间隔由 [`LiveInterest`] 决定：无人观察时走基线，仪表盘/主机列表/
/// 设备详情分别升级到各自档位；休眠期间按秒检查档位变化，用户打开页面后
/// 最多 1 秒内切换到实时档。
///
/// 关闭由 supervisor 统一 abort（sleep/probe/sample 任意点被丢弃都安全）。
async fn run_device_worker(context: Arc<WorkerContext>) {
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
        let demand = context.deps.interest.demand_for(context.device_id);
        let interval = live_interval(&context.config, demand);
        let spec = live_spec(demand);

        // 索引刷新：网络重建/堆叠变化后 ifIndex 可能重排，重新探测一次
        if state
            .last_probe
            .is_some_and(|at| at.elapsed() >= probe_interval)
        {
            state.collector = None;
        }

        let permit = match context.deps.semaphore.clone().acquire_owned().await {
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
            if ok && context.deps.interest.demand_for(context.device_id) != demand {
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
async fn run_cycle(
    context: &Arc<WorkerContext>,
    state: &mut WorkerState,
    spec: LiveSampleSpec,
) -> bool {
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
    context.deps.metrics.ingest(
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
    context.deps.registry.upsert(LiveDeviceSnapshot {
        device_id: context.device_id,
        device_name: context.device_name.clone(),
        ip: context.ip.clone(),
        snapshot,
    });

    // 告警评估：秒级读数进 episode 运行时（磁盘指标实时路径无读数，置 None
    // 保持既有状态，由兜底扫描按 5 分钟快照维护）；失败在运行时内部记日志
    context
        .deps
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
