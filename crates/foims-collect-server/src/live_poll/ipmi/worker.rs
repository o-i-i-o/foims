//! IPMI 单设备采样、指标喂入与温度告警。

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use uuid::Uuid;

use foims_common::config::IpmiLiveConfig;
use foims_ipmi::{IpmiLiveSnapshot, IpmiParams};

use crate::alert_episode::{AlertRuntime, HostRef};
use crate::alerts::MetricValues;
use crate::ipmi_poll::collect_device;
use crate::metrics_aggregator::MetricsAggregator;

use super::registry::{IpmiLiveDeviceSnapshot, IpmiLiveRegistry};

/// 所有 IPMI worker 共享的采集服务句柄。
pub(super) struct WorkerDeps {
    pub(super) registry: Arc<IpmiLiveRegistry>,
    pub(super) alerts: Arc<AlertRuntime>,
    pub(super) metrics: Arc<MetricsAggregator>,
    pub(super) semaphore: Arc<Semaphore>,
}

/// 单个 IPMI 设备 worker 的不可变上下文，由运行句柄和任务共享。
pub(super) struct WorkerContext {
    pub(super) device_id: Uuid,
    /// 告警 episode 主体（`monitored_hosts.id`，source='ipmi' 行）
    pub(super) host_id: Uuid,
    pub(super) device_name: String,
    pub(super) ip: String,
    pub(super) params: IpmiParams,
    pub(super) config: IpmiLiveConfig,
    pub(super) deps: Arc<WorkerDeps>,
    pub(super) initial_delay: Duration,
}

/// 已启动 IPMI worker 的句柄：凭据/地址/主机行变化时用于比对与重启。
pub(super) struct WorkerHandle {
    pub(super) context: Arc<WorkerContext>,
    pub(super) task: JoinHandle<()>,
}

pub(super) fn spawn_worker(context: Arc<WorkerContext>) -> JoinHandle<()> {
    tokio::spawn(run_ipmi_worker(context))
}

/// 单设备常驻采集循环：每轮先取全局许可，结束后按结果正常间隔或退避休眠。
async fn run_ipmi_worker(context: Arc<WorkerContext>) {
    tokio::time::sleep(context.initial_delay).await;

    let interval = Duration::from_secs(context.config.interval_secs.max(1));
    let max_backoff = Duration::from_secs(context.config.max_backoff_secs.max(interval.as_secs()));
    let mut backoff = interval;

    loop {
        let cycle_start = Instant::now();
        let permit = match context.deps.semaphore.clone().acquire_owned().await {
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
async fn run_ipmi_cycle(context: &Arc<WorkerContext>) -> bool {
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
    context.deps.metrics.ingest(
        context.host_id,
        snapshot.collected_at,
        &serde_json::json!({ "temp": temp_c }),
    );
    context.deps.registry.upsert(IpmiLiveDeviceSnapshot {
        device_id: context.device_id,
        device_name: context.device_name.clone(),
        ip: context.ip.clone(),
        snapshot,
    });

    // 告警评估：IPMI 仅温度有实时读数，cpu/mem/disk 置 None 保持既有状态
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
                cpu_pct: None,
                mem_pct: None,
                disk_pct: None,
                temp_c,
            },
        )
        .await;
    true
}
