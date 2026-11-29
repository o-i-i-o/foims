//! 等保密码策略：读取（未配置时取三级默认值）与保存。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;

/// GET /api/system/password-policy：读取密码策略（未配置时返回等保三级默认值；
/// 策略非机密，登录即可读）。
pub async fn get_password_policy(State(state): State<Arc<AppState>>) -> Result<Response, AppError> {
    let policy = foims_auth::password_policy::load(&state.pool()?.get_conn()).await;
    Ok(foims_common::ok_json(
        policy,
        "server.system.config_retrieved",
    ))
}

/// PUT /api/system/password-policy：保存密码策略（长度下限 8、各数值范围由模块内钳制）。
pub async fn update_password_policy(
    State(state): State<Arc<AppState>>,
    _secadmin: foims_auth::extractor::SecAdminUser,
    AppJson(req): AppJson<foims_auth::password_policy::PasswordPolicy>,
) -> Result<Response, AppError> {
    foims_auth::password_policy::save(&state.pool()?.get_conn(), &req).await?;
    Ok(foims_common::ok_json(
        (),
        "server.system.password_policy_updated",
    ))
}
