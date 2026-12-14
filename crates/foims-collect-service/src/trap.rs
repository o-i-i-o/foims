//! SNMP Trap/Inform 接收服务：常驻 UDP 监听，收到的消息逐管理员写入站内通知，
//! 在「日志-通知」页面展示；同时落 `snmp_events`（trap_received）并按
//! 通知配置（NotifyScope snmp_event 订阅）经邮件/Webhook 渠道外发。
//!
//! 本模块属服务端数据采集面（与 SNMP 轮询、agent 上报接收同处一 crate），
//! 自资源管理模块迁入：Trap 接收是采集服务而非资源管理业务。
//!
//! - v1/v2c：必须配置 community 白名单（`communities` 为空时拒绝处理全部
//!   v1/v2c 通知，防止白名单缺失导致任意伪造来源注入通知）；
//! - v3：按 `users` 配置 USM 用户，未配置任何用户时拒绝全部 v3 通知；
//!   引擎 ID 每次启动随机生成（发送方经发现流程自动感知，无需持久化 boots）；
//! - inform：接受后由库自动应答 Response-PDU，业务侧无需额外处理；
//! - 冷却窗口：同一来源地址 + 版本 + USM 用户/community + 通知种类 + Trap OID
//!   在 `cooldown_secs` 内的后续通知只记服务日志，不重复写站内通知/事件/外发；
//!   冷却从站内通知成功落库后开始，写入失败不抑制重发；
//! - 事件落库要求来源 IP 能匹配到台账设备（device_interfaces + interface_ips
//!   反查）；未匹配设备的通知只走站内通知与外发，不入 snmp_events。

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use async_snmp::SecurityLevel;
use async_snmp::VarBind;
use async_snmp::Version;
use async_snmp::notification::{
    Notification, NotificationAcceptance, NotificationReceiver, ReceivedNotification,
};
use async_snmp::v3::{AuthoritativeEngine, DesSaltState, UsmUser};
use dashmap::DashMap;
use foims_common::config::{SharedConfig, SnmpTrapCommunity, SnmpTrapConfig, SnmpTrapUsmUser};
use foims_common::{log_error, log_info, log_warn};
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use tokio::sync::watch::Receiver as ChangeReceiver;
use uuid::Uuid;

use foims_notify::{LocalizedText, NotifyKind, create_notification, push};

use crate::reload_status::{RELOAD_DISABLED, RELOAD_OK, RELOAD_PENDING_RETRY, ServiceReloadStatus};

/// 站内通知类型标识（notifications.notification_type 列）
const NOTIFICATION_TYPE_SNMP_TRAP: &str = "snmp_trap";
/// 站内通知标题 i18n key（前端按用户语言翻译展示）
const NOTIFICATION_TITLE_KEY: &str = "server.notification.snmp_trap.title";
/// 无变量绑定时的正文 i18n key
const NOTIFICATION_BODY_KEY: &str = "server.notification.snmp_trap.body";
/// 带变量绑定时的正文 i18n key
const NOTIFICATION_BODY_VARBINDS_KEY: &str = "server.notification.snmp_trap.body_varbinds";
/// 变量绑定文本最大长度（超出截断，防止超长 trap 撑爆通知内容）
const MAX_VARBINDS_TEXT_CHARS: usize = 500;
/// 冷却表容量上限：达到后清理过期条目，防止伪造来源地址撑大内存
const COOLDOWN_MAP_CAPACITY: usize = 1024;

/// 重建失败后的重试间隔：一次误配不能让人工修正前的监听永久停摆。
const REBUILD_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// 触发监听器重建的配置指纹。
///
/// `cooldown_secs` 不在其中：冷却窗口每包从共享配置读取，改它不需要重建
/// 监听器，也不应清空来源冷却表。其余字段（白名单/USM 用户/端点/开关）都
/// 固化在 `NotificationReceiver` 实例里，变化即重建。
#[derive(Clone, Debug, PartialEq)]
struct TrapRebuildKey {
    enabled: bool,
    bind_addr: String,
    port: u16,
    communities: Vec<SnmpTrapCommunity>,
    users: Vec<SnmpTrapUsmUser>,
}

impl TrapRebuildKey {
    fn of(config: &SnmpTrapConfig) -> Self {
        Self {
            enabled: config.enabled,
            bind_addr: config.bind_addr.clone(),
            port: config.port,
            communities: config.communities.clone(),
            users: config.users.clone(),
        }
    }
}

