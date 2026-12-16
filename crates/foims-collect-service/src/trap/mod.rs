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
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::reload_status::{RELOAD_DISABLED, RELOAD_OK, RELOAD_PENDING_RETRY, ServiceReloadStatus};
use async_snmp::notification::{NotificationAcceptance, NotificationReceiver};
use async_snmp::v3::{AuthoritativeEngine, DesSaltState, UsmUser};
use async_snmp::{Notification, SecurityLevel, Version};
use dashmap::DashMap;
use foims_common::config::{SharedConfig, SnmpTrapConfig, SnmpTrapUsmUser};
use foims_common::{log_error, log_info};
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use tokio::sync::watch::Receiver as ChangeReceiver;

mod cooldown;
mod event;
mod notify;

use cooldown::{CooldownKey, format_varbinds, is_in_cooldown, mark_notification_written};
use notify::handle_notification;

/// 站内通知类型标识（notifications.notification_type 列）
pub(super) const NOTIFICATION_TYPE_SNMP_TRAP: &str = "snmp_trap";
/// 站内通知标题 i18n key（前端按用户语言翻译展示）
pub(super) const NOTIFICATION_TITLE_KEY: &str = "server.notification.snmp_trap.title";
/// 无变量绑定时的正文 i18n key
pub(super) const NOTIFICATION_BODY_KEY: &str = "server.notification.snmp_trap.body";
/// 带变量绑定时的正文 i18n key
pub(super) const NOTIFICATION_BODY_VARBINDS_KEY: &str =
    "server.notification.snmp_trap.body_varbinds";
/// 变量绑定文本最大长度（超出截断，防止超长 trap 撑爆通知内容）
pub(super) const MAX_VARBINDS_TEXT_CHARS: usize = 500;
/// 冷却表容量上限：达到后清理过期条目，防止伪造来源地址撑大内存
pub(super) const COOLDOWN_MAP_CAPACITY: usize = 1024;

/// 重建失败后的重试间隔：一次误配不能让人工修正前的监听永久停摆。
const REBUILD_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// 当前生效的监听器及其构建配置。
///
/// `cooldown_secs` 不参与重建：冷却窗口每包从共享配置读取。白名单、USM
/// 用户和端点固化在 `NotificationReceiver` 中，变更时由监督循环比较并重建。
struct ActiveTrap {
    config: Arc<SnmpTrapConfig>,
    receiver: NotificationReceiver,
}

/// 比较需要重建监听器的配置；冷却时长变化只影响后续数据包。
fn receiver_config_changed(current: &SnmpTrapConfig, desired: &SnmpTrapConfig) -> bool {
    current.enabled != desired.enabled
        || current.bind_addr != desired.bind_addr
        || current.port != desired.port
        || current.communities != desired.communities
        || current.users != desired.users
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
        let desired = Arc::new(config.load().snmp.trap.clone());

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
            .is_none_or(|active| receiver_config_changed(&active.config, &desired))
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
        let active_config = Arc::clone(&active_ref.config);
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
    desired: &Arc<SnmpTrapConfig>,
) -> Result<String, String> {
    let endpoint_changed = active
        .as_ref()
        .is_some_and(|active| active.config.bind_endpoint() != desired.bind_endpoint());

    if endpoint_changed {
        let receiver = build_receiver(desired).await?;
        let local = receiver.local_addr().to_string();
        *active = Some(ActiveTrap {
            config: Arc::clone(desired),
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
                config: Arc::clone(desired),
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

/// 通知种类文案：trap（未确认）/ inform（已确认）。
pub(super) fn notification_kind(notification: &Notification) -> &'static str {
    if notification.is_confirmed() {
        "inform"
    } else {
        "trap"
    }
}

#[cfg(test)]
mod tests;
