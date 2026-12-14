//! 定时任务执行器实现（绑定具体业务任务类型）。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use foims_common::config::SharedConfig;

use super::task_catalog::INVENTORY_SECTIONS;

mod blocking;
use blocking::run_scheduled_backup;
use foims_scheduler::{SchedulerError, SchedulerResult, TaskContext, TaskExecutor};
use rand::RngExt;
use tokio::sync::Semaphore;
use uuid::Uuid;

use foims_common::{AppMessage, log_debug, log_info, log_warn, msg};

/// 提取数据层错误内部的 i18n 消息（避免拼接中文前缀导致文案泄漏）
pub(crate) fn data_error_message(e: foims_data_management::DataError) -> AppMessage {
    match e {
        foims_data_management::DataError::Database(m)
        | foims_data_management::DataError::NotFound(m)
        | foims_data_management::DataError::Validation(m)
        | foims_data_management::DataError::Conflict(m)
        | foims_data_management::DataError::Internal(m) => m,
    }
}

/// 解析天数类任务（log_cleanup / ip_status_sync）的 days 配置。
/// 唯一规则在 foims-common，创建、更新和执行器不会出现不同的类型/范围口径。
fn parse_days_config(config: &serde_json::Value) -> Result<i32, SchedulerError> {
    foims_common::db::parse_task_days_config(config).map_err(SchedulerError::Validation)
}

pub struct BackupTaskExecutor;

#[async_trait]
impl TaskExecutor for BackupTaskExecutor {
    fn task_type(&self) -> &str {
        "backup"
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let db_config = ctx.db_config.clone();

        let result = tokio::task::spawn_blocking(move || {
            // 备份目录与初始化向导共用 foims-init 的唯一定义，避免两套口径。
            // 清理在 run_scheduled_backup 内无条件执行，不被备份失败短路。
            run_scheduled_backup(&db_config, foims_init::BACKUP_DIR)
        })
        .await;

        match result {
            // 备份路径与体积写入运维日志，任务结果仅保留消息 key
            Ok(Ok((path, size_mb))) => {
                log_info!("log.task.backup_completed", path = path, size_mb = size_mb);
                Ok(msg("server.task.backup_completed"))
            }
            Ok(Err(e)) => Err(SchedulerError::Execution(data_error_message(e))),
            Err(e) => Err(SchedulerError::Execution(
                msg("server.task.backup_task_failed").with("error", e),
            )),
        }
    }
}

pub struct TokenCleanupTaskExecutor;

#[async_trait]
impl TaskExecutor for TokenCleanupTaskExecutor {
    fn task_type(&self) -> &str {
        "token_cleanup"
    }

    /// 每小时例行运行且几乎总有产出，例行成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let count = foims_auth::jwt::cleanup_expired_revoked_tokens(&ctx.pool)
            .await
            .map_err(|e| {
                SchedulerError::Execution(msg("server.task.token_cleanup_failed").with("error", e))
            })?;
        log_debug!("log.task.token_cleanup_completed", count = count);
        Ok(msg("server.task.token_cleanup_completed"))
    }
}

pub struct LogCleanupTaskExecutor;

#[async_trait]
impl TaskExecutor for LogCleanupTaskExecutor {
    fn task_type(&self) -> &str {
        "log_cleanup"
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let days = parse_days_config(&ctx.config)?;

        let deleted = foims_data_management::clear_logs_core(&ctx.pool, days, "all")
            .await
            .map_err(|e| SchedulerError::Execution(data_error_message(e)))?;

        log_info!(
            "log.task.log_cleanup_completed",
            count = deleted,
            days = days
        );
        Ok(msg("server.task.log_cleanup_completed")
            .with("log_type", "all")
            .with("days", days)
            .with("deleted", deleted))
    }
}

pub struct MacSyncTaskExecutor;

