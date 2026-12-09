//! SNMP 台账落库的并发控制与逐行写入助手。
//!
//! 网络采集在进入落库阶段前完成，锁和代次检查只覆盖基线读取、upsert、
//! 陈旧行清理与事务提交，避免 SNMP 网络等待阻塞其他任务。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use dashmap::DashMap;
use sqlx::postgres::{PgArguments, PgQueryResult};
use sqlx::query::Query;
use sqlx::{PgConnection, Postgres};
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

use foims_common::{AppError, msg};

/// 同一设备的所有台账落库串行化；SNMP 网络采集发生在取锁之前，仍可并行。
static DEVICE_SYNC_LOCKS: std::sync::LazyLock<DashMap<Uuid, Arc<Mutex<()>>>> =
    std::sync::LazyLock::new(DashMap::new);

/// 单段台账同步计数：手动路由用于组装结果消息，系统任务
/// `snmp_inventory_sync` 用于单设备单 section 的隔离计数与摘要。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncCounts {
    pub synced: usize,
    pub failed: usize,
}

/// 端口人工写入与 SNMP/设备编辑共用的台账类型。
pub const INTERFACE_SYNC_KIND: &str = "interfaces";

/// 已接受的最新采集代次；进程重启后清空。
static SYNC_GENERATIONS: std::sync::LazyLock<DashMap<(Uuid, &'static str), u64>> =
    std::sync::LazyLock::new(DashMap::new);

/// 全局单调代次，避免依赖系统时钟及其回拨。
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// 一轮采集的票据：在 SNMP 网络等待前领取，慢批次不会因晚到锁而变成新批次。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncGeneration(u64);

impl SyncGeneration {
    /// 纯函数判定：仅当本轮不小于已接受代次时允许落库。
    ///
    /// `current` 为 None 表示本进程尚未接受过该设备的同类批次。
    pub fn is_fresh(self, current: Option<u64>) -> bool {
        current.is_none_or(|current| self.0 >= current)
    }

    /// 测试使用的代次值。
    #[cfg(test)]
    pub const fn from_value(value: u64) -> Self {
        Self(value)
    }
}

/// 采集开始时领取本轮票据；真正的新旧判定在设备锁内进行。
pub fn next_generation() -> SyncGeneration {
    SyncGeneration(NEXT_GENERATION.fetch_add(1, Ordering::Relaxed))
}

/// 等待同设备、同台账类型的前一批次完成，并拒绝早于最近成功提交的旧批次。
pub async fn lock_fresh_sync(
    device_id: Uuid,
    kind: &'static str,
    generation: SyncGeneration,
) -> Result<OwnedMutexGuard<()>, AppError> {
    let lock = {
        let entry = DEVICE_SYNC_LOCKS
            .entry(device_id)
            .or_insert_with(|| Arc::new(Mutex::new(())));
        Arc::clone(entry.value())
    };
    let guard = lock.lock_owned().await;
    let current = SYNC_GENERATIONS.get(&(device_id, kind)).map(|value| *value);
    if !generation.is_fresh(current) {
        return Err(AppError::Conflict(msg("server.db.conflict")));
    }
    Ok(guard)
}

/// 事务提交成功后推进代次；必须仍持有对应设备锁。
/// 使用 max 保证任何迟到的成功写入都不会让已接受代次回退。
pub fn mark_sync_applied(device_id: Uuid, kind: &'static str, generation: SyncGeneration) {
    SYNC_GENERATIONS
        .entry((device_id, kind))
        .and_modify(|current| *current = (*current).max(generation.0))
        .or_insert(generation.0);
}

/// 一次人工端口写入的设备锁与代次票据。
///
/// guard 随请求未来存活：成功提交后调用 [`Self::mark_applied`] 推进代次；
/// 任一步骤提前返回或事务回滚时不推进，旧采集批次仍可继续提交。
#[derive(Debug)]
pub struct ManualInterfaceWrite {
    device_id: Uuid,
    generation: SyncGeneration,
    _guard: OwnedMutexGuard<()>,
}

impl ManualInterfaceWrite {
    /// 人工写入只等待同一设备的端口锁，并使用新的全局代次参与新旧判定。
    pub async fn lock(device_id: Uuid) -> Result<Self, AppError> {
        let generation = next_generation();
        let guard = lock_fresh_sync(device_id, INTERFACE_SYNC_KIND, generation).await?;
        Ok(Self {
            device_id,
            generation,
            _guard: guard,
        })
    }

    /// 仅在数据库事务提交成功后调用，使等待中的旧 SNMP 批次失效。
    pub fn mark_applied(&self) {
        mark_sync_applied(self.device_id, INTERFACE_SYNC_KIND, self.generation);
    }
}

/// 人工端口写入口；跨 crate 的 monitored 设置也使用同一把锁与代次。
pub async fn lock_manual_interface_write(
    device_id: Uuid,
) -> Result<ManualInterfaceWrite, AppError> {
    ManualInterfaceWrite::lock(device_id).await
}

/// 在 SAVEPOINT 中执行单行写入，失败只回滚该行。
///
/// 返回 Ok(Ok(影响行数)) 表示成功，Ok(Err(数据库错误)) 表示该行失败且
/// 事务已恢复；调用方负责计数和带业务上下文的日志。SAVEPOINT 自身的
/// 建立、提交或回滚失败仍向上传播，因为此时无法保证事务可继续。
pub async fn execute_row_isolated<'q>(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    query: Query<'q, Postgres, PgArguments>,
) -> Result<Result<u64, sqlx::Error>, AppError> {
    let mut savepoint = sqlx::Acquire::begin(&mut **tx).await?;
    let result: Result<PgQueryResult, sqlx::Error> = query.execute(&mut *savepoint).await;
    match result {
        Ok(result) => {
            savepoint.commit().await?;
            Ok(Ok(result.rows_affected()))
        }
        Err(error) => {
            savepoint.rollback().await?;
            Ok(Err(error))
        }
    }
}

