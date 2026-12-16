//! 采集运行时的共享注册表、告警状态与轮询任务装配。

use std::sync::Arc;
use std::time::Duration;

use foims_common::config::Config;
use foims_common::db::DbPool;

use foims::shutdown::ShutdownSignal;
use foims_collect_service::{IpmiAlertCoverage, SnmpAlertCoverage};

/// 采集后台任务与 HTTP/SSE 端点共享的进程内状态。
pub(crate) struct CollectRuntime {
    pub(crate) live_registry: Arc<foims_collect_service::LiveRegistry>,
    pub(crate) ipmi_live_registry: Arc<foims_collect_service::IpmiLiveRegistry>,
    pub(crate) agent_live_registry: Arc<foims_collect_service::AgentLiveRegistry>,
    pub(crate) live_interest: Arc<foims_collect_service::LiveInterest>,
    pub(crate) alerts: Option<Arc<foims_collect_service::AlertRuntime>>,
    pub(crate) metrics: Arc<foims_collect_service::MetricsAggregator>,
}

/// 创建注册表并启动已启用的实时采集。告警恢复与常驻扫描必须先于轮询
/// 启动，避免重启后重复打开既有 episode。
pub(crate) async fn start_collect_runtime(
    config: &Config,
    pool: Option<&DbPool>,
    shutdown: &ShutdownSignal,
) -> CollectRuntime {
    // SNMP 实时采集：秒级定向 GET 维持内存快照（不落库），供实时展示与
    // Top 榜；趋势仍由 5 分钟全量轮询落库。
    let live_registry = Arc::new(foims_collect_service::LiveRegistry::new());
    let live_config = config.snmp.live.clone().filter(|live| live.enabled);

    // 观察订阅表：前端 SSE 按 scope 登记当前查看的设备，采集 worker
    // 据此切换基线/仪表盘/列表/详情档位。
    let live_interest = Arc::new(foims_collect_service::LiveInterest::new(
        Duration::from_secs(
            config
                .snmp
                .live
                .as_ref()
                .map(|live| live.interest_ttl_secs)
                .unwrap_or(15),
        ),
    ));

    // IPMI 实时采集与 SNMP 双路径同构，注册表在同一载荷中按来源区分。
    let ipmi_live_registry = Arc::new(foims_collect_service::IpmiLiveRegistry::new());
    let ipmi_live_config = config.ipmi.live.clone().filter(|live| live.enabled);

    // Agent 上报实时注册表：无 worker，ingest 入库成功后覆盖。
    let agent_live_registry = Arc::new(foims_collect_service::AgentLiveRegistry::new());
    let metrics = Arc::new(foims_collect_service::MetricsAggregator::new());

    let snmp_coverage = if live_config.is_some() {
        SnmpAlertCoverage::LiveMetrics
    } else {
        SnmpAlertCoverage::PollingSnapshot
    };
    let ipmi_coverage = if ipmi_live_config.is_some() {
        IpmiAlertCoverage::LiveMetrics
    } else {
        IpmiAlertCoverage::PollingSnapshot
    };
    let alerts = pool.map(|db_pool| {
        Arc::new(foims_collect_service::AlertRuntime::new(
            db_pool.get_conn(),
            snmp_coverage,
            ipmi_coverage,
        ))
    });
    if let Some(runtime) = alerts.as_ref() {
        // 重启恢复既有 episode：内存清空会把仍在进行的告警重开一次。
        runtime.hydrate().await;
        // 常驻调度（计数刷盘 + 兜底扫描）：句柄丢弃，随关闭信号自行退出。
        Arc::clone(runtime).start_sweeper(shutdown.subscribe());
    }

    if let (Some(live), Some(db_pool), Some(runtime)) = (live_config, pool, alerts.as_ref()) {
        foims_collect_service::start_live_poller(
            db_pool.get_conn(),
            live,
            Arc::clone(&live_registry),
            Arc::clone(runtime),
            Arc::clone(&metrics),
            Arc::clone(&live_interest),
            shutdown.subscribe(),
        );
    }

    if let (Some(live), Some(db_pool), Some(runtime)) = (ipmi_live_config, pool, alerts.as_ref()) {
        foims_collect_service::start_ipmi_live_poller(
            db_pool.get_conn(),
            live,
            Arc::clone(&ipmi_live_registry),
            Arc::clone(runtime),
            Arc::clone(&metrics),
            shutdown.subscribe(),
        );
    }

    CollectRuntime {
        live_registry,
        ipmi_live_registry,
        agent_live_registry,
        live_interest,
        alerts,
        metrics,
    }
}
