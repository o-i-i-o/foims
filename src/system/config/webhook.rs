//! Webhook 通知目标（多目标，通用 / 钉钉 / 企业微信）：配置读写与测试。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::msg;
use foims_notify::webhook;

/// Webhook 目标回显条目（GET /api/system/webhook/config）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct WebhookTargetView {
    pub id: String,
    pub name: String,
    pub channel: webhook::WebhookChannel,
    pub url: String,
    /// 是否已配置钉钉加签密钥（密文不回传，口径同 SMTP has_password）
    pub has_secret: bool,
    /// 通知语言（存量配置无该字段按中文处理）
    pub language: foims_notify::NotifyLang,
    /// 通用渠道自定义推送 JSON 模板（空 = 默认 title/message 格式）
    pub template: String,
    pub ip_change: bool,
    pub agent_alert: bool,
    pub snmp_event: bool,
}

/// Webhook 配置响应载荷（GET /api/system/webhook/config）。
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct WebhookConfigResponse {
    /// 目标列表（每条独立渠道与订阅范围）
    pub targets: Vec<WebhookTargetView>,
}

/// GET /api/system/webhook/config：读取 Webhook 目标列表。
pub async fn get_webhook_config(
    State(state): State<Arc<AppState>>,
    _user: foims_auth::extractor::AuthUser,
) -> Result<Response, AppError> {
    // 解析失败向上报错：配置展示若降级为空列表，管理员保存会把全部目标覆盖丢失
    let targets = webhook::load_webhook_targets_raw(&state.pool()?.get_conn())
        .await
        .map_err(|e| {
            AppError::Internal(msg("server.webhook.config_query_failed").with("error", e))
        })?;

    Ok(foims_common::ok_json(
        WebhookConfigResponse {
            targets: targets
                .into_iter()
                .map(|t| WebhookTargetView {
                    id: t.id,
                    name: t.name,
                    channel: t.channel,
                    url: t.url,
                    has_secret: !t.secret.is_empty(),
                    language: t.language,
                    template: t.template,
                    ip_change: t.scope.ip_change,
                    agent_alert: t.scope.agent_alert,
                    snmp_event: t.scope.snmp_event,
                })
                .collect(),
        },
        "server.webhook.config_retrieved",
    ))
}

/// Webhook 目标保存载荷（PUT /api/system/webhook/config 的列表元素）。
#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct WebhookTargetPayload {
    #[validate(length(min = 1, max = 64, message = "server.webhook.validation.id_length"))]
    pub id: String,
    #[validate(length(max = 100, message = "server.webhook.validation.name_length"))]
    pub name: String,
    pub channel: webhook::WebhookChannel,
    #[validate(length(min = 1, max = 2048, message = "server.webhook.validation.url_length"))]
    pub url: String,
    /// 空 = 保留已存加签密钥（口径同 SMTP 密码留空保持）
    #[validate(length(max = 256, message = "server.webhook.validation.secret_length"))]
    pub secret: String,
    /// 通知语言（缺省按中文处理）
    #[serde(default)]
    pub language: foims_notify::NotifyLang,
    /// 通用渠道自定义推送 JSON 模板（`{{title}}`/`{{message}}` 占位符；
    /// 空 = 默认格式；非 generic 渠道忽略，落库统一置空）
    #[serde(default)]
    #[validate(length(max = 4096, message = "server.webhook.validation.template_length"))]
    pub template: String,
    /// 订阅 IP 地址变更通知（含工位设备更换；缺省按启用处理）
    #[serde(default = "notify_scope_default")]
    pub ip_change: bool,
    /// 订阅主机资源告警通知（缺省按启用处理）
    #[serde(default = "notify_scope_default")]
    pub agent_alert: bool,
    /// 订阅 SNMP 观测事件通知（缺省按启用处理）
    #[serde(default = "notify_scope_default")]
    pub snmp_event: bool,
}

fn notify_scope_default() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateWebhookConfigRequest {
    #[validate(length(max = 20, message = "server.webhook.validation.targets_length"))]
    pub targets: Vec<WebhookTargetPayload>,
}

/// 校验 Webhook URL：必须为 http(s) 地址。
fn validate_webhook_url(field: &str, raw: &str) -> Result<(), AppError> {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Ok(());
    }
    Err(AppError::Validation(
        msg("server.webhook.validation.url_scheme").with("field", field),
    ))
}

/// PUT /api/system/webhook/config：保存 Webhook 目标列表（全量替换）；
/// 加签密钥留空表示保留已存密钥，目标 ID 必须唯一。
pub async fn update_webhook_config(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateWebhookConfigRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    // validator 不递归校验 Vec 内元素，逐条显式校验并检查 ID 唯一性
    let mut seen_ids = std::collections::HashSet::with_capacity(req.targets.len());
    for target in &req.targets {
        target.validate()?;
        if !seen_ids.insert(target.id.as_str()) {
            return Err(AppError::Validation(
                msg("server.webhook.validation.id_duplicated").with("id", &target.id),
            ));
        }
        validate_webhook_url("url", &target.url)?;
        // 通用渠道自定义模板落库前校验：渲染样例文案后必须可解析为 JSON
        if target.channel == webhook::WebhookChannel::Generic && !target.template.trim().is_empty()
        {
            webhook::validate_generic_template(&target.template)?;
        }
    }

    let upserts = req
        .targets
        .iter()
        .map(|t| webhook::WebhookTargetUpsert {
            id: t.id.clone(),
            name: t.name.clone(),
            channel: t.channel,
            url: t.url.clone(),
            // 留空 = 保留已存密钥（由 save 内部按 id 合并）
            secret: if t.secret.is_empty() {
                None
            } else {
                Some(t.secret.clone())
            },
            language: t.language,
            // 模板仅通用渠道有效，其余渠道统一置空避免无效数据
            template: if t.channel == webhook::WebhookChannel::Generic {
                t.template.clone()
            } else {
                String::new()
            },
            scope: foims_notify::NotifyScope {
                ip_change: t.ip_change,
                agent_alert: t.agent_alert,
                snmp_event: t.snmp_event,
            },
        })
        .collect::<Vec<_>>();

    webhook::save_webhook_targets(&state.pool()?.get_conn(), &upserts).await?;

    Ok(foims_common::ok_json((), "server.webhook.config_updated"))
}

#[derive(Debug, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct TestWebhookRequest {
    #[validate(length(min = 1, max = 64, message = "server.webhook.validation.id_length"))]
    pub target_id: String,
}

/// POST /api/system/webhook/test：向指定目标发送测试消息（依赖已保存配置）。
pub async fn test_webhook(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<TestWebhookRequest>,
) -> Result<Response, AppError> {
    req.validate()?;
    webhook::test_webhook_target(&state.pool()?.get_conn(), &req.target_id).await?;
    Ok(foims_common::ok_json((), "server.webhook.test_success"))
}