#[async_trait]
impl TaskExecutor for MacSyncTaskExecutor {
    fn task_type(&self) -> &str {
        "mac_sync"
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        // 设备集合：任务自身 config 持久化的 device_ids 数组（1..=100），
        // 依次同步、后设备观测覆盖先设备写入；子网缺省同步全部子网。
        let config = super::task_catalog::parse_mac_sync_config(&ctx.config)
            .map_err(SchedulerError::Validation)?;

        for device_id in &config.device_ids {
            foims_resource::ip::pull_ip_details_internal(&ctx.pool, *device_id, config.subnet_id)
                .await
                .map_err(|e| SchedulerError::Execution(foims_common::AppMessage::new(e)))?;
        }
        Ok(msg("server.task.mac_sync_completed"))
    }
}

/// IP 状态同步任务执行器：按 last_seen 新鲜度自动翻转 active/inactive，
/// 使仪表盘 IP 状态分布反映地址观测活性。days 为判停阈值（口径见 parse_days_config）。
pub struct IpStatusSyncTaskExecutor;

#[async_trait]
impl TaskExecutor for IpStatusSyncTaskExecutor {
    fn task_type(&self) -> &str {
        "ip_status_sync"
    }

    /// 每日例行运行且多数轮次无翻转，例行成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let days = parse_days_config(&ctx.config)?;

        let stale = foims_resource::ip::sync_ip_status_by_staleness(&ctx.pool, days)
            .await
            .map_err(|e| {
                SchedulerError::Execution(msg("server.task.ip_status_sync_failed").with("error", e))
            })?;

        log_debug!(
            "log.task.ip_status_sync_completed",
            stale = stale,
            days = days
        );
        Ok(msg("server.task.ip_status_sync_completed"))
    }
}

/// 密码有效期同步任务执行器：批量禁用已过单独密码有效期的启用账户，
/// 补齐认证路径之外的自动禁用（未登录用户也能按期翻转状态）
pub struct PasswordExpirySyncTaskExecutor;

#[async_trait]
impl TaskExecutor for PasswordExpirySyncTaskExecutor {
    fn task_type(&self) -> &str {
        "password_expiry_sync"
    }

    /// 例行轮次多数无到期账户，成功日志降为 debug 避免刷屏
    fn debug_routine_logs(&self) -> bool {
        true
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let count = foims_auth::password_policy::disable_expired(&ctx.pool)
            .await
            .map_err(|e| {
                SchedulerError::Execution(
                    msg("server.task.password_expiry_sync_failed").with("error", e),
                )
            })?;
        log_debug!("log.task.password_expiry_sync_completed", count = count);
        Ok(msg("server.task.password_expiry_sync_completed"))
    }
}

/// 单设备台账同步摘要：全段合计的写入计数与失败段数。
#[derive(Debug, Default)]
struct DeviceSyncSummary {
    synced: usize,
    failed: usize,
    failed_sections: usize,
}

/// 单设备台账同步：按 [`INVENTORY_SECTIONS`] 固定顺序执行启用的段
/// （ports 同时覆盖端口与自身 IP），单段失败仅计数并记日志，不中断
/// 该设备其余段；返回设备级摘要。
async fn sync_one_device_inventory(
    pool: &sqlx::PgPool,
    device_id: Uuid,
    lldp_timeout_secs: u64,
    sections: &[String],
) -> DeviceSyncSummary {
    let mut summary = DeviceSyncSummary::default();
    for section in INVENTORY_SECTIONS {
        if !sections.iter().any(|enabled| enabled == section) {
            continue;
        }
        let counts = match section {
            "ports" => foims_resource::device::sync_ports_from_snmp_inner(pool, device_id)
                .await
                .map(|outcome| foims_resource::device::SyncCounts {
                    synced: outcome.saved + outcome.updated,
                    failed: outcome.port_failures,
                }),
            "vlans" => foims_resource::device::sync_vlans_from_snmp_inner(pool, device_id).await,
            "lag" => foims_resource::device::sync_lags_from_snmp_inner(pool, device_id).await,
            "poe" => foims_resource::device::sync_poe_from_snmp_inner(pool, device_id).await,
            "cdp" => foims_resource::device::sync_cdps_from_snmp_inner(pool, device_id).await,
            "lldp" => foims_resource::device::sync_lldp_from_snmp_inner(
                pool,
                device_id,
                lldp_timeout_secs,
            )
            .await
            .map(|counts| foims_resource::device::SyncCounts {
                synced: counts.synced,
                failed: counts.failed,
            }),
            "entities" => {
                foims_resource::device::sync_entities_from_snmp_inner(pool, device_id).await
            }
            "stp" => foims_resource::device::sync_stp_from_snmp_inner(pool, device_id).await,
            // 配置白名单校验兜底：未知段名不应出现在此处
            other => {
                log_warn!("log.task.inventory_sync_unknown_section", section = other);
                continue;
            }
        };
        match counts {
            Ok(counts) => {
                summary.synced += counts.synced;
                summary.failed += counts.failed;
            }
            Err(error) => {
                summary.failed_sections += 1;
                log_warn!(
                    "log.task.inventory_sync_section_failed",
                    device_id = device_id,
                    section = section,
                    error = error
                );
            }
        }
    }
    summary
}

