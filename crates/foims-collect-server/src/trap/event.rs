//! Trap 来源设备反查、snmp_events 落库与按订阅外发。

use std::net::IpAddr;

use uuid::Uuid;

use foims_common::{log_error, log_info};
use foims_notify::{LocalizedText, NotifyKind, push};

/// 标准 Trap OID（1.3.6.1.6.3.1.1.5.x）→ 名称段（纯函数）；
/// 企业私有 OID 无标准名，返回 None。
pub(super) fn standard_trap_name(trap_oid: &str) -> Option<&'static str> {
    const STANDARD_TRAPS_PREFIX: &str = "1.3.6.1.6.3.1.1.5.";
    match trap_oid.strip_prefix(STANDARD_TRAPS_PREFIX)? {
        "1" => Some("cold_start"),
        "2" => Some("warm_start"),
        "3" => Some("link_down"),
        "4" => Some("link_up"),
        "5" => Some("auth_failure"),
        "6" => Some("egp_neighbor_loss"),
        "7" => Some("enterprise_specific"),
        _ => None,
    }
}

/// Trap 事件严重级别（纯函数）：链路断开/认证失败/邻居丢失 → warning，
/// 其余（冷/热启动、企业私有等）→ info。
pub(super) fn trap_event_severity(trap_oid: &str) -> &'static str {
    match standard_trap_name(trap_oid) {
        Some("link_down") | Some("auth_failure") | Some("egp_neighbor_loss") => {
            foims_models::SNMP_SEVERITY_WARNING
        }
        _ => foims_models::SNMP_SEVERITY_INFO,
    }
}

/// 来源 IP 反查台账设备：管理 IP 登记于 device_interfaces + interface_ips，
/// 未匹配返回 None（Trap 不落事件，避免设备外来源撑爆事实表）。
async fn resolve_trap_device(pool: &sqlx::PgPool, source_ip: IpAddr) -> Option<Uuid> {
    sqlx::query_scalar(
        r"SELECT di.device_id
            FROM device_interfaces di
            JOIN interface_ips iips ON iips.device_interface_id = di.id
           WHERE iips.ip_address = $1::inet
           LIMIT 1",
    )
    .bind(source_ip.to_string())
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Trap 落 snmp_events：event_type=trap_received，detail 携带来源/
/// 版本/种类/Trap OID/变量绑定文本；写入失败仅记日志（事实表写入尽力而为，
/// 不影响已完成的站内通知）。
pub(super) async fn record_trap_event(
    pool: &sqlx::PgPool,
    source_ip: IpAddr,
    version: &str,
    kind: &str,
    trap_oid: &str,
    varbinds_text: &str,
) {
    let Some(device_id) = resolve_trap_device(pool, source_ip).await else {
        log_info!("system.snmp_trap_device_unmatched", source = source_ip);
        return;
    };
    let detail = serde_json::json!({
        "source": source_ip.to_string(),
        "version": version,
        "kind": kind,
        "trap_oid": trap_oid,
        "trap_name": standard_trap_name(trap_oid),
        "varbinds": varbinds_text,
    })
    .to_string();
    let result = sqlx::query(
        r"INSERT INTO snmp_events (device_id, event_type, interface, severity, detail, occurred_at)
           VALUES ($1, $2, NULL, $3, $4, NOW())",
    )
    .bind(device_id)
    .bind(foims_models::SNMP_EVENT_TRAP_RECEIVED)
    .bind(trap_event_severity(trap_oid))
    .bind(&detail)
    .execute(pool)
    .await;
    if let Err(e) = result {
        log_error!("system.snmp_trap_event_write_failed", error = e);
    }
}

/// Trap 按通知配置外发：经 foims_notify::push 双渠道分发，
/// 订阅范围由 NotifyScope（snmp_event）门控，无人订阅/未配置时静默跳过；
/// 文案为发送方内联双语文案（与观测事件外发同口径）。
pub(super) async fn push_trap_external(
    pool: &sqlx::PgPool,
    source_ip: IpAddr,
    version: &str,
    kind: &str,
    trap_oid: &str,
) {
    let name = standard_trap_name(trap_oid);
    let (title_zh, title_en) = ("SNMP Trap 接收", "SNMP Trap Received");
    let (body_zh, body_en) = match name {
        Some(n) => (
            format!("来源 {source_ip} 的 {kind}：{n}（版本 {version}，OID {trap_oid}）"),
            format!("{kind} from {source_ip}: {n} (version {version}, OID {trap_oid})"),
        ),
        None => (
            format!("来源 {source_ip} 的 {kind}：OID {trap_oid}（版本 {version}）"),
            format!("{kind} from {source_ip}: OID {trap_oid} (version {version})"),
        ),
    };
    if let Err(e) = push(
        pool,
        NotifyKind::SnmpEvent,
        &LocalizedText {
            zh: title_zh.to_string(),
            en: title_en.to_string(),
        },
        &LocalizedText {
            zh: body_zh,
            en: body_en,
        },
    )
    .await
    {
        log_error!("system.snmp_trap_external_push_failed", error = e);
    }
}
