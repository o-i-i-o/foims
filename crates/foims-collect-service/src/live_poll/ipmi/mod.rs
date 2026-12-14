//! IPMI 实时采集监督与启动入口。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::Semaphore;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use uuid::Uuid;

use foims_common::config::IpmiLiveConfig;

use crate::alert_episode::AlertRuntime;
use crate::ipmi_poll::load_ipmi_devices;
use crate::metrics_aggregator::MetricsAggregator;

use super::DEVICE_RELOAD_SECS;
use worker::{WorkerDeps, WorkerHandle};

mod reconcile;
mod registry;
mod worker;

use reconcile::reconcile_ipmi;
pub use registry::{IpmiLiveDeviceSnapshot, IpmiLiveRegistry};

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
    let deps = Arc::new(WorkerDeps {
        registry,
        alerts,
        metrics,
        semaphore,
    });
    let mut workers: HashMap<Uuid, WorkerHandle> = HashMap::new();
    let mut started = false;

    loop {
        match load_ipmi_devices(&pool).await {
            Ok(rows) => {
                reconcile_ipmi(&pool, &rows, &config, &deps, &mut workers).await;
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
