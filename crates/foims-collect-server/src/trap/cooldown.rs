//! 来源/通道/OID 维度的通知频控与变量绑定文本。

use std::net::IpAddr;
use std::time::{Duration, Instant};

use async_snmp::VarBind;
use dashmap::DashMap;
use foims_common::log_warn;

use super::{COOLDOWN_MAP_CAPACITY, MAX_VARBINDS_TEXT_CHARS};

/// 冷却键：来源地址 + 版本 + USM 用户名/community + 通知种类 + Trap OID。
///
/// 保留 OID 与通道维度：同设备的不同告警、同一 NAT 后的不同用户互不抑制。
/// 通道字段为明文协议字节，仅存内存且不输出到日志。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CooldownKey {
    pub(super) source: IpAddr,
    pub(super) version: String,
    pub(super) channel: Vec<u8>,
    pub(super) kind: &'static str,
    pub(super) trap_oid: String,
}

/// 判断通知是否处于冷却窗口；只检查与清理过期条目，不写入冷却时间。
pub(super) fn is_in_cooldown(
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
pub(super) fn mark_notification_written(
    cooldowns: &DashMap<CooldownKey, Instant>,
    key: CooldownKey,
) {
    cooldowns.insert(key, Instant::now());
}

/// 将变量绑定格式化为 `oid=值` 列表（`; ` 分隔），超长截断。
pub(super) fn format_varbinds(varbinds: &[VarBind]) -> String {
    let text = varbinds
        .iter()
        .map(|vb| format!("{}={}", vb.oid, vb.value))
        .collect::<Vec<_>>()
        .join("; ");
    truncate_text(&text, MAX_VARBINDS_TEXT_CHARS)
}

/// 按字符边界截断文本，截断处以「…」结尾。
pub(super) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{truncated}…")
}
