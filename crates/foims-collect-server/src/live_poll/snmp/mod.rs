//! SNMP 实时设备监督、差异编排与单设备采样。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::Semaphore;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use uuid::Uuid;

use foims_common::config::SnmpLiveConfig;

use crate::alert_episode::AlertRuntime;
use crate::live_interest::LiveInterest;
use crate::metrics_aggregator::MetricsAggregator;
use crate::snmp_poll::load_snmp_devices;

use super::DEVICE_RELOAD_SECS;
use super::registry::LiveRegistry;
use worker::{WorkerDeps, WorkerHandle};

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
    let deps = Arc::new(WorkerDeps {
        registry,
        alerts,
        metrics,
        semaphore,
        interest,
    });
    let mut workers: HashMap<Uuid, WorkerHandle> = HashMap::new();
    let mut started = false;

    loop {
        match load_snmp_devices(&pool).await {
            Ok(rows) => {
                reconcile(&pool, &rows, &config, &deps, &mut workers).await;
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

mod reconcile;
mod worker;

use reconcile::reconcile;
