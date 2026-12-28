//! 数据库连接与 API 在途请求指标。

use serde::Serialize;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::log_warn;

/// API 请求的最终处置结果。
///
/// 4xx 表示请求已被正常处理并返回客户端错误，不计入服务端失败；
/// 只有 5xx 与中间件未能正常生成响应的服务端故障计入 failed_requests。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOutcome {
    Handled,
    ServerError,
}

impl From<axum::http::StatusCode> for RequestOutcome {
    fn from(status: axum::http::StatusCode) -> Self {
        if status.is_server_error() {
            Self::ServerError
        } else {
            Self::Handled
        }
    }
}

#[derive(Debug, Default)]
pub struct PoolMetrics {
    pub active_connections: AtomicU32,
    pub idle_connections: AtomicU32,
    pub inflight_requests: AtomicU32,
    pub total_requests: AtomicU64,
    pub failed_requests: AtomicU64,
    pub avg_request_time_ms: AtomicU64,
    pub last_updated: AtomicU64,
    pub leak_warning_count: AtomicU32,
}

impl PoolMetrics {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active_connections: AtomicU32::new(0),
            idle_connections: AtomicU32::new(0),
            inflight_requests: AtomicU32::new(0),
            total_requests: AtomicU64::new(0),
            failed_requests: AtomicU64::new(0),
            avg_request_time_ms: AtomicU64::new(0),
            last_updated: AtomicU64::new(0),
            leak_warning_count: AtomicU32::new(0),
        }
    }

    pub fn record_request_start(&self) {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        self.inflight_requests.fetch_add(1, Ordering::Relaxed);
    }

    /// API 在途请求计数守卫：`record_request_start` 的配对封装。
    /// 正常路径调用 [`RequestMetricGuard::finish`] 记账整个 handler 耗时并消费守卫；
    /// handler panic 展开时经 [`Drop`] 兜底回退 inflight_requests，避免指标单调虚高。
    pub fn begin_request(&self) -> RequestMetricGuard<'_> {
        self.record_request_start();
        RequestMetricGuard {
            metrics: Some(self),
            start: std::time::Instant::now(),
        }
    }

    pub fn record_request_complete(&self, wait_time_ms: u64, outcome: RequestOutcome) {
        self.inflight_requests.fetch_sub(1, Ordering::Relaxed);

        if outcome == RequestOutcome::ServerError {
            self.failed_requests.fetch_add(1, Ordering::Relaxed);
        }

        self.update_avg_request_time(wait_time_ms);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_else(|e| {
                log_warn!("log.db.system_time_abnormal", error = e);
                0
            });
        self.last_updated.store(now, Ordering::Relaxed);
    }

    fn update_avg_request_time(&self, wait_time_ms: u64) {
        let mut current = self.avg_request_time_ms.load(Ordering::Relaxed);
        loop {
            let new_avg = if current == 0 {
                wait_time_ms
            } else {
                (current * 9 + wait_time_ms) / 10
            };
            match self.avg_request_time_ms.compare_exchange_weak(
                current,
                new_avg,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    pub fn update_connection_counts(&self, active: u32, idle: u32) {
        self.active_connections.store(active, Ordering::Relaxed);
        self.idle_connections.store(idle, Ordering::Relaxed);
    }

    pub fn record_leak_warning(&self) {
        self.leak_warning_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> PoolMetricsSnapshot {
        PoolMetricsSnapshot {
            active_connections: self.active_connections.load(Ordering::Relaxed),
            idle_connections: self.idle_connections.load(Ordering::Relaxed),
            inflight_requests: self.inflight_requests.load(Ordering::Relaxed),
            total_requests: self.total_requests.load(Ordering::Relaxed),
            failed_requests: self.failed_requests.load(Ordering::Relaxed),
            avg_request_time_ms: self.avg_request_time_ms.load(Ordering::Relaxed),
            last_updated: self.last_updated.load(Ordering::Relaxed),
            leak_warning_count: self.leak_warning_count.load(Ordering::Relaxed),
        }
    }
}

/// [`PoolMetrics::begin_request`] 返回的 API 请求计数与总耗时守卫。
/// `metrics` 为 `None` 表示已完成记账（finish 消费），Drop 时不再重复回退。
pub struct RequestMetricGuard<'a> {
    metrics: Option<&'a PoolMetrics>,
    start: std::time::Instant,
}

impl RequestMetricGuard<'_> {
    /// 正常路径完成记账：回退在途计数并累计 API 总耗时/成败，随后消费守卫。
    pub fn finish(mut self, outcome: RequestOutcome) {
        if let Some(metrics) = self.metrics.take() {
            metrics.record_request_complete(
                u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX),
                outcome,
            );
        }
    }
}

impl std::ops::Drop for RequestMetricGuard<'_> {
    fn drop(&mut self) {
        // panic 展开路径：完整指标无从判定，仅回退等待计数防止单调虚高
        if let Some(metrics) = self.metrics.take() {
            metrics.inflight_requests.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// 连接池指标快照（GET /api/system/info 的 pool_metrics 载荷）
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct PoolMetricsSnapshot {
    pub active_connections: u32,
    pub idle_connections: u32,
    pub inflight_requests: u32,
    pub total_requests: u64,
    pub failed_requests: u64,
    pub avg_request_time_ms: u64,
    pub last_updated: u64,
    pub leak_warning_count: u32,
}
