//! 初始化 HTTP 接口。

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
}