/// 当前生效的监听器及其构建配置（指纹用于与共享配置比对）。
struct ActiveTrap {
    key: TrapRebuildKey,
    config: SnmpTrapConfig,
    receiver: NotificationReceiver,
}

/// 启动 Trap/Inform 接收监督任务。
///
/// 即使当前 `enabled = false` 也启动：配置保存后无需重启即可开启接收。
/// 配置由共享槽读取，变更信号到达后按指纹决定是否重建监听器。
pub fn start_trap_receiver(
    pool: sqlx::PgPool,
    config: SharedConfig,
    changes: ChangeReceiver<u64>,
    status: std::sync::Arc<ServiceReloadStatus>,
    shutdown: ShutdownReceiver<()>,
) {
    tokio::spawn(run_trap_receiver(pool, config, changes, status, shutdown));
}

/// 监督主循环：监听器重建失败时保留最后一次可用监听，按 30 秒有界重试，
/// 期间新配置到达可立即中止等待（「保留最后可用监听 + 有界重试」，不是静默
/// 回退默认值，也不是让服务消失）。
async fn run_trap_receiver(
    pool: sqlx::PgPool,
    config: SharedConfig,
    mut changes: ChangeReceiver<u64>,
    status: std::sync::Arc<ServiceReloadStatus>,
    mut shutdown: ShutdownReceiver<()>,
) {
    let cooldowns: DashMap<CooldownKey, Instant> = DashMap::new();
    let mut active: Option<ActiveTrap> = None;
    let mut retry_at: Option<Instant> = None;

    loop {
        let desired = config.load().snmp.trap.clone();

        if !desired.enabled {
            if active.take().is_some() {
                log_info!("system.snmp_trap_stopped");
            }
            retry_at = None;
            status.trap.set(RELOAD_DISABLED, None);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                _ = shutdown.recv() => return,
            }
            continue;
        }

        // 指纹不一致才重建；仅冷却窗口变化走下面的「每包读取」路径
        if active
            .as_ref()
            .is_none_or(|active| active.key != TrapRebuildKey::of(&desired))
        {
            if let Some(at) = retry_at
                && Instant::now() < at
            {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    _ = shutdown.recv() => return,
                    _ = tokio::time::sleep_until(at.into()) => {}
                }
                continue;
            }

            match rebuild(&mut active, &desired).await {
                Ok(addr) => {
                    retry_at = None;
                    status.trap.set(RELOAD_OK, Some(addr));
                }
                Err(message) => {
                    retry_at = Some(Instant::now() + REBUILD_RETRY_INTERVAL);
                    // 失败时可能仍保留旧监听，展示实际生效地址便于判断影响面
                    let bind = active
                        .as_ref()
                        .map(|active| active.receiver.local_addr().to_string());
                    status.trap.set(RELOAD_PENDING_RETRY, bind);
                    log_error!("system.snmp_trap_reload_failed", error = message);
                }
            }
        }

        let Some(active_ref) = active.as_ref() else {
            // 首次构建失败：等 30 秒再试（或新配置到达）
            retry_at.get_or_insert_with(|| Instant::now() + REBUILD_RETRY_INTERVAL);
            continue;
        };
        // 克隆构建快照供处理函数读取白名单：冷却窗口从共享槽实时读取
        let active_config = active_ref.config.clone();
        let receiver = &active_ref.receiver;

        tokio::select! {
            _ = shutdown.recv() => {
                log_info!("system.snmp_trap_stopped");
                return;
            }
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            received = receiver.recv() => match received {
                Ok(item) => {
                    let cooldown_secs = config.load().snmp.trap.cooldown_secs;
                    handle_notification(&pool, &active_config, cooldown_secs, item, &cooldowns).await;
                }
                Err(e) => {
                    // 接收错误不终止监听；短暂退避避免持续错误时热循环
                    log_error!("system.snmp_trap_recv_error", error = e);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            },
        }
    }
}

