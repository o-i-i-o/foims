//! 业务通知外发门面：邮件 + Webhook 双渠道一次调用。
//!
//! 站内通知不进本门面：其逐收件人写行与就地刷新语义（告警 episode 按住
//! 通知 ID 改写同一行文案）由各生产方经 [`crate::in_site::create_notification`]
//! 自行实现；本门面只收敛「同一文案按订阅过滤外发两个订阅型渠道」的
//! 成对调用（原先在四个触发点各写一遍）。

use sqlx::PgPool;

use foims_common::AppError;

use crate::kind::NotifyKind;
use crate::lang::LocalizedText;

/// 按 `kind` 向两个订阅型渠道外发同一组中英双语文案：
/// - 邮件按收件人订阅过滤后按收件人语言分组发送，无人订阅/未配置时静默
///   跳过，发送结果返回给调用方按业务语境记日志（单发语义，结果对调用方
///   可见）；邮件失败不会阻断 Webhook；
/// - Webhook 按各目标订阅过滤逐条尽力推送，文案按各目标设置的语言取值，
///   单目标失败仅内部留痕（多目标扇出语义，部分失败不算整体失败）。
///
/// 返回值原样保留邮件发送结果；Webhook 没有整体错误可聚合，调用方既不会
/// 因 Webhook 部分失败收到 Err，也不会丢失邮件错误。
pub async fn push(
    pool: &PgPool,
    kind: NotifyKind,
    title: &LocalizedText,
    body: &LocalizedText,
) -> Result<(), AppError> {
    let channels = DatabaseChannels { pool };
    push_with_channels(&channels, kind, title, body).await
}

/// 渠道发送抽象：便于在不连接 SMTP/Webhook 服务的情况下验证双渠道编排。
trait NotificationChannels {
    async fn send_email(
        &self,
        kind: NotifyKind,
        title: &LocalizedText,
        body: &LocalizedText,
    ) -> Result<(), AppError>;

    async fn send_webhook(&self, kind: NotifyKind, title: &LocalizedText, body: &LocalizedText);
}

struct DatabaseChannels<'a> {
    pool: &'a PgPool,
}

impl NotificationChannels for DatabaseChannels<'_> {
    async fn send_email(
        &self,
        kind: NotifyKind,
        title: &LocalizedText,
        body: &LocalizedText,
    ) -> Result<(), AppError> {
        crate::smtp::send_notification_email(self.pool, kind, title, body).await
    }

    async fn send_webhook(&self, kind: NotifyKind, title: &LocalizedText, body: &LocalizedText) {
        crate::webhook::send_notification_webhook(self.pool, kind, title, body).await;
    }
}

/// 先尝试邮件，再无论邮件成败都推送 Webhook。Webhook 内部按目标隔离失败，
/// 没有可返回的整体错误；因此这里原样保留邮件结果，不聚合、不吞掉邮件错误。
async fn push_with_channels<C: NotificationChannels>(
    channels: &C,
    kind: NotifyKind,
    title: &LocalizedText,
    body: &LocalizedText,
) -> Result<(), AppError> {
    let email_result = channels.send_email(kind, title, body).await;
    channels.send_webhook(kind, title, body).await;
    email_result
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use foims_common::msg;

    use super::*;

    #[derive(Default)]
    struct MockChannels {
        calls: Arc<Mutex<Vec<String>>>,
        fail_email: bool,
    }

    impl MockChannels {
        fn record(
            &self,
            channel: &'static str,
            kind: NotifyKind,
            title: &LocalizedText,
            body: &LocalizedText,
        ) {
            // 测试中的锁若中毒，取回其内部数据即可，不改变调用顺序断言。
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(format!("{channel}:{kind:?}:{}:{}", title.zh, body.zh));
        }
    }

    impl NotificationChannels for MockChannels {
        async fn send_email(
            &self,
            kind: NotifyKind,
            title: &LocalizedText,
            body: &LocalizedText,
        ) -> Result<(), AppError> {
            self.record("email", kind, title, body);
            if self.fail_email {
                Err(AppError::Validation(msg("test.email_failed")))
            } else {
                Ok(())
            }
        }

        async fn send_webhook(
            &self,
            kind: NotifyKind,
            title: &LocalizedText,
            body: &LocalizedText,
        ) {
            self.record("webhook", kind, title, body);
        }
    }

    fn localized(text: &str) -> LocalizedText {
        LocalizedText {
            zh: text.to_string(),
            en: text.to_string(),
        }
    }

    #[tokio::test]
    async fn 邮件失败后仍调用_webhook_并返回原邮件错误() {
        let channels = MockChannels {
            calls: Arc::new(Mutex::new(Vec::new())),
            fail_email: true,
        };
        let title = localized("标题");
        let body = localized("正文");

        let result = push_with_channels(&channels, NotifyKind::AgentAlert, &title, &body).await;

        match result {
            Err(AppError::Validation(message)) => {
                assert_eq!(message.key(), "test.email_failed");
            }
            Err(other) => panic!("应保留邮件验证错误，实际为: {other}"),
            Ok(()) => panic!("邮件失败不能被聚合流程吞掉"),
        }
        let calls = channels
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], "email:AgentAlert:标题:正文");
        assert_eq!(calls[1], "webhook:AgentAlert:标题:正文");
    }

    #[tokio::test]
    async fn 邮件成功时两个渠道依次执行并返回成功() {
        let channels = MockChannels {
            calls: Arc::new(Mutex::new(Vec::new())),
            fail_email: false,
        };
        let title = localized("标题");
        let body = localized("正文");

        let result = push_with_channels(&channels, NotifyKind::IpChange, &title, &body).await;

        assert!(result.is_ok());
        let calls = channels
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], "email:IpChange:标题:正文");
        assert_eq!(calls[1], "webhook:IpChange:标题:正文");
    }
}
