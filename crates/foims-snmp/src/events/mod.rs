//! 观测事件模块（snmp_events 落库、站内通知、查询与定位）。
//!
//! 站内通知原语与邮件/Webhook 渠道外发由 foims-notify 提供；本模块仅保留
//! SNMP 事件自身的业务逻辑（抑制窗口、模板插值、unknown_device 文案）。

pub mod api;

use std::collections::HashSet;

use sqlx::PgPool;
use uuid::Uuid;

use foims_common::{log_error, log_info, log_warn};
use foims_models::{
    SNMP_EVENT_DEVICE_REBOOT, SNMP_EVENT_LINK_FLIP, SNMP_EVENT_NEIGHBOR_CONFLICT,
    SNMP_EVENT_POE_OFF, SNMP_EVENT_UNKNOWN_DEVICE,
};
use foims_notify::{
    LocalizedText, NotificationRow, NotifyKind, active_admin_ids, create_notifications_batch,
    encode_notification_content, notification_rows_for_recipients,
};

use crate::core::truncate_to_column_width;

pub use api::{list_snmp_events, locate_device};

/// 观测事件载体：检测/比对纯函数产出，[`record_events`] 落库并按需通知。
///
/// `event_type` 取 [`foims_models`] 中的 `SNMP_EVENT_*` 常量；`detail`
/// 为结构化上下文（端口方向/IP/MAC/停机时长等），同时供通知插值。
#[derive(Debug, Clone)]
pub struct ObsEvent {
    pub event_type: &'static str,
    pub interface: Option<String>,
    pub severity: String,
    pub detail: serde_json::Value,
}

impl ObsEvent {
    #[must_use]
    pub fn new(
        event_type: &'static str,
        interface: Option<String>,
        severity: &str,
        detail: serde_json::Value,
    ) -> Self {
        Self {
            event_type,
            interface,
            severity: severity.to_string(),
            detail,
        }
    }

