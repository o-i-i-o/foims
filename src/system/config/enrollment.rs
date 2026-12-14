//! agent 共享注册令牌：查看明文与重新生成。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::Serialize;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::log_info;
use foims_common::msg;

/// 共享注册令牌响应载荷（GET /api/agents/enrollment-token 与 regenerate 共用）
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct EnrollmentTokenResponse {
    pub enrollment_token: String,
}

/// GET /api/agents/enrollment-token：查看共享注册令牌（明文仅本端点返回，
/// 系统配置端点中该字段与数据库密码/JWT 密钥同口径掩码展示）。
pub async fn get_enrollment_token(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AdminOrSecAdminUser,
) -> Result<Response, AppError> {
    let config = state.config_snapshot();
    let token = config.agent.enrollment_token.trim().to_string();
    if !foims_common::net::valid_enrollment_token(&token) {
        return Err(AppError::Conflict(msg(
            "server.agent.enrollment_token_missing",
        )));
    }
    Ok(foims_common::ok_json(
        EnrollmentTokenResponse {
            enrollment_token: token,
        },
        "server.agent.enrollment_token_retrieved",
    ))
}

/// POST /api/agents/enrollment-token/regenerate：重新生成共享注册令牌。
/// 共享槽刷新后旧令牌即刻失效：已部署 agent 的上报将被 401 拒收，需
/// 重新下载配置包覆盖安装；令牌独立成行密文落库，不改配置文件。
pub async fn regenerate_enrollment_token(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AdminOrSecAdminUser,
) -> Result<Response, AppError> {
    let _write_guard = state.config_write_lock.lock().await;

    let token =
        foims_collect_service::config_store::regenerate_enrollment_token(&state.pool()?.get_conn())
            .await?;

    // 以共享槽为基底刷新令牌：令牌不在配置文件中，无需写盘
    let mut new_config = (*state.config_snapshot()).clone();
    new_config.agent.enrollment_token = token.clone();

    state.store_config(Arc::new(new_config));

    log_info!("log.system.enrollment_token_regenerated");

    Ok(foims_common::ok_json(
        EnrollmentTokenResponse {
            enrollment_token: token,
        },
        "server.agent.enrollment_token_regenerated",
    ))
}