/// SNMP 台账自动同步任务执行器：按任务 cron 周期同步
/// 端口(+自身 IP)/VLAN/LAG/PoE/CDP/LLDP/实体/STP 台账。设备间小并发
/// （max_concurrency）、启动抖动（jitter_secs）；单设备单段失败隔离。
///
/// 职责边界：本任务只写设备台账，不做邻居→IP 认领（mac_sync 负责）。
pub struct SnmpInventorySyncTaskExecutor {
    /// 仅读取 LLDP 探测超时等 SNMP 基础参数；台账调度参数来自 ctx.config。
    config: SharedConfig,
}

impl SnmpInventorySyncTaskExecutor {
    pub fn new(config: SharedConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl TaskExecutor for SnmpInventorySyncTaskExecutor {
    fn task_type(&self) -> &str {
        "snmp_inventory_sync"
    }

    async fn execute(&self, ctx: &TaskContext) -> SchedulerResult<AppMessage> {
        let inventory = super::task_catalog::parse_inventory_config(&ctx.config)
            .map_err(SchedulerError::Validation)?;
        // 显式空段集表示本轮不采集；任务是否启用由 scheduled_tasks.enabled 控制。
        if inventory.sections.is_empty() {
            log_debug!("log.task.inventory_sync_disabled");
            return Ok(msg("server.task.inventory_sync_disabled"));
        }

        // 启动抖动：避免整点并发采集风暴
        if inventory.jitter_secs > 0 {
            let delay = rand::rng().random_range(0..inventory.jitter_secs);
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }

        // 设备清单：已配置 SNMP 凭据的设备（community 或 username 任一非空，
        // 与设备列表 snmp_configured / agent_snmp_poll 清单同口径）；未配
        // 管理地址的设备由各段服务函数返回校验错误，按失败段隔离计数
        let device_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM devices WHERE snmp_community IS NOT NULL OR snmp_username IS NOT NULL ORDER BY name",
        )
        .fetch_all(&ctx.pool)
        .await
        .map_err(|e| {
            SchedulerError::Execution(msg("server.task.inventory_sync_failed").with("error", e))
        })?;

        // LLDP 单次探测超时仍属于 SNMP 基础参数，不属于任务调度配置。
        let lldp_timeout_secs = self.config.load().snmp.lldp_timeout_secs;
        let semaphore = Arc::new(Semaphore::new(inventory.max_concurrency));
        let mut handles: Vec<
            tokio::task::JoinHandle<Result<(Uuid, DeviceSyncSummary), SchedulerError>>,
        > = Vec::with_capacity(device_ids.len());
        for device_id in device_ids {
            let pool = ctx.pool.clone();
            let semaphore = Arc::clone(&semaphore);
            let sections = inventory.sections.clone();
            handles.push(tokio::spawn(async move {
                // 并发许可：信号量仅在 close 时才会出错，本任务从不 close，
                // 错误分支按执行失败兜底
                let permit = semaphore.acquire().await.map_err(|e| {
                    SchedulerError::Execution(
                        msg("server.task.inventory_sync_failed").with("error", e),
                    )
                })?;
                let summary =
                    sync_one_device_inventory(&pool, device_id, lldp_timeout_secs, &sections).await;
                drop(permit);
                Ok((device_id, summary))
            }));
        }

        let mut total = 0u64;
        let mut ok_devices = 0u64;
        let mut failed_devices = 0u64;
        let mut failed_sections = 0u64;
        let mut synced = 0u64;
        for handle in handles {
            let (device_id, summary) = handle
                .await
                .map_err(|e| {
                    SchedulerError::Execution(
                        msg("server.task.inventory_sync_failed").with("error", e),
                    )
                })?
                .map_err(|e| {
                    SchedulerError::Execution(
                        msg("server.task.inventory_sync_failed").with("error", e),
                    )
                })?;
            total += 1;
            if summary.failed_sections == 0 {
                ok_devices += 1;
            } else {
                failed_devices += 1;
                failed_sections += summary.failed_sections as u64;
            }
            synced += summary.synced as u64;
            log_debug!(
                "log.task.inventory_sync_device",
                device_id = device_id,
                synced = summary.synced,
                failed = summary.failed,
                failed_sections = summary.failed_sections
            );
        }

        // 台账同步后刷新 LLDP/CDP 链路候选：仅本轮包含
        // lldp/cdp 段时执行；候选刷新失败不影响台账同步结果返回（候选
        // 可由拓扑页手动重生成），仅记日志
        let candidates_refreshed = inventory.sections.iter().any(|s| s == "lldp" || s == "cdp");
        if candidates_refreshed {
            match foims_visualization::topology::refresh_link_candidates(&ctx.pool).await {
                Ok(result) => {
                    log_debug!(
                        "log.task.link_candidates_refreshed",
                        generated = result.generated,
                        removed = result.removed
                    );
                }
                Err(e) => {
                    log_warn!("log.task.link_candidates_refresh_failed", error = e);
                }
            }
        }

        Ok(msg("server.task.inventory_sync_completed")
            .with("devices", total)
            .with("ok_devices", ok_devices)
            .with("failed_devices", failed_devices)
            .with("failed_sections", failed_sections)
            .with("synced", synced))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days配置_缺失回落默认30() {
        assert_eq!(
            parse_days_config(&serde_json::json!({})).map_err(|_| ()),
            Ok(30)
        );
        assert_eq!(
            parse_days_config(&serde_json::json!({"other": 1})).map_err(|_| ()),
            Ok(30)
        );
    }

    #[test]
    fn days配置_区间内合法() {
        assert_eq!(
            parse_days_config(&serde_json::json!({"days": 1})).map_err(|_| ()),
            Ok(1)
        );
        assert_eq!(
            parse_days_config(&serde_json::json!({"days": 3650})).map_err(|_| ()),
            Ok(3650)
        );
    }

    #[test]
    fn days配置_越界与类型错误均拒绝() {
        for bad in [
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(3651),
            serde_json::json!(i64::MAX),
            serde_json::Value::Null,
            serde_json::json!("30"),
            serde_json::json!(true),
            serde_json::json!(1.5),
            serde_json::json!(30.0),
        ] {
            assert!(
                parse_days_config(&serde_json::json!({ "days": bad })).is_err(),
                "days={bad} 应被拒绝"
            );
        }
    }

    #[test]
    fn 定时日志清理_结果参数进入任务日志详情() {
        // TaskExecutionSummary 是调度器与手动执行共用的 task_logs.details
        // 构造点；这里直接验证持久化 JSON，避免只检查运行日志。
        let result: SchedulerResult<AppMessage> = Ok(msg("server.task.log_cleanup_completed")
            .with("log_type", "all")
            .with("days", 30)
            .with("deleted", 7));
        let summary = foims_scheduler::TaskExecutionSummary::new("log_cleanup", &result);
        assert_eq!(
            summary.details["message"]["key"],
            "server.task.log_cleanup_completed"
        );
        assert_eq!(summary.details["message"]["params"]["log_type"], "all");
        assert_eq!(summary.details["message"]["params"]["days"], "30");
        assert_eq!(summary.details["message"]["params"]["deleted"], "7");
    }
}