    /// detail 中取字符串字段（缺失/非字符串返回空串，供通知插值）
    fn str_field(&self, key: &str) -> String {
        self.detail
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// detail.macs 数组拼接为逗号分隔串：邻居表冲突事件的 MAC 列表在
    /// `macs` 数组而非 `mac` 字段，通知模板的 `{{mac}}` 须取自本函数。
    fn macs_field(&self) -> String {
        self.detail
            .get("macs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    }
}

/// 通知参数构造：`device`/`iface` 由调用方注入，其余取自事件 detail。
type NotifyParams = fn(&ObsEvent, &str, &str) -> Vec<(&'static str, String)>;

/// 关键事件通知元数据：正文 i18n key + 插值参数构造。表外事件只落表不通知
///（neighbor_added/neighbor_removed/cdp_*），新增关键事件只改本表一处。
struct EventNotifyMeta {
    event_type: &'static str,
    body_key: &'static str,
    params: NotifyParams,
}

const EVENT_NOTIFY_META: &[EventNotifyMeta] = &[
    EventNotifyMeta {
        event_type: SNMP_EVENT_LINK_FLIP,
        body_key: "server.notification.snmp_event.body_link_flip",
        params: link_flip_params,
    },
    EventNotifyMeta {
        event_type: SNMP_EVENT_DEVICE_REBOOT,
        body_key: "server.notification.snmp_event.body_reboot",
        params: device_reboot_params,
    },
    EventNotifyMeta {
        event_type: SNMP_EVENT_UNKNOWN_DEVICE,
        body_key: "server.notification.snmp_event.body_unknown_device",
        params: unknown_device_params,
    },
    EventNotifyMeta {
        event_type: SNMP_EVENT_NEIGHBOR_CONFLICT,
        body_key: "server.notification.snmp_event.body_neighbor_conflict",
        params: neighbor_conflict_params,
    },
    EventNotifyMeta {
        event_type: SNMP_EVENT_POE_OFF,
        body_key: "server.notification.snmp_event.body_poe_off",
        params: poe_off_params,
    },
];

/// 按事件类型查通知元数据（表中不存在即不通知）。
fn notify_meta(event_type: &str) -> Option<&'static EventNotifyMeta> {
    EVENT_NOTIFY_META
        .iter()
        .find(|m| m.event_type == event_type)
}

/// 是否需要发站内通知（仅关键事件；neighbor_added/neighbor_removed/cdp_* 只落表不通知）。
fn should_notify(event_type: &str) -> bool {
    notify_meta(event_type).is_some()
}

fn link_flip_params(ev: &ObsEvent, device: &str, iface: &str) -> Vec<(&'static str, String)> {
    vec![
        ("device", device.to_string()),
        ("interface", iface.to_string()),
        ("direction", ev.str_field("direction")),
    ]
}

fn device_reboot_params(ev: &ObsEvent, device: &str, _iface: &str) -> Vec<(&'static str, String)> {
    vec![
        ("device", device.to_string()),
        ("downtime", ev.str_field("downtime")),
    ]
}

fn unknown_device_params(ev: &ObsEvent, device: &str, iface: &str) -> Vec<(&'static str, String)> {
    vec![
        ("device", device.to_string()),
        ("interface", iface.to_string()),
        ("ip", ev.str_field("ip")),
        ("mac", ev.str_field("mac")),
    ]
}

fn neighbor_conflict_params(
    ev: &ObsEvent,
    device: &str,
    iface: &str,
) -> Vec<(&'static str, String)> {
    vec![
        ("device", device.to_string()),
        ("interface", iface.to_string()),
        ("ip", ev.str_field("ip")),
        ("mac", ev.macs_field()),
    ]
}

fn poe_off_params(ev: &ObsEvent, device: &str, iface: &str) -> Vec<(&'static str, String)> {
    let class = ev
        .detail
        .get("power_class")
        .and_then(|v| v.as_i64())
        .map(|v| v.to_string())
        .unwrap_or_default();
    vec![
        ("device", device.to_string()),
        ("interface", iface.to_string()),
        ("class", class),
    ]
}

/// snmp_events.interface 列宽（VARCHAR(100)，与建表契约一致）
const EVENT_INTERFACE_MAX_CHARS: usize = 100;

/// 同源事件抑制窗口（分钟）：同设备 + 同类型 + 同端口 + 同 detail 在窗口内
/// 已落库时不重复落库与通知。冲突/移除等持续性事件在轮询间隔短于其持续
/// 时长时会逐轮重复，会同时放大事件表与通知量；键含 interface，避免不同
/// 端口的同方向事件互相抑制。
const EVENT_SUPPRESSION_WINDOW_MINUTES: i64 = 30;

/// 批量落库观测事件，并对关键事件逐条发站内通知；`unknown_device`
/// 另按「通知配置」中 snmp_event 邮件开关发邮件。
///
/// 事件表为事实源：落库失败即返回错误（由调用方记日志），通知/邮件失败
/// 仅记日志、不影响事件落库。文案用的设备名查询失败降级为 UUID。
pub async fn record_events(
    pool: &PgPool,
    device_id: Uuid,
    events: &[ObsEvent],
) -> Result<(), sqlx::Error> {
    if events.is_empty() {
        return Ok(());
    }

    let device_name: String =
        match sqlx::query_scalar::<_, String>("SELECT name FROM devices WHERE id = $1")
            .bind(device_id)
            .fetch_optional(pool)
            .await
        {
            Ok(Some(name)) => name,
            Ok(None) => device_id.to_string(),
            Err(e) => {
                log_warn!(
                    "log.snmp.device_name_lookup_failed",
                    device_id = device_id,
                    error = e
                );
                device_id.to_string()
            }
        };

    // 抑制过滤 + 落库在同一事务内，并用按设备的事务级咨询锁串行化：
    // 「查询 → 过滤 → 插入」在并发任务间保持原子，避免同设备两轮采集各自
    // 读到旧快照后双双落库重复通知（审计一 #26）。锁按 device_id 取键，
    // 不同设备之间互不阻塞。
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(device_id.to_string())
        .execute(&mut *tx)
        .await?;

    let window_start =
        chrono::Utc::now() - chrono::Duration::minutes(EVENT_SUPPRESSION_WINDOW_MINUTES);
    // 只取本轮候选事件涉及的类型：首轮邻居表全量同步时若拉整窗全部事件，
    // 数百行详情会被反复读出；按类型收窄后抑制比对仍在类型粒度内等价。
    let mut types: Vec<String> = events.iter().map(|e| e.event_type.to_string()).collect();
    types.sort_unstable();
    types.dedup();
    let recent: Vec<(String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT event_type, interface, detail FROM snmp_events \
         WHERE device_id = $1 AND occurred_at >= $2 AND event_type = ANY($3)",
    )
    .bind(device_id)
    .bind(window_start)
    .bind(&types)
    .fetch_all(&mut *tx)
    .await?;
    let mut seen_keys: HashSet<(String, String, String)> = recent
        .into_iter()
        .map(|(t, i, d)| (t, i.unwrap_or_default(), d.to_string()))
        .collect();
    let pending: Vec<&ObsEvent> = events
        .iter()
        .filter(|ev| {
            // 抑制键必须与入库值同口径（interface 入库前会按列宽截断），
            // 否则超宽接口名每轮都与库中截断值不相等，导致事件重复落库
            let interface = ev.interface.as_deref().map_or_else(String::new, |i| {
                truncate_to_column_width(i, EVENT_INTERFACE_MAX_CHARS)
            });
            seen_keys.insert((ev.event_type.to_string(), interface, ev.detail.to_string()))
        })
        .collect();
    if pending.is_empty() {
        return Ok(());
    }

    // 单语句 UNNEST 批量插入：逐行插入在首轮全量 neighbor_added 场景下会放大成
    // 数百次网络往返
    let occurred_at = chrono::Utc::now();
    let ids: Vec<Uuid> = pending.iter().map(|_| Uuid::new_v4()).collect();
    let event_types: Vec<&str> = pending.iter().map(|e| e.event_type).collect();
    let interfaces: Vec<Option<String>> = pending
        .iter()
        .map(|e| {
            e.interface
                .as_deref()
                .map(|i| truncate_to_column_width(i, EVENT_INTERFACE_MAX_CHARS))
        })
        .collect();
    let severities: Vec<&str> = pending.iter().map(|e| e.severity.as_str()).collect();
    let details: Vec<&serde_json::Value> = pending.iter().map(|e| &e.detail).collect();

    let rows = sqlx::query(
        r"INSERT INTO snmp_events (id, device_id, event_type, interface, severity, detail, occurred_at, created_at)
          SELECT unnest($3::uuid[]), $1, unnest($4::text[]), unnest($5::text[]), unnest($6::text[]), unnest($7::jsonb[]), $2, $2",
    )
    .bind(device_id)
    .bind(occurred_at)
    .bind(&ids)
    .bind(&event_types)
    .bind(&interfaces)
    .bind(&severities)
    .bind(&details)
    .execute(&mut *tx)
    .await?;
    log_info!(
        "log.snmp.event_recorded",
        device_id = device_id,
        count = rows.rows_affected()
    );

    // 先提交事务再发通知：通知/邮件失败不回滚已落库事件
    tx.commit().await?;

    // 通知只发抑制后的集合：站内通知按「事件 × 管理员」一次批量插入；
    // 未知设备另走邮件/Webhook 外发。任一步失败只记日志，不回滚已落库事件。
    if pending.iter().any(|e| should_notify(e.event_type)) {
        // 收件人查询失败只影响站内通知，不能把已成功落库的事件误报为失败，
        // 也不能阻断后续未知设备邮件/Webhook
        let admin_ids = match active_admin_ids(pool).await {
            Ok(ids) => ids,
            Err(e) => {
                log_error!("log.snmp.notification_recipients_failed", error = e);
                Vec::new()
            }
        };
        let mut batch: Vec<NotificationRow> = Vec::new();
        for ev in pending.iter().filter(|e| should_notify(e.event_type)) {
            let Some(meta) = notify_meta(ev.event_type) else {
                continue;
            };
            let iface = ev.interface.clone().unwrap_or_default();
            let params = (meta.params)(ev, &device_name, &iface);
            let param_refs: Vec<(&str, &str)> =
                params.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let content = encode_notification_content(meta.body_key, &param_refs);
            batch.extend(notification_rows_for_recipients(
                "server.notification.snmp_event.title",
                &content,
                "snmp_event",
                &admin_ids,
            ));
        }
        if let Err(e) = create_notifications_batch(pool, &batch).await {
            log_error!("log.snmp.notification_failed", error = e);
        }
        for ev in pending
            .iter()
            .filter(|e| e.event_type == SNMP_EVENT_UNKNOWN_DEVICE)
        {
            notify_unknown_device_email(pool, &device_name, ev).await;
        }
    }

    Ok(())
}

/// 未知设备接入：邮件 + Webhook 双渠道按订阅过滤外发（站内通知已批量落库）。
async fn notify_unknown_device_email(pool: &PgPool, device_name: &str, ev: &ObsEvent) {
    let iface = ev.interface.clone().unwrap_or_default();
    let vlan_id = ev
        .detail
        .get("vlan_id")
        .and_then(|v| v.as_i64())
        .map(|v| v as i32);
    let (title, body) = unknown_device_message(
        device_name,
        &iface,
        vlan_id,
        &ev.str_field("ip"),
        &ev.str_field("mac"),
    );
    // 邮件结果记日志（无人订阅时静默跳过），Webhook 内部按各目标订阅过滤
    if let Err(e) = foims_notify::push(pool, NotifyKind::SnmpEvent, &title, &body).await {
        log_warn!("log.snmp.unknown_device_email_failed", error = e);
    }
}

/// 未知设备接入通知双语文案，邮件与 Webhook 渠道共用，渠道按接收方设置的
/// 语言取值。
///
/// MAC 为物理实体，未知判定基于 MAC 未登记于任何设备网口；`ip`/`interface`/
/// `device_name` 仅为发现位置（在哪个设备端口、哪个 IP 上学到）。
fn unknown_device_message(
    device_name: &str,
    interface: &str,
    vlan_id: Option<i32>,
    ip_address: &str,
    mac_address: &str,
) -> (LocalizedText, LocalizedText) {
    let vlan_text = vlan_id.map_or_else(|| "-".to_string(), |v| v.to_string());
    let title = LocalizedText {
        zh: format!("未知设备接入通知 - {device_name}/{interface}"),
        en: format!("Unknown Device Access Notice - {device_name}/{interface}"),
    };
    let body = LocalizedText {
        zh: format!(
            "尊敬的管理员：\n\n在设备 {device_name} 的端口 {interface} 上学到一个未登记的设备，详情如下：\n来源设备：{device_name}\n端口：{interface}\nVLAN：{vlan_text}\nMAC地址：{mac_address}\n发现位 IP：{ip_address}\n\n请确认该设备是否授权接入。\n\n此致，\nFOIMS系统"
        ),
        en: format!(
            "Dear Administrator,\n\nAn unregistered device was learned on port {interface} of device {device_name}. Details:\nSource device: {device_name}\nPort: {interface}\nVLAN: {vlan_text}\nMAC address: {mac_address}\nDiscovered IP: {ip_address}\n\nPlease confirm whether this device is authorized for access.\n\nBest regards,\nFOIMS System"
        ),
    };
    (title, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_notify_covers_key_events() {
        assert!(should_notify(SNMP_EVENT_LINK_FLIP));
        assert!(should_notify(SNMP_EVENT_DEVICE_REBOOT));
        assert!(should_notify(SNMP_EVENT_UNKNOWN_DEVICE));
        assert!(should_notify(SNMP_EVENT_NEIGHBOR_CONFLICT));
        assert!(!should_notify("neighbor_added"));
        assert!(!should_notify("neighbor_removed"));
    }

    #[test]
    fn notification_body_key_matches_types() {
        assert_eq!(
            notify_meta(SNMP_EVENT_LINK_FLIP).map(|m| m.body_key),
            Some("server.notification.snmp_event.body_link_flip")
        );
        assert!(notify_meta("neighbor_added").is_none());
    }

    #[test]
    fn obs_event_str_field_reads_detail() {
        let ev = ObsEvent::new(
            SNMP_EVENT_LINK_FLIP,
            Some("ge1/0/1".to_string()),
            "warning",
            serde_json::json!({ "direction": "down" }),
        );
        assert_eq!(ev.str_field("direction"), "down");
        assert_eq!(ev.str_field("absent"), "");
    }

    #[test]
    fn obs_event_macs_field_joins_array() {
        let ev = ObsEvent::new(
            SNMP_EVENT_NEIGHBOR_CONFLICT,
            None,
            "warning",
            serde_json::json!({ "ip": "10.0.0.1", "macs": ["AA:01", "BB:02"] }),
        );
        assert_eq!(ev.macs_field(), "AA:01, BB:02");
        let plain = ObsEvent::new(
            SNMP_EVENT_UNKNOWN_DEVICE,
            None,
            "warning",
            serde_json::json!({ "mac": "AA:01" }),
        );
        assert_eq!(plain.macs_field(), "");
    }
}
