//! 定时任务的 PostgreSQL 会话级咨询锁。
//!
//! 会话锁由当前连接持有，不随事务提交释放；连接断开时由 PostgreSQL 自动释放。
//! 因此认领事务可以保持短小，而任务执行期间仍能与手动触发及其他调度实例互斥。

use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgAdvisoryLock, PgAdvisoryLockGuard, PgAdvisoryLockKey, PgConnection};
use sqlx::{Either, PgPool, Postgres};
use uuid::Uuid;

/// 定时任务咨询锁的统一命名空间前缀。
///
/// FNV-1a 64 位哈希是明确、稳定的字节算法，不依赖 `DefaultHasher` 的版本相关实现。
/// 前缀用于避免与数据库中其他用途的整数键碰撞；修改前缀或编码会改变全部任务的锁键。
const TASK_LOCK_KEY_PREFIX: &[u8] = b"foims:scheduled-task:v1";
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// 由任务 ID 计算 PostgreSQL 单整数咨询锁键。
///
/// UUID 固定按大端字节编码，跨平台、跨 Rust 版本结果一致。
pub fn task_advisory_lock_key(id: Uuid) -> i64 {
    let mut hash = FNV_OFFSET_BASIS;
    for byte in TASK_LOCK_KEY_PREFIX
        .iter()
        .copied()
        .chain(id.as_bytes().iter().copied())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    i64::from_be_bytes(hash.to_be_bytes())
}

type PooledLockGuard = PgAdvisoryLockGuard<AcquiringPoolConnection>;

/// `pg_try_advisory_lock` 获取期间的连接生命周期守卫。
///
/// SQLx 0.9.1 的该查询不是 cancel-safe：future 被丢弃时无法知道锁是否已经
/// 获取。因此默认让连接在 Drop 时关闭；只有拿到确定结果后才通过共享标记
/// 撤防，成功 guard 与未获锁连接仍可正常归还连接池。
struct AcquiringPoolConnection {
    conn: PoolConnection<Postgres>,
    close_on_drop: Arc<AtomicBool>,
}

impl AcquiringPoolConnection {
    fn new(conn: PoolConnection<Postgres>) -> Self {
        Self {
            conn,
            close_on_drop: Arc::new(AtomicBool::new(true)),
        }
    }

    fn close_on_drop_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.close_on_drop)
    }

    fn disarm(&self) {
        self.close_on_drop.store(false, Ordering::Release);
    }
}

impl Drop for AcquiringPoolConnection {
    fn drop(&mut self) {
        if self.close_on_drop.load(Ordering::Acquire) {
            // 关闭会终止该后端会话，PostgreSQL 随之释放可能已获取的会话锁。
            self.conn.close_on_drop();
        }
    }
}

impl Deref for AcquiringPoolConnection {
    type Target = PgConnection;

    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl DerefMut for AcquiringPoolConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}

impl AsRef<PgConnection> for AcquiringPoolConnection {
    fn as_ref(&self) -> &PgConnection {
        &self.conn
    }
}

impl AsMut<PgConnection> for AcquiringPoolConnection {
    fn as_mut(&mut self) -> &mut PgConnection {
        &mut self.conn
    }
}

/// 已持有会话级咨询锁的任务执行守卫。
///
/// 守卫始终独占同一条池连接；执行任务体时可以使用连接池中的其他连接。
/// 正常结束应调用 [`Self::release`] 显式解锁；提前返回或 future 被丢弃时，
/// SQLx 会在该连接下次使用或归还连接池时排队执行解锁，连接意外断开则由数据库释放。
pub struct TaskExecutionLock {
    guard: PooledLockGuard,
}

impl TaskExecutionLock {
    /// 在持有锁的同一连接上开启短事务，用于认领或结果写回。
    pub async fn begin(&mut self) -> Result<sqlx::Transaction<'_, Postgres>, sqlx::Error> {
        use sqlx::Connection;
        self.guard.begin().await
    }

    /// 显式执行 `pg_advisory_unlock` 并归还连接。
    pub async fn release(self) -> Result<(), sqlx::Error> {
        self.guard.release_now().await?;
        Ok(())
    }
}

/// 尝试获取任务的会话级排他锁；已被其他执行路径持有时返回 `None`。
pub async fn try_acquire_task_execution_lock(
    pool: &PgPool,
    task_id: Uuid,
) -> Result<Option<TaskExecutionLock>, sqlx::Error> {
    let advisory =
        PgAdvisoryLock::with_key(PgAdvisoryLockKey::BigInt(task_advisory_lock_key(task_id)));
    let connection = pool.acquire().await?;
    let acquiring = AcquiringPoolConnection::new(connection);
    let close_on_drop = acquiring.close_on_drop_handle();
    match advisory.try_acquire(acquiring).await {
        Ok(Either::Left(guard)) => {
            close_on_drop.store(false, Ordering::Release);
            Ok(Some(TaskExecutionLock { guard }))
        }
        Ok(Either::Right(connection)) => {
            connection.disarm();
            Ok(None)
        }
        Err(error) => {
            // acquiring 随错误返回值丢弃；保留关闭标记，不能复用状态不明的连接。
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 锁键_固定uuid结果不随版本漂移() {
        // 固定值同时覆盖前缀、UUID 大端编码与 FNV-1a 运算，禁止无意更改算法。
        assert_eq!(
            task_advisory_lock_key(Uuid::from_u128(0)),
            -6_694_080_154_886_918_691
        );
        assert_eq!(
            task_advisory_lock_key(Uuid::from_u128(1)),
            -6_694_081_254_398_546_902
        );
    }

    #[test]
    fn 不同任务_锁键不同() {
        assert_ne!(
            task_advisory_lock_key(Uuid::from_u128(1)),
            task_advisory_lock_key(Uuid::from_u128(2))
        );
    }
}
