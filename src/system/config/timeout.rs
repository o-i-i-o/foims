//! 会话超时与页面超时配置：读取当前值并按需落盘（null 为清除配置）。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::msg;

use super::store::{load_effective_config, save_config_to_file};

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateSessionTimeoutRequest {
    pub session_timeout: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdatePageTimeoutRequest {
    pub page_timeout: Option<u64>,
}

/// 会话超时配置响应载荷（GET /api/system/session-timeout）
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct SessionTimeoutConfig {
    pub session_timeout: Option<u64>,
}

/// GET /api/system/session-timeout：读取会话超时配置。
pub async fn get_session_timeout_config(
    State(state): State<Arc<AppState>>,
) -> Result<Response, AppError> {
    let config = state.config_snapshot();
    Ok(foims_common::ok_json(
        SessionTimeoutConfig {
            session_timeout: config.server.session_timeout,
        },
        "server.system.session_timeout_retrieved",
    ))
}

/// PUT /api/system/session-timeout：更新会话超时并落盘（null 为清除配置）。
pub async fn update_session_timeout_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateSessionTimeoutRequest>,
) -> Result<Response, AppError> {
    let _write_guard = state.config_write_lock.lock().await;

    let mut current_config = load_effective_config(&state).await?;

    current_config.server.session_timeout = req.session_timeout;

    save_config_to_file(&current_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;

    state.store_config(Arc::new(current_config));

    Ok(foims_common::ok_json(
        (),
        "server.system.session_timeout_updated",
    ))
}

/// 页面超时配置响应载荷（GET /api/system/page-timeout）
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct PageTimeoutConfig {
    pub page_timeout: Option<u64>,
}

/// GET /api/system/page-timeout：读取页面超时配置。
pub async fn get_page_timeout_config(
    State(state): State<Arc<AppState>>,
) -> Result<Response, AppError> {
    let config = state.config_snapshot();
    Ok(foims_common::ok_json(
        PageTimeoutConfig {
            page_timeout: config.server.page_timeout,
        },
        "server.system.page_timeout_retrieved",
    ))
}

/// PUT /api/system/page-timeout：更新页面超时并落盘（null 为清除配置）。
pub async fn update_page_timeout_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdatePageTimeoutRequest>,
) -> Result<Response, AppError> {
    let _write_guard = state.config_write_lock.lock().await;

    let mut current_config = load_effective_config(&state).await?;

    current_config.server.page_timeout = req.page_timeout;

    save_config_to_file(&current_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;

    state.store_config(Arc::new(current_config));

    Ok(foims_common::ok_json(
        (),
        "server.system.page_timeout_updated",
    ))
}
