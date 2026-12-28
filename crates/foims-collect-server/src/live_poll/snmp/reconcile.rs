//! SNMP 设备清单差异比对与 worker 重启决策。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sqlx::PgPool;
use uuid::Uuid;

use foims_common::config::SnmpLiveConfig;

use crate::snmp_poll::{
    SnmpDeviceRow, ensure_snmp_host_present, load_snmp_host_id, snmp_machine_id,
};

use super::worker::{WorkerContext, WorkerDeps, WorkerHandle, spawn_worker};

/// 对比数据库设备清单与运行中的 worker：新增/变更重启，删除清理。
pub(super) async fn reconcile(
    pool: &PgPool,
    rows: &[SnmpDeviceRow],
    config: &SnmpLiveConfig,
    deps: &Arc<WorkerDeps>,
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
            worker.context.params == params
                && worker.context.device_name == row.device.name
                && worker.context.monitor_if == row.monitor_if
                && worker.context.host_id == host_id
        }) {
            continue;
        }
        if let Some(worker) = workers.remove(&device_id) {
            worker.task.abort();
        }

        let context = Arc::new(WorkerContext {
            device_id,
            host_id,
            device_name: row.device.name.clone(),
            ip: row.ip.clone(),
            monitor_if: row.monitor_if.clone(),
            params,
            config: config.clone(),
            deps: Arc::clone(deps),
            initial_delay: super::super::stagger_delay(
                config.baseline_interval_secs.clamp(1, 5),
                index,
                total,
            ),
        });
        let task = spawn_worker(Arc::clone(&context));
        workers.insert(device_id, WorkerHandle { context, task });
    }

    workers.retain(|device_id, worker| {
        if seen.contains(device_id) {
            true
        } else {
            worker.task.abort();
            worker.context.deps.registry.remove(*device_id);
            false
        }
    });
}
