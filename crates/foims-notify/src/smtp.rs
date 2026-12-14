//! SMTP 邮件渠道：多服务器配置读取（密码 AES-GCM 加密存储）、发送与
//! 订阅收件人解析。
//!
//! 服务器列表存于 `system_configs`（config_type='smtp'，key='servers'，
//! JSON 对象数组），每台服务器独立配置主机/端口/账号/密码/发件人与
//! TLS 模式；列表第一台为默认服务器，供密码重置、验证码等系统邮件使用。
//! 通知邮件收件人可各自指定 SMTP 服务器（`MailRecipient.smtp_server_id`），
//! 未指定或指向已删除服务器时回落默认服务器。
//!
//! 通过 lettre 发送邮件，所有函数统一返回 `Result<_, AppError>`，
//! 与项目错误处理风格保持一致。
//!
//! 通知收件人存于 `system_configs`（config_type='notification'，
//! key='email_recipients'，JSON 对象数组）：每个收件人（系统用户）以
//! `NotifyScope` 独立订阅通知类型，发送时按类型过滤收件人，与 Webhook
//! 渠道（[`crate::webhook`]）彼此独立、互不依赖。业务事件的文案组装
//! （标题/正文）留在各生产方 crate，本模块只按 `(title, body)` 发送。

use std::time::Duration;

use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, Message, SmtpTransport, Transport};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use foims_common::AppError;
use foims_common::crypto::{decrypt_password_async, encrypt_password_async};
use foims_common::{log_error, log_warn, msg};

use crate::kind::{NotifyKind, NotifyScope};
use crate::lang::{LocalizedText, NotifyLang};

const SMTP_TIMEOUT: Duration = Duration::from_secs(30);
const SPAWN_BLOCKING_TIMEOUT: Duration = Duration::from_secs(60);

/// SMTP 连接加密模式；存储与 API 载荷共用同一枚举，避免字符串口径分叉。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SmtpTlsMode {
    /// 不加密（仅适用于可信内网）
    #[default]
    None,
    /// 隐式 TLS（通常端口 465）
    Ssl,
    /// STARTTLS 升级（通常端口 587）
    Starttls,
}

/// SMTP 服务器列表在 system_configs 中的存储位置
const SMTP_CONFIG_TYPE: &str = "smtp";
const SMTP_SERVERS_KEY: &str = "servers";

