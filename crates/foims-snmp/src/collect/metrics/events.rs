//! 链路翻动与设备重启观测事件检测。

use std::collections::BTreeMap;

use serde_json::json;

use super::types::SnmpState;
use crate::events::ObsEvent;
use foims_models::{
    SNMP_EVENT_DEVICE_REBOOT, SNMP_EVENT_LINK_FLIP, SNMP_SEVERITY_CRITICAL, SNMP_SEVERITY_INFO,
    SNMP_SEVERITY_WARNING,
};

/// 重启判定的最小上机时长（秒）：上一轮 uptime 低于此值时不据此判重启
/// （刚上线/采集初期满载时钟不具参考性）。
const REBOOT_MIN_PREV_UPTIME_SECS: i64 = 300;

/// TimeTicks 32 位回绕上限（秒）：`u32::MAX` 百分之一秒 ≈ 497 天。
/// 回绕时本轮 uptime 会远小于上轮，若上轮已接近该上限则按回绕忽略，
/// 不误报重启（审计一 低-#）。
pub(crate) const SYSUPTIME_WRAP_SECS: i64 = u32::MAX as i64 / 100;
/// 判定回绕的容差：上轮 uptime 距回绕点不足一个轮询间隔量级时即视为回绕。
const SYSUPTIME_WRAP_MARGIN_SECS: i64 = 3600;

/// 基于上一轮与本轮 ifOperStatus 比对，检出链路翻动（up↔down）事件（纯函数）。
///
/// - 基线：`prev.if_status` 为空（首轮/旧数据）时不发事件；
/// - 方向：本轮 1=up、2=down 区分文案，其余编码归为 `changed`；
/// - 降噪：admin-down（ifAdminStatus=2）导致的 oper down 标注 `admin_down=true`
///   并降为 info（管理员主动关停不视为故障）；非 admin-down 的 down 为 critical，
///   up 恢复为 info。
pub fn detect_link_flips(
    prev: &SnmpState,
    cur_status: &BTreeMap<String, i32>,
    cur_admin: &BTreeMap<String, i32>,
) -> Vec<ObsEvent> {
    let mut events = Vec::new();
    // 空集表示本轮 ifTable 未采到数据（walk 抖动/设备异常），与「接口全部
    // 消失」不可区分；此时跳过 vanished 补报，避免整表误报 down
    if prev.if_status.is_empty() || cur_status.is_empty() {
        return events;
    }
    for (iface, &cur) in cur_status {
        let Some(&old) = prev.if_status.get(iface) else {
            continue;
        };
        if old == cur {
            continue;
        }
        let direction = match cur {
            1 => "up",
            2 => "down",
            _ => "changed",
        };
        let admin_down = cur == 2 && cur_admin.get(iface) == Some(&2);
        let severity = if direction == "up" || admin_down {
            SNMP_SEVERITY_INFO
        } else {
            SNMP_SEVERITY_CRITICAL
        };
        events.push(ObsEvent::new(
            SNMP_EVENT_LINK_FLIP,
            Some(iface.clone()),
            severity,
            json!({ "direction": direction, "admin_down": admin_down }),
        ));
    }
    // 接口消失补报：上轮 up 而本轮 ifTable 不再报告该接口（板卡拔出/
    // 子接口删除），标 vanished 并取 info 控制告警面
    for (iface, &old) in prev.if_status.iter() {
        if old == 1 && !cur_status.contains_key(iface) {
            events.push(ObsEvent::new(
                SNMP_EVENT_LINK_FLIP,
                Some(iface.clone()),
                SNMP_SEVERITY_INFO,
                json!({ "direction": "down", "vanished": true }),
            ));
        }
    }
    events
}

/// 基于 sysUpTime 回退检出设备重启（纯函数）。
///
/// `prev_uptime`/`cur_uptime` 为秒；本轮 < 上轮且上轮 > 300s 时判为重启，
/// 估算停机时长 = 轮询间隔 `gap_secs` − 当前 uptime（负值钳 0）。
pub fn detect_reboot(
    prev_uptime: Option<i64>,
    cur_uptime: Option<i64>,
    gap_secs: i64,
) -> Option<ObsEvent> {
    let (prev, cur) = match (prev_uptime, cur_uptime) {
        (Some(p), Some(c)) => (p, c),
        _ => return None,
    };
    if cur >= prev || prev <= REBOOT_MIN_PREV_UPTIME_SECS {
        return None;
    }
    // 32 位 TimeTicks 回绕：上轮接近上限、本轮回到小值，属正常回绕而非重启
    if prev >= SYSUPTIME_WRAP_SECS - SYSUPTIME_WRAP_MARGIN_SECS {
        return None;
    }
    let downtime = (gap_secs - cur).max(0);
    Some(ObsEvent::new(
        SNMP_EVENT_DEVICE_REBOOT,
        None,
        SNMP_SEVERITY_WARNING,
        json!({ "downtime": format_secs(downtime), "downtime_secs": downtime }),
    ))
}

/// 秒数格式化为 `Xh Ym Zs`（供重启通知文案 uptime 回退后估算停机时长）。
fn format_secs(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h}h {m}m {s}s")
}
