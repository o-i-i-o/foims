//! 进程级 HTTP 中间件、CORS 与 panic 诊断。

use std::panic;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, header};
use axum::middleware::Next;
use axum::response::Response;
use tower_http::cors::{AllowOrigin, CorsLayer};

use foims::app_state::AppState;
use foims_common::config::Config;

/// 安装全局 panic 钩子：位置 + 消息 + 堆栈一次性写入 error 日志，
/// 避免 tokio 任务 panic 后只剩一条无上下文的 abort 记录。
pub(crate) fn setup_panic_handler() {
    panic::set_hook(Box::new(|panic_info| {
        let backtrace = std::backtrace::Backtrace::capture();
        let msg = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic".to_string()
        };

        let location = panic_info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());

        tracing::error!(
            "程序发生严重panic!\n\
             位置: {}\n\
             消息: {}\n\
             堆栈追踪:\n{}",
            location,
            msg,
            backtrace
        );
    }));
}

/// 全局安全响应头：点击劫持（CSP + X-Frame-Options）、MIME 嗅探、引用来源。
pub(super) async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;

    // frame-ancestors 只能通过 HTTP 头设置，不能通过 <meta> 元素传递
    res.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
    );
    res.headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );

    res
}

/// 数据库连接池请求指标接线：/api 请求经此写入 `DbPool::metrics`
/// （总请求数/在途数/失败数/平均 API 耗时），这些指标不表示数据库连接获取等待。
pub(super) async fn db_pool_metrics_middleware(
    State(app_state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    // 初始化模式无连接池（或非 API 路径）：不计数直接放行
    let Some(db_pool) = app_state.pool.as_ref() else {
        return next.run(req).await;
    };
    if !req.uri().path().starts_with("/api") {
        return next.run(req).await;
    }

    // begin_request 返回守卫：handler panic 展开时经 Drop 兜底回退等待计数
    let guard = db_pool.metrics.begin_request();
    let res = next.run(req).await;
    guard.finish(res.status().into());
    res
}

/// CORS 白名单：配置项 cors_allowed_origins + 由 public_url 推导的同源地址。
pub(super) fn build_cors_layer(config: &Config) -> CorsLayer {
    let mut allowed_origins = config.server.cors_allowed_origins.clone();

    let public_url = config
        .server
        .public_url
        .trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    allowed_origins.push(format!("http://{}", public_url));
    allowed_origins.push(format!("https://{}", public_url));

    let allowed_origins = Arc::new(allowed_origins);

    let allow_origin = AllowOrigin::predicate(
        move |origin: &HeaderValue, _parts: &axum::http::request::Parts| {
            let Some(origin_str) = origin.to_str().ok() else {
                return false;
            };
            // 仅精确匹配（含可选的显式 :80/:443 端口写法）。
            // 此前用 starts_with 前缀匹配，http://localhost.evil.com:80 这类
            // 后缀域名可绕过且 allow_credentials(true)（见 security-review A-10）
            allowed_origins.iter().any(|allowed| {
                let base = allowed.trim_end_matches('/');
                if origin_str == allowed || origin_str == base {
                    return true;
                }
                // 允许显式补写默认端口（http→:80 / https→:443）
                let with_port = if base.starts_with("https://") {
                    format!("{base}:443")
                } else {
                    format!("{base}:80")
                };
                origin_str == with_port
            })
        },
    );

    CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::ACCEPT,
            header::ACCEPT_LANGUAGE,
            header::ORIGIN,
        ])
        .allow_credentials(true)
        .max_age(std::time::Duration::from_secs(3600))
        .allow_origin(allow_origin)
}