/// 发送邮件（带超时保护，阻塞发送移入 spawn_blocking 线程池）。
async fn send_with_timeout(transport: SmtpTransport, email: Message) -> Result<(), AppError> {
    tokio::time::timeout(
        SPAWN_BLOCKING_TIMEOUT,
        tokio::task::spawn_blocking(move || transport.send(&email)),
    )
    .await
    .map_err(|_| AppError::Internal(msg("server.smtp.send_timeout")))?
    .map_err(|e| AppError::Internal(msg("server.smtp.send_task_failed").with("error", e)))?
    .map_err(|e| AppError::Internal(msg("server.smtp.send_failed").with("error", e)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 合法地址解析成功() {
        assert!(parse_address("ops@example.com").is_ok());
        assert!(parse_address("a.b+c@sub.example.co.uk").is_ok());
    }

    #[test]
    fn 非法地址返回校验错误() {
        assert!(parse_address("not-an-email").is_err());
    }

    #[test]
    fn tls模式与_qq_主机构造成功() {
        let base = SmtpServer {
            id: "s1".to_string(),
            name: "默认服务器".to_string(),
            host: "smtp.example.com".to_string(),
            port: 587,
            username: "u".to_string(),
            password: "p".to_string(),
            from: "ops@example.com".to_string(),
            tls_mode: SmtpTlsMode::Starttls,
        };
        assert!(build_smtp_transport(&base).is_ok());
        let ssl = SmtpServer {
            tls_mode: SmtpTlsMode::Ssl,
            ..base.clone()
        };
        assert!(build_smtp_transport(&ssl).is_ok());
        // 明文分支：builder_dangerous 同样只构造不连接
        let insecure = SmtpServer {
            tls_mode: SmtpTlsMode::None,
            host: "mail.example.com".to_string(),
            ..base.clone()
        };
        assert!(build_smtp_transport(&insecure).is_ok());
        // QQ 邮箱即便选择 none 也强制隐式 TLS。
        let qq = SmtpServer {
            tls_mode: SmtpTlsMode::None,
            host: "smtp.qq.com".to_string(),
            ..base
        };
        assert!(build_smtp_transport(&qq).is_ok());
    }

    #[test]
    fn 服务器_json_缺省字段可读() {
        // 迁移脚本写入的历史字段缺失时按空值/明文处理，避免整份列表解析失败
        let server: SmtpServer = serde_json::from_str(
            r#"{"id":"s1","host":"smtp.example.com","port":587,"username":"u","from":"ops@example.com"}"#,
        )
        .unwrap_or_else(|e| panic!("服务器 JSON 应可读: {e}"));
        assert_eq!(server.name, "");
        assert_eq!(server.password, "");
        assert_eq!(server.tls_mode, SmtpTlsMode::None);
    }

    #[test]
    fn 收件人_json_平铺解析与序列化() {
        // scope 以 flatten 平铺存储（无嵌套 scope 对象），缺省字段按启用处理
        let r: MailRecipient = serde_json::from_str(
            r#"{"user_id":"0b9e6b5e-0f1e-4c2a-9d3b-1f2a3b4c5d6e","agent_alert":false}"#,
        )
        .unwrap_or_else(|e| panic!("平铺结构应可读: {e}"));
        assert!(r.scope.ip_change && r.scope.snmp_event);
        assert!(!r.scope.agent_alert);
        // 存量 JSON 无 language 字段：按中文回落处理
        assert_eq!(r.language, NotifyLang::Zh);
    }
}

/// 解析邮箱地址，失败时返回携带原始地址的验证错误。
fn parse_address(raw: &str) -> Result<Address, AppError> {
    raw.parse().map_err(|e| {
        AppError::Validation(
            msg("server.smtp.invalid_address")
                .with("address", raw)
                .with("error", e),
        )
    })
}

/// 使用默认服务器（列表第一台）发送邮件。
pub async fn send_email_async(
    pool: &sqlx::PgPool,
    to_address: &str,
    subject: &str,
    body: &str,
) -> Result<(), AppError> {
    let smtp_config = get_default_smtp_server(pool)
        .await
        .ok_or_else(|| AppError::Validation(msg("server.smtp.not_configured")))?;

    let email = Message::builder()
        .from(parse_address(&smtp_config.from)?.into())
        .to(parse_address(to_address)?.into())
        .subject(subject)
        .body(body.to_string())
        .map_err(|e| AppError::Internal(msg("server.smtp.build_failed").with("error", e)))?;

    let transport = build_smtp_transport(&smtp_config)?;

    send_with_timeout(transport, email).await
}

/// 根据显式 TLS 模式构建传输器；QQ 邮箱沿用隐式 TLS 特例。
fn build_smtp_transport(config: &SmtpServer) -> Result<SmtpTransport, AppError> {
    let credentials = Credentials::new(config.username.clone(), config.password.clone());
    let tls_mode = if config.host == "smtp.qq.com" {
        SmtpTlsMode::Ssl
    } else {
        config.tls_mode
    };

    if matches!(tls_mode, SmtpTlsMode::Ssl | SmtpTlsMode::Starttls) {
        let builder = if tls_mode == SmtpTlsMode::Starttls {
            SmtpTransport::starttls_relay(&config.host)
        } else {
            SmtpTransport::relay(&config.host)
        }
        .map_err(|e| AppError::Internal(msg("server.smtp.connect_failed").with("error", e)))?;
        let transport = builder
            .port(config.port)
            .credentials(credentials)
            .timeout(Some(SMTP_TIMEOUT))
            .build();
        Ok(transport)
    } else {
        log_warn!("log.smtp.insecure_connection", host = config.host);
        Ok(SmtpTransport::builder_dangerous(&config.host)
            .port(config.port)
            .credentials(credentials)
            .timeout(Some(SMTP_TIMEOUT))
            .build())
    }
}

/// 单个 SMTP 服务器配置。
///
/// `password` 按阶段承载不同形态：`load_smtp_servers_raw` /
/// `save_smtp_servers` 中为 AES-GCM 密文，`load_smtp_servers`
/// （发送/测试路径）中为明文。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmtpServer {
    /// 连接加密方式：none / ssl（隐式 TLS）/ starttls。
    #[serde(default)]
    pub tls_mode: SmtpTlsMode,
    /// 服务器 ID（UUID，前端生成；测试端点据此定位已保存服务器）
    pub id: String,
    /// 备注名（便于识别多台服务器；空时列表显示占位符）
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub from: String,
}

/// 保存载荷：`password` 为 `None`（或空串）表示按 id 保留已存密码。
pub struct SmtpServerUpsert {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    pub from: String,
    pub tls_mode: SmtpTlsMode,
}

/// 读取服务器列表（`password` 保持密文形态，供保存合并与配置回显使用）。
///
/// 供配置端点使用：解析失败向上报错（配置展示若降级为空列表，管理员
/// 保存时会把全部服务器覆盖丢失）。
pub async fn load_smtp_servers_raw(pool: &PgPool) -> Result<Vec<SmtpServer>, String> {
    let value = sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = $1 AND key = $2",
    )
    .bind(SMTP_CONFIG_TYPE)
    .bind(SMTP_SERVERS_KEY)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("query failed: {e}"))?;
    match value {
        Some(value) => serde_json::from_str(&value).map_err(|e| format!("parse failed: {e}")),
        None => Ok(Vec::new()),
    }
}

