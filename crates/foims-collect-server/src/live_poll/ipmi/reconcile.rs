//! IPMI 设备清单差异比对与 worker 重启决策。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sqlx::PgPool;
use uuid::Uuid;

use foims_common::config::IpmiLiveConfig;

use crate::ipmi_poll::{
    IpmiDeviceRow, ensure_ipmi_host_present, ipmi_machine_id, load_ipmi_host_id,
};

use super::worker::{WorkerContext, WorkerDeps, WorkerHandle, spawn_worker};

/// 对比数据库 IPMI 设备清单与运行中的 worker：新增/变更重启，删除清理。
pub(super) async fn reconcile_ipmi(
    pool: &PgPool,
    rows: &[IpmiDeviceRow],
    config: &IpmiLiveConfig,
    deps: &Arc<WorkerDeps>,
    workers: &mut HashMap<Uuid, WorkerHandle>,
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
            worker.context.params == params
                && worker.context.device_name == row.device.name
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
            params,
            config: config.clone(),
            deps: Arc::clone(deps),
            initial_delay: super::super::stagger_delay(config.interval_secs, index, total),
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
