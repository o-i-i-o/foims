//! 日志语言设置：受支持语言列表与当前语言切换。

use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::app_state::AppState;
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::config::I18nConfig;
use foims_common::msg;

use super::store::{load_effective_config, save_config_to_file};

#[derive(Debug, Serialize, Deserialize, Validate, ts_rs::TS)]
#[ts(export)]
pub struct UpdateLanguageRequest {
    #[validate(length(min = 2, max = 5, message = "server.system.validation.language_length"))]
    pub language: String,
}

/// 受支持语言条目（GET /api/system/languages）
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct SupportedLanguage {
    pub code: String,
    pub name: String,
    pub native_name: String,
}

/// GET /api/system/languages：内置支持语言列表（en/zh）。
pub async fn get_supported_languages() -> Result<Response, AppError> {
    let supported_languages = vec![
        SupportedLanguage {
            code: "en".to_string(),
            name: "English".to_string(),
            native_name: "English".to_string(),
        },
        SupportedLanguage {
            code: "zh".to_string(),
            name: "Chinese".to_string(),
            native_name: "中文".to_string(),
        },
    ];

    Ok(foims_common::ok_json(
        supported_languages,
        "server.system.languages_retrieved",
    ))
}

/// PUT /api/system/language：设置日志语言（仅 en/zh，其余值返回校验错误）。
pub async fn update_language_setting(
    State(state): State<Arc<AppState>>,
    _sysadmin: foims_auth::extractor::SysAdminUser,
    AppJson(req): AppJson<UpdateLanguageRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    let language = req.language.to_lowercase();
    if language != "en" && language != "zh" {
        return Err(AppError::Validation(msg(
            "server.system.language_unsupported",
        )));
    }

    let _write_guard = state.config_write_lock.lock().await;

    let mut current_config = load_effective_config(&state).await?;

    // 在已加载配置基础上仅更新 log_language 字段，保留 supported_languages /
    // logfiles_i18n_out 等其余 i18n 设置；配置中尚无 [i18n] 段时新建并带默认支持语言列表
    let mut i18n = current_config.i18n.clone().unwrap_or_else(|| I18nConfig {
        log_language: String::new(),
        supported_languages: vec!["zh".to_string(), "en".to_string()],
        logfiles_i18n_out: None,
    });
    i18n.log_language = language;
    current_config.i18n = Some(i18n);

    save_config_to_file(&current_config).await.map_err(|e| {
        AppError::Internal(msg("server.system.config_save_failed").with("error", e))
    })?;

    state.store_config(Arc::new(current_config));

    // 订阅器的 target 过滤与文件层在启动时构建，保存后需重启才改变控制台/文件语言。
    Ok(foims_common::ok_json((), "server.system.language_updated"))
}