/// 按期望配置重建监听器，成功时返回实际监听地址。
///
/// - 端点变化：先绑定新监听，成功后再丢弃旧监听（零中断）；新监听失败则
///   保留旧监听；
/// - 端点不变（含首次启动）：旧监听占用同一地址，必须先关闭再构建；构建
///   失败时按旧配置恢复监听，避免一次误配让 Trap 永久停摆。
async fn rebuild(
    active: &mut Option<ActiveTrap>,
    desired: &SnmpTrapConfig,
) -> Result<String, String> {
    let endpoint_changed = active
        .as_ref()
        .is_some_and(|active| active.config.bind_endpoint() != desired.bind_endpoint());

    if endpoint_changed {
        let receiver = build_receiver(desired).await?;
        let local = receiver.local_addr().to_string();
        *active = Some(ActiveTrap {
            key: TrapRebuildKey::of(desired),
            config: desired.clone(),
            receiver,
        });
        log_info!("system.snmp_trap_started", addr = local);
        return Ok(local);
    }

    let previous = active.take();
    match build_receiver(desired).await {
        Ok(receiver) => {
            let local = receiver.local_addr().to_string();
            *active = Some(ActiveTrap {
                key: TrapRebuildKey::of(desired),
                config: desired.clone(),
                receiver,
            });
            log_info!("system.snmp_trap_started", addr = local);
            Ok(local)
        }
        Err(message) => {
            let Some(previous) = previous else {
                return Err(message);
            };
            match build_receiver(&previous.config).await {
                Ok(receiver) => {
                    let local = receiver.local_addr().to_string();
                    *active = Some(ActiveTrap {
                        key: previous.key,
                        config: previous.config,
                        receiver,
                    });
                    Err(format!("{message}（已按旧配置恢复监听 {local}）"))
                }
                Err(fallback) => Err(format!("{message}；旧配置恢复监听也失败: {fallback}")),
            }
        }
    }
}

/// 按配置构建通知接收器。
async fn build_receiver(config: &SnmpTrapConfig) -> Result<NotificationReceiver, String> {
    // 端点串先落局部变量：builder 捕获 &str，临时 String 不能内联传参
    let bind_endpoint = config.bind_endpoint();
    let mut builder = NotificationReceiver::builder().bind(bind_endpoint.as_str());

    if !config.communities.is_empty() {
        builder = builder.communities(config.communities.iter().map(|c| c.community.as_str()));
    }

    // 库要求：配置任一 USM 用户必须同时提供权威引擎与显式接受策略
    if !config.users.is_empty() {
        let engine_id = async_snmp::v3::generate_engine_id().map_err(|e| e.to_string())?;
        // 持久化回调保持无操作：引擎 ID 每次启动重新随机生成，重启后发送方
        // 重新发现即可，不存在跨重启的 boots 时序问题
        let engine = AuthoritativeEngine::install(engine_id, |_| Ok::<(), Infallible>(()))
            .map_err(|e| e.to_string())?;
        builder = builder.authoritative_engine(engine);

        for user in &config.users {
            match build_usm_user(user) {
                Ok(built) => {
                    // 闭包必须持有全部所有权数据（'static）：库把闭包存入接收器，
                    // 不得借用本次循环的配置引用
                    let username = user.username.clone();
                    builder = builder
                        .usm_user(username, move |_| Ok(built))
                        .map_err(|e| e.to_string())?;
                }
                Err(message) => {
                    log_error!(
                        "system.snmp_trap_user_invalid",
                        username = user.username,
                        error = message
                    );
                }
            }
        }
        // 按用户配置的最低安全级别做接受策略：配置了认证/加密的用户必须
        // 分别达到 AuthNoPriv / AuthPriv。库的 accept_all_notifications 会
        // 接受同一用户名下的 noAuthNoPriv 报文，等同允许绕过认证伪造 Trap。
        let required_levels: HashMap<Vec<u8>, SecurityLevel> = config
            .users
            .iter()
            .map(|user| {
                let level = if !user.priv_protocol.is_empty() {
                    SecurityLevel::AuthPriv
                } else if !user.auth_protocol.is_empty() {
                    SecurityLevel::AuthNoPriv
                } else {
                    SecurityLevel::NoAuthNoPriv
                };
                (user.username.as_bytes().to_vec(), level)
            })
            .collect();
        builder = builder.acceptance_policy(move |envelope| {
            if envelope.version != Version::V3 {
                return NotificationAcceptance::Accept;
            }
            // 未登记用户理论上已被 USM 拒绝，兜底按最严级别处理
            let required = envelope
                .username
                .and_then(|name| required_levels.get(name))
                .copied()
                .unwrap_or(SecurityLevel::AuthPriv);
            if envelope
                .security_level
                .is_some_and(|level| level >= required)
            {
                NotificationAcceptance::Accept
            } else {
                NotificationAcceptance::Reject
            }
        });
        // DES/3DES 的 Inform 应答需要盐值状态；引擎启动时重新生成即可，
        // 持久化回调保持无操作
        let des_salt =
            DesSaltState::install(|_| Ok::<(), Infallible>(())).map_err(|e| e.to_string())?;
        builder = builder.des_salt_state(des_salt);
    }

    builder.build().await.map_err(|e| e.to_string())
}

