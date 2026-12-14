//! 内置任务播种、执行器注册与调度器启动。

use std::sync::Arc;

use foims_common::config::SharedConfig;
use foims_common::db::DbPool;
use foims_scheduler::{RunningScheduler, SchedulerState, TaskRegistry, sync_next_run_at};

use foims::shutdown::ShutdownSignal;
use foims::system::task_catalog::{SystemTaskSeed, default_config, system_task_seeds};
use foims::system::task_executors::{
    BackupTaskExecutor, IpStatusSyncTaskExecutor, LogCleanupTaskExecutor, MacSyncTaskExecutor,
    PasswordExpirySyncTaskExecutor, SnmpInventorySyncTaskExecutor, TokenCleanupTaskExecutor,
};
use foims_collect_service::tasks::{
    AGENT_OFFLINE_BASE_INTERVAL_SECS, AgentHistoryCleanupTaskExecutor, AgentIpmiPollTaskExecutor,
    AgentMetricsRollupTaskExecutor, AgentOfflineTaskExecutor, AgentSnmpPollTaskExecutor,
};

/// 注册本进程可用的全部任务执行器。
pub(crate) fn build_task_registry(
    shared_config: &SharedConfig,
    metrics_aggregator: &Arc<foims_collect_service::MetricsAggregator>,
) -> Arc<TaskRegistry> {
    let mut registry = TaskRegistry::new();
    registry.register(Box::new(BackupTaskExecutor));
    registry.register(Box::new(TokenCleanupTaskExecutor));
    registry.register(Box::new(LogCleanupTaskExecutor));
    registry.register(Box::new(MacSyncTaskExecutor));
    registry.register(Box::new(IpStatusSyncTaskExecutor));
    registry.register(Box::new(PasswordExpirySyncTaskExecutor));
    // SNMP 台账自动同步：周期/启停/并发/抖动/同步段均以任务行为准，
    // 共享配置只提供 LLDP 超时等基础 SNMP 参数。
    registry.register(Box::new(SnmpInventorySyncTaskExecutor::new(Arc::clone(
        shared_config,
    ))));
    // 离线判定：固定基准间隔；离线倍数每次执行从共享配置读取，
    // 配置页保存后下一轮即生效（任务行不再承载派生值）。
    registry.register(Box::new(AgentOfflineTaskExecutor::new(
        Arc::clone(shared_config),
        AGENT_OFFLINE_BASE_INTERVAL_SECS,
    )));
    // 历史清理：保留期每次执行从共享配置读取。
    registry.register(Box::new(AgentHistoryCleanupTaskExecutor::new(Arc::clone(
        shared_config,
    ))));
    // 轮询路径喂料口：趋势存储统一经降采样聚合器（实时开启时秒级
    // 路径与本路径共用同一键集指纹，见 live_poll/snmp_poll 注释）。
    registry.register(Box::new(AgentSnmpPollTaskExecutor::new(Arc::clone(
        metrics_aggregator,
    ))));
    registry.register(Box::new(AgentIpmiPollTaskExecutor::new(Arc::clone(
        metrics_aggregator,
    ))));
    registry.register(Box::new(AgentMetricsRollupTaskExecutor));
    Arc::new(registry)
}

