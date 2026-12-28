//! 已接受 Trap 的收件人写入、冷却触发与事件/外发编排。

use std::time::Instant;

use async_snmp::notification::ReceivedNotification;
use async_snmp::{Notification, Version};
use dashmap::DashMap;
use uuid::Uuid;

use foims_common::config::SnmpTrapConfig;
use foims_common::{log_error, log_info, log_warn};
use foims_notify::create_notification;

use super::event::{push_trap_external, record_trap_event};
use super::{
    CooldownKey, NOTIFICATION_BODY_KEY, NOTIFICATION_BODY_VARBINDS_KEY, NOTIFICATION_TITLE_KEY,
    NOTIFICATION_TYPE_SNMP_TRAP, format_varbinds, is_in_cooldown, mark_notification_written,
    notification_kind,
};

/// 处理一条已接受的 Trap/Inform：冷却限流后逐管理员写入站内通知。
pub(super) async fn handle_notification(
    pool: &sqlx::PgPool,
    config: &std::sync::Arc<SnmpTrapConfig>,
    cooldown_secs: u64,
    received: ReceivedNotification,
    cooldowns: &DashMap<CooldownKey, Instant>,
) {
    let notification = received.notification;
    let source_ip = received.source.ip();
    let version = notification.version().to_string();
    let kind = notification_kind(&notification);
    // 通道身份参与冷却：同一 NAT 地址后的多个 USM 用户/community 是不同
    // 告警来源，不能共用一个冷却桶。只存字节，不写日志。
    let channel = match received.wire_identity.v3.as_ref() {
        Some(v3) => v3.username.to_vec(),
        None => match &notification {
            Notification::TrapV1 { community, .. }
            | Notification::TrapV2c { community, .. }
            | Notification::InformV2c { community, .. } => community.as_bytes().to_vec(),
            Notification::TrapV3 { .. } | Notification::InformV3 { .. } => Vec::new(),
        },
    };
    let trap_oid = notification
        .trap_oid()
        .map(|oid| oid.to_string())
        .unwrap_or_else(|_| "-".to_string());
    let cooldown_key = CooldownKey {
        source: source_ip,
        version: version.clone(),
        channel,
        kind,
        trap_oid: trap_oid.clone(),
    };

    log_info!(
        "system.snmp_trap_received",
        source = source_ip,
        version = version,
        kind = kind,
        oid = trap_oid
    );

    // v1/v2c 必须配置 community 白名单：库在白名单为空时接受任意 community，
    // 无法区分合法发送方，任意伪造来源均可注入站内通知；白名单未配置时
    // 拒绝处理并丢弃。v3 走 USM 引擎认证，不依赖 community，不受影响
    if notification.version() != Version::V3 && config.communities.is_empty() {
        log_warn!(
            "log.trap.community_whitelist_empty",
            source = source_ip,
            version = version
        );
        return;
    }

    if cooldown_secs > 0 && is_in_cooldown(cooldowns, &cooldown_key, cooldown_secs) {
        log_warn!(
            "system.snmp_trap_suppressed",
            source = source_ip,
            oid = trap_oid
        );
        return;
    }

    let varbinds_text = format_varbinds(notification.varbinds());
    let body_key = if varbinds_text.is_empty() {
        NOTIFICATION_BODY_KEY
    } else {
        NOTIFICATION_BODY_VARBINDS_KEY
    };
    let content = serde_json::json!({
        "key": body_key,
        "params": {
            "source": source_ip.to_string(),
            "version": version,
            "kind": kind,
            "trap_oid": trap_oid,
            "varbinds": varbinds_text,
        }
    })
    .to_string();

    // 通知目标：所有启用状态的管理员（admin/sysadmin/secadmin）按人各发一条，
    // 已读状态随用户独立（与主机告警通知的收件人口径一致）
    let admin_ids: Vec<Uuid> = match sqlx::query_scalar(
        "SELECT id FROM users WHERE enabled = TRUE AND role IN ('admin', 'sysadmin', 'secadmin')",
    )
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            log_error!("system.snmp_trap_recipients_query_failed", error = e);
            return;
        }
    };

    let mut written = 0usize;
    for admin_id in &admin_ids {
        // 单条写入失败不中断剩余收件人
        if create_notification(
            pool,
            NOTIFICATION_TITLE_KEY,
            &content,
            NOTIFICATION_TYPE_SNMP_TRAP,
            Some(admin_id),
        )
        .await
        .is_ok()
        {
            written += 1;
        } else {
            log_error!(
                "system.snmp_trap_notification_write_failed",
                source = source_ip
            );
        }
    }
    if written > 0 {
        // 只有全部目标管理员都写成功才进入冷却：部分失败时下一条 Trap
        // 仍会重试全部收件人（至少一次），避免失败方在冷却窗口内无补偿。
        // 空 admin 列表 written=0，也不得标记冷却。
        if cooldown_secs > 0 && written == admin_ids.len() {
            mark_notification_written(cooldowns, cooldown_key);
        }
        log_info!(
            "system.snmp_trap_notification_created",
            source = source_ip,
            recipients = written
        );
        // 站内通知落库成功后同步落 snmp_events 并按通知配置外发；
        // 两者失败均只留日志，不影响已完成的站内通知
        record_trap_event(pool, source_ip, &version, kind, &trap_oid, &varbinds_text).await;
        push_trap_external(pool, source_ip, &version, kind, &trap_oid).await;
    }
}