// 认证/加密协议字符串解析复用 foims-snmp core 的唯一定义
//（库内 FromStr 别名表 + AES-192/256 Blumenthal 旧别名，覆盖范围
// 为本模块旧手写解析表的超集），不再各自维护匹配表
use foims_snmp::core::{parse_auth_protocol, parse_priv_protocol};

/// 按配置构建 USM 用户；配置非法时返回错误说明，调用方跳过该用户继续。
fn build_usm_user(config: &SnmpTrapUsmUser) -> Result<UsmUser, String> {
    let auth = if config.auth_protocol.is_empty() {
        None
    } else {
        // 协议解析错误为 AppMessage（i18n key），本模块仅进日志，取诊断串
        Some(parse_auth_protocol(&config.auth_protocol).map_err(|m| m.log_string())?)
    };
    let privacy = if config.priv_protocol.is_empty() {
        None
    } else {
        Some(parse_priv_protocol(&config.priv_protocol).map_err(|m| m.log_string())?)
    };

    let user = UsmUser::new(config.username.clone());
    let user = match (auth, privacy) {
        (None, None) => user,
        (Some(a), None) => user
            .auth(a, config.auth_password.as_bytes())
            .map_err(|e| e.to_string())?,
        (Some(a), Some(p)) => user
            .auth_priv(
                a,
                config.auth_password.as_bytes(),
                p,
                config.priv_password.as_bytes(),
            )
            .map_err(|e| e.to_string())?,
        // USM 安全级别没有 noAuth + priv 的组合，加密必须与认证配套
        (None, Some(_)) => return Err("配置了加密协议但未配置认证协议".to_string()),
    };
    Ok(user)
}