/// 读取服务器列表（密码已解密为明文）；查询失败按无服务器降级并留痕。
/// 单台服务器密码解密失败仅跳过该服务器并留痕，不影响其余服务器。
pub async fn load_smtp_servers(pool: &PgPool) -> Vec<SmtpServer> {
    let raw = match load_smtp_servers_raw(pool).await {
        Ok(raw) => raw,
        Err(e) => {
            log_error!("log.smtp.query_failed", error = e);
            return Vec::new();
        }
    };
    let mut servers = Vec::with_capacity(raw.len());
    for mut server in raw {
        if !server.password.is_empty() {
            match decrypt_password_async(std::mem::take(&mut server.password)).await {
                Ok(plain) => server.password = plain,
                Err(e) => {
                    log_error!(
                        "log.smtp.server_decrypt_failed",
                        id = server.id.clone(),
                        error = e
                    );
                    continue;
                }
            }
        }
        servers.push(server);
    }
    servers
}

/// 默认 SMTP 服务器：列表第一台（供密码重置、验证码等系统邮件使用）。
pub async fn get_default_smtp_server(pool: &PgPool) -> Option<SmtpServer> {
    load_smtp_servers(pool).await.into_iter().next()
}

/// 保存服务器列表（全量替换）：合并「保留已存密码」语义并加密后，
/// 整体写入 servers 单行。
pub async fn save_smtp_servers(
    pool: &PgPool,
    upserts: &[SmtpServerUpsert],
) -> Result<(), AppError> {
    let existing = load_smtp_servers_raw(pool)
        .await
        .map_err(|e| AppError::Internal(msg("server.smtp.config_query_failed").with("error", e)))?;

    let mut cipher_servers = Vec::with_capacity(upserts.len());
    for upsert in upserts {
        let password = match upsert.password.as_deref().map(str::trim) {
            Some(plain) if !plain.is_empty() => encrypt_password_async(plain.to_string())
                .await
                .map_err(|e| {
                    AppError::Internal(msg("server.smtp.password_encrypt_failed").with("error", e))
                })?,
            // 留空 = 保留该 id 已存密码；新服务器没有可保留的密码时拒绝保存
            _ => {
                let existing_password = existing
                    .iter()
                    .find(|s| s.id == upsert.id)
                    .map(|s| s.password.clone())
                    .unwrap_or_default();
                if existing_password.is_empty() {
                    return Err(AppError::Validation(msg(
                        "server.smtp.not_configured_password",
                    )));
                }
                existing_password
            }
        };
        cipher_servers.push(SmtpServer {
            id: upsert.id.clone(),
            name: upsert.name.trim().to_string(),
            host: upsert.host.trim().to_string(),
            port: upsert.port,
            username: upsert.username.trim().to_string(),
            password,
            from: upsert.from.trim().to_string(),
            tls_mode: upsert.tls_mode,
        });
    }

    let value = serde_json::to_string(&cipher_servers)
        .map_err(|e| AppError::Internal(msg("server.system.serialize_failed").with("error", e)))?;
    sqlx::query(
        "INSERT INTO system_configs (config_type, key, value) VALUES ($1, $2, $3)
         ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(SMTP_CONFIG_TYPE)
    .bind(SMTP_SERVERS_KEY)
    .bind(&value)
    .execute(pool)
    .await
    .map_err(|e| AppError::Database(msg("server.db.operation_failed").with("error", e)))?;
    Ok(())
}

/// 向指定服务器自发自收一封测试邮件，验证连通性。
///
/// 测试邮件收件人即该服务器的发件人自身，无通知卡片语言设置来源，
/// 故主题与正文以中英双语并列呈现。
pub async fn test_smtp_connection(pool: &PgPool, server_id: &str) -> Result<(), AppError> {
    let servers = load_smtp_servers(pool).await;
    let server = servers
        .into_iter()
        .find(|s| s.id == server_id)
        .ok_or_else(|| AppError::Validation(msg("server.smtp.server_not_found")))?;

    let email = Message::builder()
        .from(parse_address(&server.from)?.into())
        .to(parse_address(&server.from)?.into())
        .subject("SMTP连接测试 / SMTP Connection Test")
        .body(
            "这是一封SMTP连接测试邮件，无需回复。\nThis is an SMTP connection test email, no reply is needed."
                .to_string(),
        )
        .map_err(|e| AppError::Internal(msg("server.smtp.build_failed").with("error", e)))?;

    let transport = build_smtp_transport(&server)?;

    send_with_timeout(transport, email).await
}

/// 轻量检查是否至少有一台可用的 SMTP 服务器（不解密密码，不写日志）。
///
/// 供登录方式发现等公开端点使用：未配置时邮件登录入口应静默隐藏，
/// 而不是在运行日志里反复产生告警。
pub async fn smtp_configured(pool: &PgPool) -> bool {
    let Ok(servers) = load_smtp_servers_raw(pool).await else {
        return false;
    };
    servers.iter().any(|server| {
        !server.host.is_empty()
            && server.port > 0
            && !server.username.is_empty()
            && !server.from.is_empty()
    })
}

/// 使用指定服务器向用户群发邮件（收件人缺失视为业务错误而非跳过）。
pub async fn send_email_to_users(
    pool: &PgPool,
    server: &SmtpServer,
    user_ids: &[Uuid],
    subject: &str,
    body: &str,
) -> Result<(), AppError> {
    let users = sqlx::query("SELECT email FROM users WHERE id = ANY($1)")
        .bind(user_ids)
        .fetch_all(pool)
        .await?;

    if users.is_empty() {
        return Err(AppError::Validation(msg(
            "server.smtp.recipients_not_found",
        )));
    }

    let mut recipients: Vec<String> = Vec::new();
    for row in users {
        let email: Option<String> = row.get("email");
        if let Some(email) = email {
            recipients.push(email);
        }
    }

    if recipients.is_empty() {
        return Err(AppError::Validation(msg("server.smtp.recipients_no_email")));
    }

    // 收件人全部放 BCC：群发邮箱列表互相不可见（To/Cc 会向全部收件人泄露地址）。
    // BCC 地址仍进入 SMTP 信封（lettre 发送时剥离 BCC 头），邮件可正常投递
    let mut email_builder = Message::builder()
        .from(parse_address(&server.from)?.into())
        .subject(subject);

    for recipient in &recipients {
        email_builder = email_builder.bcc(parse_address(recipient)?.into());
    }

    let email = email_builder
        .body(body.to_string())
        .map_err(|e| AppError::Internal(msg("server.smtp.build_failed").with("error", e)))?;

    let transport = build_smtp_transport(server)?;

    send_with_timeout(transport, email).await
}

/// 通知邮件收件人（系统用户 + 订阅范围）。
///
/// 存储为 `system_configs`（config_type='notification'，key='email_recipients'）
/// JSON 对象数组的元素，scope 以 flatten 平铺存储（无嵌套对象）。
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct MailRecipient {
    /// 收件人用户 ID（发送时经 users 表解析邮箱）
    pub user_id: Uuid,
    /// 通知语言（存量 JSON 无该字段按中文处理）
    #[serde(default)]
    pub language: NotifyLang,
    /// 该收件人使用的 SMTP 服务器 ID（空 = 默认服务器，即列表第一台）
    #[serde(default)]
    pub smtp_server_id: String,
    #[serde(flatten)]
    pub scope: NotifyScope,
}

/// 读取通知邮件收件人及其订阅范围。
///
/// 返回 None 表示「收件人未配置/读取失败，静默跳过发送」：配置缺失是正常
/// 业务状态；配置损坏或查询失败降级为跳过但必须留痕，不得伪装成已发送。
pub async fn load_mail_recipients(pool: &PgPool) -> Option<Vec<MailRecipient>> {
    let value = match sqlx::query_scalar::<_, String>(
        "SELECT value FROM system_configs WHERE config_type = 'notification' AND key = 'email_recipients'",
    )
    .fetch_optional(pool)
    .await
    {
        Ok(Some(value)) => value,
        Ok(None) => {
            log_warn!("log.smtp.no_recipients_configured");
            return None;
        }
        Err(e) => {
            log_error!("log.smtp.recipients_query_failed", error = e);
            return None;
        }
    };
    match serde_json::from_str::<Vec<MailRecipient>>(&value) {
        Ok(recipients) if !recipients.is_empty() => Some(recipients),
        Ok(_) => {
            log_warn!("log.smtp.recipients_empty");
            None
        }
        Err(e) => {
            // 配置损坏时降级为跳过发送，但必须留痕而非静默吞掉
            log_error!("log.smtp.recipients_parse_failed", error = e);
            None
        }
    }
}

/// 按通知类型过滤收件人后按「服务器 + 语言」分组发送邮件（无有效收件人时
/// 静默跳过）。
///
/// 每个收件人可单独指定 SMTP 服务器与语言：同一服务器、同一语言的收件人
/// 合并为一封 BCC 邮件；未指定服务器或指向已删除服务器的收件人回落默认
/// 服务器（列表第一台）。任一分组发送失败仅 log_error 留痕并继续其余分组，
/// 存在失败即向上报错由调用方按业务语境留痕（沿用尽力发送语义）。
pub(crate) async fn send_notification_email(
    pool: &PgPool,
    kind: NotifyKind,
    title: &LocalizedText,
    body: &LocalizedText,
) -> Result<(), AppError> {
    let Some(recipients) = load_mail_recipients(pool).await else {
        return Ok(());
    };
    let mut groups: Vec<(String, NotifyLang, Vec<Uuid>)> = Vec::new();
    for recipient in recipients.iter().filter(|r| r.scope.allows(kind)) {
        let server_id = recipient.smtp_server_id.trim().to_string();
        match groups
            .iter_mut()
            .find(|(id, lang, _)| *id == server_id && *lang == recipient.language)
        {
            Some((_, _, user_ids)) => user_ids.push(recipient.user_id),
            None => groups.push((server_id, recipient.language, vec![recipient.user_id])),
        }
    }
    if groups.is_empty() {
        log_warn!("log.smtp.recipients_empty");
        return Ok(());
    }
    let servers = load_smtp_servers(pool).await;
    let Some(default_server) = servers.first().cloned() else {
        log_warn!("log.smtp.not_configured");
        return Err(AppError::Validation(msg("server.smtp.not_configured")));
    };

    let mut failed = false;
    for (server_id, lang, user_ids) in groups {
        let server = if server_id.is_empty() {
            default_server.clone()
        } else {
            match servers.iter().find(|s| s.id == server_id) {
                Some(server) => server.clone(),
                None => {
                    log_warn!("log.smtp.selected_server_missing", id = server_id);
                    default_server.clone()
                }
            }
        };
        if let Err(e) =
            send_email_to_users(pool, &server, &user_ids, title.pick(lang), body.pick(lang)).await
        {
            log_error!("log.smtp.group_send_failed", lang = lang.label(), error = e);
            failed = true;
        }
    }
    if failed {
        return Err(AppError::Internal(msg("server.smtp.group_send_failed")));
    }
    Ok(())
}
