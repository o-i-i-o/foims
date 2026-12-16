//! 日志语言集合的解析与校验。

use foims_common::config::I18nConfig;

/// 日志系统解析后的语言配置。
#[derive(Debug, Clone)]
pub struct LogI18nConfig {
    /// 控制台日志语言（单值）
    pub console_lang: String,
    /// 日志文件语言集合（每个语言一个文件）
    pub file_langs: Vec<String>,
    /// 配置错误说明（英文，用于回退模式下提示），正常为 None
    pub config_error: Option<String>,
}

/// 解析并校验日志语言配置。
///
/// 校验失败（语言不在 supported_languages 内、文件语言集合为空等）时
/// 回退为「控制台 en + 文件 en」并记录错误原因。
pub fn resolve_log_i18n_config(i18n: Option<&I18nConfig>) -> LogI18nConfig {
    let fallback = || LogI18nConfig {
        console_lang: "en".to_string(),
        file_langs: vec!["en".to_string()],
        config_error: None,
    };

    let Some(cfg) = i18n else {
        return fallback();
    };

    let supported = &cfg.supported_languages;
    let console = cfg.log_language.trim().to_lowercase();

    let fail = |reason: String| LogI18nConfig {
        console_lang: "en".to_string(),
        file_langs: vec!["en".to_string()],
        config_error: Some(reason),
    };

    if supported.is_empty() {
        return fail("supported_languages is empty".to_string());
    }

    if !supported.iter().any(|s| s.eq_ignore_ascii_case(&console)) {
        return fail(format!(
            "log_language '{console}' is not in supported_languages {supported:?}"
        ));
    }

    // 文件语言缺省跟随控制台语言
    let requested = cfg
        .logfiles_i18n_out
        .clone()
        .unwrap_or_else(|| vec![console.clone()]);

    if requested.is_empty() {
        return fail("logfiles_i18n_out is empty".to_string());
    }

    if let Some(bad) = requested
        .iter()
        .find(|l| !supported.iter().any(|s| s.eq_ignore_ascii_case(l.trim())))
    {
        return fail(format!(
            "logfiles_i18n_out contains '{bad}' which is not in supported_languages {supported:?}"
        ));
    }

    let mut file_langs: Vec<String> = Vec::new();
    for lang in requested {
        let lang = lang.trim().to_lowercase();
        if !lang.is_empty() && !file_langs.contains(&lang) {
            file_langs.push(lang);
        }
    }

    LogI18nConfig {
        console_lang: console.to_lowercase(),
        file_langs,
        config_error: None,
    }
}
