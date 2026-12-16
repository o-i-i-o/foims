//! 初始化 HTTP 接口。

use foims_common::msg;

use crate::InitError;
mod database_ops;
mod db_config;
mod import_sync;
mod init;
mod status;

pub use database_ops::{clear_database, create_database_api, import_database_from_file};
pub use db_config::test_db_connection;
pub use init::{init_db, init_system};
pub use status::{check_db_status, check_init_status, check_pgsql, restart_program};

/// 数据库破坏性操作的进程内互斥锁。
///
/// 同一进程的建库、导入、清空与初始化补表共用此锁，守卫必须跨备份、
/// DROP/CREATE DATABASE、psql 导入、建表和列校验全程持有，不能只保护
/// 单条 SQL。tokio 互斥锁守卫可以跨 await，且不会阻塞执行线程。
///
/// 限制：该锁不跨进程。多实例部署时还需在连接 postgres 系统库的专用
/// 连接上持有固定 bigint 键的 pg_advisory_lock，直到结构校验完成后再
/// 显式解锁；连接断开也会由 PostgreSQL 自动释放会话级锁。
static DATABASE_OPERATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 获取数据库操作锁；等待期间不占用执行线程。
pub(super) async fn acquire_database_operation_lock() -> tokio::sync::MutexGuard<'static, ()> {
    DATABASE_OPERATION_LOCK.lock().await
}

/// 把已取得操作锁的破坏性流程移交独立任务。
///
/// HTTP handler 只等待结果；请求取消会放弃接收端，但不会中止已 detach 的
/// 操作任务，因此备份、DROP/CREATE、psql 导入和结构校验不会在中途因断连
/// 释放操作锁。调用方没有任务 ID/状态查询；重试会在锁上等待前一次操作结束。
pub(super) fn spawn_database_operation<F, Fut, T>(
    guard: tokio::sync::MutexGuard<'static, ()>,
    operation: F,
) -> tokio::sync::oneshot::Receiver<Result<T, InitError>>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T, InitError>> + Send + 'static,
    T: Send + 'static,
{
    let (sender, receiver) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _guard = guard;
        let result = operation().await;
        // HTTP 已断开时接收端消失；结果无需投递，锁仍由本任务持有到结束。
        let _ = sender.send(result);
    });
    receiver
}

/// 获取锁后在独立任务执行；等待锁期间 HTTP 取消仍可取消排队，不会留下
/// 一个取消后才开始执行的破坏性请求。
pub(super) async fn run_database_operation<F, Fut, T>(operation: F) -> Result<T, InitError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T, InitError>> + Send + 'static,
    T: Send + 'static,
{
    let guard = acquire_database_operation_lock().await;
    spawn_database_operation(guard, operation)
        .await
        .map_err(|error| {
            InitError::Internal(msg("server.init.db.psql_task_failed").with("error", error))
        })?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 锁在守卫持有期间不可重入，释放后其他流程可以继续获取
    #[tokio::test]
    async fn 数据库操作锁全程互斥且可释放() {
        let guard = acquire_database_operation_lock().await;
        tokio::task::yield_now().await;
        assert!(DATABASE_OPERATION_LOCK.try_lock().is_err());
        drop(guard);

        let guard = acquire_database_operation_lock().await;
        drop(guard);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http等待端取消不会提前释放操作锁() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        {
            let operation = run_database_operation(move || async move {
                let _ = started_tx.send(());
                let _ = release_rx.await;
                Ok(())
            });
            tokio::pin!(operation);
            // 先让操作排队并取得锁，再离开作用域取消 HTTP 等待 future。
            tokio::select! {
                _ = &mut operation => {}
                _ = started_rx => {}
            }
        }
        assert!(DATABASE_OPERATION_LOCK.try_lock().is_err());

        let _ = release_tx.send(());
        for _ in 0..100 {
            if DATABASE_OPERATION_LOCK.try_lock().is_ok() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("后台操作结束后锁应释放");
    }
}