/// 处理一条已接受的 Trap/Inform：冷却限流后逐管理员写入站内通知。
async fn handle_notification(
    pool: &sqlx::PgPool,
    config: &SnmpTrapConfig,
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

/// 标准 Trap OID（1.3.6.1.6.3.1.1.5.x）→ 名称段（纯函数）；
/// 企业私有 OID 无标准名，返回 None。
fn standard_trap_name(trap_oid: &str) -> Option<&'static str> {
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
fn trap_event_severity(trap_oid: &str) -> &'static str {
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
async fn record_trap_event(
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
async fn push_trap_external(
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

/// 通知种类文案：trap（未确认）/ inform（已确认）。
fn notification_kind(notification: &Notification) -> &'static str {
    if notification.is_confirmed() {
        "inform"
    } else {
        "trap"
    }
}

/// 冷却键：来源地址 + 版本 + USM 用户名/community + 通知种类 + Trap OID。
///
/// 保留 OID 与通道维度：同设备的不同告警、同一 NAT 后的不同用户互不抑制。
/// 通道字段为明文协议字节，仅存内存且不输出到日志。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CooldownKey {
    source: IpAddr,
    version: String,
    channel: Vec<u8>,
    kind: &'static str,
    trap_oid: String,
}

/// 判断通知是否处于冷却窗口；只检查与清理过期条目，不写入冷却时间。
fn is_in_cooldown(
    cooldowns: &DashMap<CooldownKey, Instant>,
    key: &CooldownKey,
    cooldown_secs: u64,
) -> bool {
    let now = Instant::now();
    let window = Duration::from_secs(cooldown_secs);
    let in_cooldown = cooldowns
        .get(key)
        .is_some_and(|entry| now.duration_since(*entry) < window);
    if in_cooldown {
        return true;
    }
    // 容量保护：条目达到上限时先清理过期来源；清理后仍满载说明冷却窗口内
    // 活跃来源数超过上限（伪造来源地址风暴），按冷却中处理丢弃该通知，
    // 保证冷却表规模有界。
    if cooldowns.len() >= COOLDOWN_MAP_CAPACITY {
        cooldowns.retain(|_, last| now.duration_since(*last) < window);
        if cooldowns.len() >= COOLDOWN_MAP_CAPACITY {
            log_warn!("log.trap.cooldown_table_full", source = key.source);
            return true;
        }
    }
    false
}

/// 通知成功落库后才开始冷却：收件人查询/写入失败时不能抑制发送方的重发，
/// 尤其 Inform 在业务处理前已被协议层应答，不会有第二次自动投递。
fn mark_notification_written(cooldowns: &DashMap<CooldownKey, Instant>, key: CooldownKey) {
    cooldowns.insert(key, Instant::now());
}

/// 将变量绑定格式化为 `oid=值` 列表（`; ` 分隔），超长截断。
fn format_varbinds(varbinds: &[VarBind]) -> String {
    let text = varbinds
        .iter()
        .map(|vb| format!("{}={}", vb.oid, vb.value))
        .collect::<Vec<_>>()
        .join("; ");
    truncate_text(&text, MAX_VARBINDS_TEXT_CHARS)
}

/// 按字符边界截断文本，截断处以「…」结尾。
fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{truncated}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_snmp::v3::{AuthProtocol, PrivProtocol};
    use async_snmp::{Value, oid};

    #[test]
    fn test_parse_auth_protocol() {
        // 共享解析器返回 Result；.ok() 后与旧 Option 口径对齐断言
        assert_eq!(
            parse_auth_protocol("SHA256").ok(),
            Some(AuthProtocol::Sha256)
        );
        assert_eq!(parse_auth_protocol("sha").ok(), Some(AuthProtocol::Sha1));
        assert_eq!(parse_auth_protocol("md5").ok(), Some(AuthProtocol::Md5));
        assert!(parse_auth_protocol("rc4").is_err());
        assert!(parse_auth_protocol("").is_err());
    }

    #[test]
    fn test_parse_priv_protocol() {
        assert_eq!(parse_priv_protocol("AES").ok(), Some(PrivProtocol::Aes128));
        assert_eq!(
            parse_priv_protocol("aes256").ok(),
            Some(PrivProtocol::Aes256Blumenthal)
        );
        assert_eq!(parse_priv_protocol("3des").ok(), Some(PrivProtocol::Des3));
        assert!(parse_priv_protocol("chacha").is_err());
    }

    #[test]
    fn test_build_usm_user_no_auth_no_priv() {
        let config = SnmpTrapUsmUser {
            username: "trapuser".to_string(),
            auth_protocol: String::new(),
            auth_password: String::new(),
            priv_protocol: String::new(),
            priv_password: String::new(),
        };
        let user = build_usm_user(&config).unwrap_or_else(|e| panic!("应为合法配置: {e}"));
        assert_eq!(user.username().as_ref(), b"trapuser");
    }

    #[test]
    fn test_build_usm_user_priv_requires_auth() {
        let config = SnmpTrapUsmUser {
            username: "trapuser".to_string(),
            auth_protocol: String::new(),
            auth_password: String::new(),
            priv_protocol: "aes128".to_string(),
            priv_password: "privpass".to_string(),
        };
        assert!(build_usm_user(&config).is_err());
    }

    #[test]
    fn test_build_usm_user_unknown_protocol() {
        let config = SnmpTrapUsmUser {
            username: "trapuser".to_string(),
            auth_protocol: "rot13".to_string(),
            auth_password: String::new(),
            priv_protocol: String::new(),
            priv_password: String::new(),
        };
        assert!(build_usm_user(&config).is_err());
    }

    #[test]
    fn standard_trap_name_标准trap_oid映射() {
        assert_eq!(
            standard_trap_name("1.3.6.1.6.3.1.1.5.1"),
            Some("cold_start")
        );
        assert_eq!(standard_trap_name("1.3.6.1.6.3.1.1.5.3"), Some("link_down"));
        assert_eq!(
            standard_trap_name("1.3.6.1.6.3.1.1.5.5"),
            Some("auth_failure")
        );
        assert_eq!(
            standard_trap_name("1.3.6.1.6.3.1.1.5.7"),
            Some("enterprise_specific")
        );
        // 企业私有 OID（Cisco 前缀）无标准名
        assert_eq!(standard_trap_name("1.3.6.1.4.1.9.9.43.2.0.1"), None);
        assert_eq!(standard_trap_name("-"), None);
    }

    #[test]
    fn trap_event_severity_按标准trap分级() {
        assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.3"), "warning");
        assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.5"), "warning");
        assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.6"), "warning");
        assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.1"), "info");
        assert_eq!(trap_event_severity("1.3.6.1.6.3.1.1.5.4"), "info");
        // 企业私有与未知 OID → info
        assert_eq!(trap_event_severity("1.3.6.1.4.1.9.9.43.2.0.1"), "info");
    }

    #[test]
    fn test_format_varbinds() {
        let varbinds = vec![
            VarBind::new(oid!(1, 3, 6, 1, 2, 1, 1, 3, 0), Value::Integer(42)),
            VarBind::new(oid!(1, 3, 6, 1, 4, 1, 8072, 999), Value::Null),
        ];
        assert_eq!(
            format_varbinds(&varbinds),
            "1.3.6.1.2.1.1.3.0=42; 1.3.6.1.4.1.8072.999=NULL"
        );
        assert_eq!(format_varbinds(&[]), "");
    }

    #[test]
    fn test_truncate_text() {
        assert_eq!(truncate_text("short", 10), "short");
        let long = "a".repeat(MAX_VARBINDS_TEXT_CHARS + 10);
        let truncated = truncate_text(&long, MAX_VARBINDS_TEXT_CHARS);
        assert_eq!(truncated.chars().count(), MAX_VARBINDS_TEXT_CHARS + 1);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn 冷却_成功落库后才抑制且通道相互隔离() {
        let cooldowns: DashMap<CooldownKey, Instant> = DashMap::new();
        let key = CooldownKey {
            source: "192.0.2.10".parse::<IpAddr>().expect("测试 IP 合法"),
            version: "v2c".to_string(),
            channel: b"public".to_vec(),
            kind: "trap",
            trap_oid: "1.3.6.1.6.3.1.1.5.3".to_string(),
        };
        let other_channel = CooldownKey {
            channel: b"private".to_vec(),
            ..key.clone()
        };

        assert!(!is_in_cooldown(&cooldowns, &key, 60));
        assert!(cooldowns.is_empty(), "检查阶段不得写入冷却时间");
        mark_notification_written(&cooldowns, key.clone());
        assert!(is_in_cooldown(&cooldowns, &key, 60));
        assert!(
            !is_in_cooldown(&cooldowns, &other_channel, 60),
            "不同 community/USM 用户不得共用冷却桶"
        );
    }

    #[test]
    fn 重建指纹_仅冷却窗口变化不触发重建() {
        let base = SnmpTrapConfig {
            enabled: true,
            communities: vec![SnmpTrapCommunity {
                community: "public".to_string(),
                username: "核心交换机".to_string(),
            }],
            users: vec![SnmpTrapUsmUser {
                username: "trapuser".to_string(),
                auth_protocol: "sha256".to_string(),
                auth_password: "authpass".to_string(),
                priv_protocol: String::new(),
                priv_password: String::new(),
            }],
            ..SnmpTrapConfig::default()
        };

        let mut cooldown_only = base.clone();
        cooldown_only.cooldown_secs = cooldown_only.cooldown_secs.saturating_add(10);
        assert_eq!(
            TrapRebuildKey::of(&base),
            TrapRebuildKey::of(&cooldown_only),
            "冷却窗口每包实时读取，不应触发监听器重建"
        );

        let mut port = base.clone();
        port.port = 1162;
        assert_ne!(TrapRebuildKey::of(&base), TrapRebuildKey::of(&port));

        let mut community = base.clone();
        community.communities[0].community = "private".to_string();
        assert_ne!(TrapRebuildKey::of(&base), TrapRebuildKey::of(&community));

        let mut password = base.clone();
        password.users[0].auth_password = "changed".to_string();
        assert_ne!(
            TrapRebuildKey::of(&base),
            TrapRebuildKey::of(&password),
            "USM 凭据固化在接收器实例中，变化必须重建"
        );

        let mut disabled = base.clone();
        disabled.enabled = false;
        assert_ne!(TrapRebuildKey::of(&base), TrapRebuildKey::of(&disabled));
    }
}
