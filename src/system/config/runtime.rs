//! 进程启动时刻记录：供服务状态计算 FOIMS 运行时长。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static START_TIME: AtomicU64 = AtomicU64::new(0);

pub fn record_start_time() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    START_TIME.store(now, Ordering::SeqCst);
}

pub fn init_start_time() {
    record_start_time();
}

/// 本进程启动时刻（UNIX 秒），供服务状态计算 FOIMS 运行时长。
pub fn start_time() -> u64 {
    START_TIME.load(Ordering::SeqCst)
}