/// 纯函数分流唯一冲突：MAC 索引与同设备网口重名使用不同友好消息。
fn interface_unique_message(
    is_unique: bool,
    constraint: Option<&str>,
    mac: Option<&str>,
) -> Option<foims_common::AppMessage> {
    if !is_unique {
        return None;
    }
    if constraint == Some(crate::helpers::MAC_UNIQUE_INDEX) {
        Some(msg("server.device.interface.mac_exists").with("mac", mac.unwrap_or_default()))
    } else {
        Some(msg("server.device.interface.name_exists"))
    }
}

/// 将网口写入的唯一约束冲突映射为 409；非唯一错误返回 None，由调用方保留原错误。
pub fn interface_unique_conflict(error: &sqlx::Error, mac: Option<&str>) -> Option<AppError> {
    let sqlx::Error::Database(db_err) = error else {
        return None;
    };
    interface_unique_message(db_err.is_unique_violation(), db_err.constraint(), mac)
        .map(AppError::Conflict)
}

/// 设备详情与更新后回读共用列清单，避免多份 SELECT 漂移。
pub const DEVICE_DETAIL_COLUMNS: &str =
    "d.id, d.name, d.hostname, d.device_type, d.brand, d.model, d.serial_number,
     d.workstation_id, d.position_id, d.room_id,
     d.template_id, d.seller,
     d.snmp_version, d.snmp_community, d.snmp_username,
     d.snmp_auth_protocol, d.snmp_auth_password,
     d.snmp_priv_protocol, d.snmp_priv_password, d.snmp_port,
     d.ipmi_username, d.ipmi_password, d.ipmi_port, d.ipmi_auth_algo,
     d.power_watts, d.description,
     d.workstation_name, d.room_name, d.cabinet_id, d.cabinet_name,
     d.start_u, d.end_u, d.template_name,
     d.created_at::TIMESTAMPTZ, d.updated_at::TIMESTAMPTZ";

/// 清理无引用网卡；`only_ids` 为 None 时清理本设备全部孤儿。
///
/// 网卡表单允许提交暂无端口的新网卡，末尾二次清理必须限定为本轮开始前
/// 已存在的 id，不能删除用户本轮显式保留或新建的空网卡。
pub async fn delete_orphan_nics(
    conn: &mut PgConnection,
    device_id: Uuid,
    only_ids: Option<&[Uuid]>,
) -> Result<u64, AppError> {
    let result = sqlx::query(
        "DELETE FROM device_nics n
         WHERE n.device_id = $1
           AND ($2::uuid[] IS NULL OR n.id = ANY($2))
           AND NOT EXISTS (
               SELECT 1 FROM device_interfaces di
                WHERE di.device_id = $1 AND di.nic_id = n.id
           )",
    )
    .bind(device_id)
    .bind(only_ids)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_accepts_first_and_newer_batches() {
        let generation = SyncGeneration::from_value(10);
        assert!(generation.is_fresh(None));
        assert!(generation.is_fresh(Some(9)));
        assert!(generation.is_fresh(Some(10)));
        assert!(!generation.is_fresh(Some(11)));
    }

    #[test]
    fn generation_rejects_only_older_batches() {
        let current = Some(42);
        assert!(!SyncGeneration::from_value(41).is_fresh(current));
        assert!(SyncGeneration::from_value(42).is_fresh(current));
        assert!(SyncGeneration::from_value(43).is_fresh(current));
    }

    #[tokio::test]
    async fn manual_write_without_commit_does_not_advance_generation() {
        let device_id = Uuid::new_v4();
        let waiting = next_generation();
        let manual = lock_manual_interface_write(device_id)
            .await
            .unwrap_or_else(|e| panic!("人工写锁应可获取: {e}"));
        drop(manual);

        let result = lock_fresh_sync(device_id, INTERFACE_SYNC_KIND, waiting).await;
        assert!(
            result.is_ok(),
            "人工写未提交/未推进时，等待中的旧批次不应被拒绝"
        );
    }

    #[tokio::test]
    async fn committed_manual_write_rejects_waiting_old_batch() {
        let device_id = Uuid::new_v4();
        let waiting = next_generation();
        let manual = lock_manual_interface_write(device_id)
            .await
            .unwrap_or_else(|e| panic!("人工写锁应可获取: {e}"));
        manual.mark_applied();
        drop(manual);

        let result = lock_fresh_sync(device_id, INTERFACE_SYNC_KIND, waiting).await;
        assert!(
            result.is_err(),
            "人工写推进代次后，更早领取的采集批次必须被拒绝"
        );
    }

    #[test]
    fn interface_unique_messages_are_specific() {
        let mac = interface_unique_message(
            true,
            Some(crate::helpers::MAC_UNIQUE_INDEX),
            Some("AA:BB:CC:DD:EE:FF"),
        );
        let Some(mac) = mac else {
            panic!("MAC 唯一冲突应生成消息");
        };
        assert_eq!(mac.key(), "server.device.interface.mac_exists");
        assert_eq!(
            mac.params_map()
                .and_then(|params| params.get("mac").cloned()),
            Some("AA:BB:CC:DD:EE:FF".to_string())
        );

        let name = interface_unique_message(true, Some("device_interfaces_name_key"), None);
        assert_eq!(
            name.map(|message| message.key().to_string()),
            Some("server.device.interface.name_exists".to_string())
        );
        assert!(interface_unique_message(false, None, None).is_none());
    }
}