/// 播种内置任务：只插入缺失的稳定定义，绝不覆盖管理员对既有行的
/// cron、启停或参数修改。旧版空 config 仅在首次升级时补该类型默认值。
async fn seed_system_tasks(
    pool: &sqlx::PgPool,
    seeds: &[SystemTaskSeed<'_>],
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for seed in seeds {
        sqlx::query(
            r"INSERT INTO scheduled_tasks (name, task_type, cron_expression, enabled, config, is_system)
               VALUES ($1, $2, $3, $4, $5, TRUE)
               ON CONFLICT (name) DO NOTHING",
        )
        .bind(seed.name)
        .bind(seed.task_type)
        .bind(seed.cron)
        .bind(seed.enabled)
        .bind(&seed.config)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// 旧版本内置任务参数不完整时补一次默认值。
/// 标记写入 system_configs，后续启动即使管理员把配置改成空对象也不再覆盖。
async fn migrate_legacy_task_configs(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    const CONFIG_TYPE: &str = "task_migration";
    const CONFIG_KEY: &str = "editable_builtin_tasks_v1";

    let mut tx = pool.begin().await?;
    let applied = sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = $1 AND key = $2",
    )
    .bind(CONFIG_TYPE)
    .bind(CONFIG_KEY)
    .fetch_optional(&mut *tx)
    .await?;
    if applied.as_deref() == Some("done") {
        tx.commit().await?;
        return Ok(());
    }

    for task_type in [
        "ip_status_sync",
        "agent_offline",
        "agent_snmp_poll",
        "agent_ipmi_poll",
        "snmp_inventory_sync",
    ] {
        let config = default_config(task_type);
        sqlx::query(
            "UPDATE scheduled_tasks SET config = $2, updated_at = NOW()
             WHERE is_system = TRUE AND task_type = $1 AND config = '{}'::jsonb",
        )
        .bind(task_type)
        .bind(config)
        .execute(&mut *tx)
        .await?;
    }

    // 旧版台账任务行始终启用，真正的总开关在 snmp.inventory.enabled（默认 false）。
    // 首次迁移把该任务行停用并清空 next_run_at，避免统一调度后意外开始采集。
    sqlx::query(
        "UPDATE scheduled_tasks SET enabled = FALSE, next_run_at = NULL, updated_at = NOW()
         WHERE is_system = TRUE AND task_type = 'snmp_inventory_sync'",
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO system_configs (config_type, key, value) VALUES ($1, $2, 'done')
         ON CONFLICT (config_type, key) DO UPDATE SET value = 'done', updated_at = NOW()",
    )
    .bind(CONFIG_TYPE)
    .bind(CONFIG_KEY)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// 播种失败必须终止启动；调度状态创建或启动失败沿用原行为，仅记录错误并
/// 继续提供其他 HTTP 服务。数据库健康检查与调度器共用关闭信号。
pub(crate) async fn start_database_tasks(
    db_pool: &DbPool,
    task_registry: Arc<TaskRegistry>,
    shutdown: &ShutdownSignal,
) -> std::io::Result<Option<Arc<RunningScheduler>>> {
    let scheduler_db_config = db_pool.db_config.clone();
    let state =
        match SchedulerState::new(db_pool.get_conn(), scheduler_db_config, task_registry).await {
            Ok(state) => Some(state),
            Err(error) => {
                foims_common::log_error!("system.scheduler_create_failed", error = error);
                None
            }
        };

    let mut running: Option<Arc<RunningScheduler>> = None;
    if let Some(state) = state {
        let seeds = system_task_seeds();
        if let Err(error) = seed_system_tasks(&db_pool.get_conn(), &seeds).await {
            foims_common::log_error!("system.seed_system_tasks_failed", error = error);
            return Err(std::io::Error::other(format!(
                "系统任务播种失败，终止启动: {error}"
            )));
        }
        if let Err(error) = migrate_legacy_task_configs(&db_pool.get_conn()).await {
            foims_common::log_error!("system.task_config_migration_failed", error = error);
            return Err(std::io::Error::other(format!(
                "系统任务配置迁移失败，终止启动: {error}"
            )));
        }

        if let Err(error) = sync_next_run_at(&db_pool.get_conn()).await {
            foims_common::log_error!("system.task_next_run_init_failed", error = error);
        }

        running = match state.start().await {
            Ok(running) => {
                foims_common::log_info!("system.scheduler_started");
                Some(Arc::new(running))
            }
            Err(error) => {
                foims_common::log_error!("system.scheduler_start_failed", error = error);
                None
            }
        };
    }

    let health_interval = db_pool.db_config.health_check_interval_secs.max(1);
    db_pool.start_health_check_task(health_interval, shutdown.subscribe());
    foims_common::log_info!("system.db_health_check_started", interval = health_interval);

    Ok(running)
}
