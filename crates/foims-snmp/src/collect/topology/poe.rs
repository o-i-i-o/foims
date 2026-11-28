//! POWER-ETHERNET-MIB（RFC 3621）PoE 供电端口采集（pethPsePortTable）与
//! 供电中断事件比对。
//!
//! pethPsePortTable（1.3.6.1.2.1.105.1.3.1）实例索引为
//! (pethPsePortGroupIndex, pethPsePortIndex) 双弧，RFC 3621 未定义 IfIndex
//! 列；主流厂商（Cisco/H3C 等）按 ifIndex 实例化 pethPsePortIndex，台账
//! 直接以表内端口号作 if_index，端口名经 ifDescr 表映射。实测功率
//! best-effort 取 Cisco `cpeExtPsePortPwrConsumption`（毫瓦），缺失为 NULL。

use std::collections::HashMap;
use std::time::Duration;

use async_snmp::{Client, Value, oid};
use tracing::debug;

use foims_common::log_warn;
use foims_models::{DevicePoePort, PoeRecord, SNMP_EVENT_POE_OFF, SNMP_SEVERITY_WARNING};

use super::ports::value_as_i32;
use crate::core::{
    SnmpError, SnmpParamsLegacy, build_auth, clean_snmp_text, format_snmp_error, snmp_target,
    wrap_snmp_error,
};
use crate::events::ObsEvent;

/// PoE 检测态：deliveringPower(3)。
const PSE_DELIVERING: i32 = 3;

/// walk pethPsePortTable 单列，返回 `(group, port) → 值` 映射。
///
/// RFC 3621 pethPsePortEntry：AdminEnable(3)/DetectionStatus(6)/
/// PowerClassifications(10)；越界列号显式拒绝，禁止兜底分支静默 walk 错列。
async fn walk_poe_column(client: &Client, col: u32) -> HashMap<(u32, u32), Value> {
    let base = match col {
        3 => oid!(1, 3, 6, 1, 2, 1, 105, 1, 3, 1, 3),
        6 => oid!(1, 3, 6, 1, 2, 1, 105, 1, 3, 1, 6),
        10 => oid!(1, 3, 6, 1, 2, 1, 105, 1, 3, 1, 10),
        other => {
            tracing::debug!("未知 PoE 列号 {other}，跳过");
            return HashMap::new();
        }
    };
    let mut map = HashMap::new();
    let mut walk = match client.walk(base) {
        Ok(walk) => walk,
        Err(e) => {
            // 留痕底层错误详情：区分"设备无 PoE 表"与"采集失败"
            log_warn!(
                "log.device.snmp.poe_walk_failed",
                error = format_snmp_error(e).log_string()
            );
            return map;
        }
    };
    while let Some(result) = walk.next().await {
        let Ok(vb) = result else { continue };
        if vb.value.is_exception() {
            if matches!(vb.value, Value::EndOfMibView) {
                break;
            }
            continue;
        }
        let arcs = vb.oid.arcs();
        // 前缀 12 弧 + group + port
        if arcs.len() >= 14 {
            let group = arcs[arcs.len() - 2];
            let port = arcs[arcs.len() - 1];
            map.insert((group, port), vb.value.clone());
        }
    }
    map
}

fn i32_at(map: &HashMap<(u32, u32), Value>, key: &(u32, u32)) -> Option<i32> {
    map.get(key).and_then(|v| value_as_i32(Some(v)))
}

/// walk `cpeExtPsePortPwrConsumption`（1.3.6.1.4.1.9.9.402.1.2.1.9，
/// CISCO-POWER-ETHERNET-EXT-MIB，单位毫瓦，索引双弧 (group, port)）：
/// 非 Cisco 设备不实现该表，walk 失败只记告警并返回空映射（实测功率落 NULL）。
async fn walk_poe_power_consumption(client: &Client) -> HashMap<(u32, u32), f64> {
    let mut map = HashMap::new();
    let mut walk = match client.walk(oid!(1, 3, 6, 1, 4, 1, 9, 9, 402, 1, 2, 1, 9)) {
        Ok(walk) => walk,
        Err(e) => {
            // 留痕底层错误详情：区分"非 Cisco 无功率表"与"采集失败"
            log_warn!(
                "log.device.snmp.poe_walk_failed",
                error = format_snmp_error(e).log_string()
            );
            return map;
        }
    };
    while let Some(result) = walk.next().await {
        let Ok(vb) = result else { continue };
        if vb.value.is_exception() {
            if matches!(vb.value, Value::EndOfMibView) {
                break;
            }
            continue;
        }
        let arcs = vb.oid.arcs();
        // 前缀 13 弧 + group + port
        if arcs.len() >= 15
            && let Some(&port) = arcs.last()
            && let Some(&group) = arcs.get(arcs.len() - 2)
            && let Some(raw) = value_as_i32(Some(&vb.value))
        {
            map.insert((group, port), f64::from(raw) / 1000.0);
        }
    }
    map
}

/// 采集 PoE 端口：pethPsePortTable 列 3/6/10（管理态/检测态/功率类别）
/// 逐列 walk，行由三列键并集驱动，再按 (group, port) 对齐实测功率。
///
/// 错误仅来自鉴权构造与会话建立；表缺失或列缺失只降级为空值。
pub async fn get_poe_ports_via_snmp(
    params: &SnmpParamsLegacy,
) -> Result<Vec<PoeRecord>, SnmpError> {
    let addr = snmp_target(&params.ip, params.port);
    let timeout = Duration::from_secs(params.timeout_secs);
    let auth = build_auth(params).map_err(SnmpError::Message)?;
    let client = Client::builder(&addr, auth)
        .construction_timeout(timeout)
        .request_timeout(timeout)
        .retry(params.retry())
        .connect()
        .await
        .map_err(|e| wrap_snmp_error("server.snmp.error.session_create_failed", e))?;

    let if_descr = crate::collect::walk::walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 2),
        "log.device.snmp.poe_walk_failed",
    )
    .await;

    let admin = walk_poe_column(&client, 3).await;
    let detection = walk_poe_column(&client, 6).await;
    let class_map = walk_poe_column(&client, 10).await;
    let power_map = walk_poe_power_consumption(&client).await;

    // 行由三列键并集驱动；RFC 3621 无 IfIndex 列，主流厂商 pethPsePortIndex
    // 即 ifIndex，直接以表内端口号归属端口（见模块注释）
    let mut keys: Vec<(u32, u32)> = admin
        .keys()
        .chain(detection.keys())
        .chain(class_map.keys())
        .copied()
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let mut ports = Vec::new();
    for &(group, port) in &keys {
        let Ok(if_index) = i32::try_from(port) else {
            continue;
        };
        let if_name = clean_snmp_text(if_descr.get(&port).and_then(|v| v.as_str()));
        ports.push(PoeRecord {
            if_index,
            if_name,
            admin_status: i32_at(&admin, &(group, port)),
            detection_status: i32_at(&detection, &(group, port)),
            power_class: i32_at(&class_map, &(group, port)),
            measured_power_w: power_map.get(&(group, port)).copied(),
        });
    }

    debug!("获取 PoE 端口完成: {} 条记录", ports.len());
    Ok(ports)
}

/// 比对上一轮与本轮 PoE 端口：`delivering(3)` 转入非供电态即产出
/// `poe_port_off`(warning)，转入 searching(2) 属重协商过渡态、不告警。
///
/// 纯函数：`prev` 为设备现有 device_poe_ports 行，`cur` 为本轮采集记录，按
/// `if_index` 对齐；首轮基线（prev 空）不发事件。detail 含端口名/类别/前后状态。
#[must_use]
pub fn diff_poe_power(prev: &[DevicePoePort], cur: &[PoeRecord]) -> Vec<ObsEvent> {
    let prev_by_if: HashMap<i32, Option<i32>> = prev
        .iter()
        .map(|r| (r.if_index, r.detection_status))
        .collect();

    let mut events = Vec::new();
    for r in cur {
        let Some(PSE_DELIVERING) = prev_by_if.get(&r.if_index).copied().flatten() else {
            continue;
        };
        if let Some(status) = r.detection_status
            && status != PSE_DELIVERING
            && status != 2
        {
            events.push(ObsEvent::new(
                SNMP_EVENT_POE_OFF,
                r.if_name.clone(),
                SNMP_SEVERITY_WARNING,
                serde_json::json!({
                    "interface": r.if_name,
                    "power_class": r.power_class,
                    "from": "delivering",
                    "to": status,
                }),
            ));
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn cur(if_index: i32, status: i32) -> PoeRecord {
        PoeRecord {
            if_index,
            if_name: Some(format!("Gi0/{if_index}")),
            admin_status: Some(1),
            detection_status: Some(status),
            power_class: Some(2),
            measured_power_w: None,
        }
    }

    fn prev(if_index: i32, status: i32) -> DevicePoePort {
        DevicePoePort {
            id: Uuid::new_v4(),
            device_id: Uuid::new_v4(),
            if_index,
            if_name: Some(format!("Gi0/{if_index}")),
            admin_status: Some(1),
            detection_status: Some(status),
            power_class: Some(2),
            measured_power_w: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn baseline_no_events() {
        let events = diff_poe_power(&[], &[cur(1, 4)]);
        assert!(events.is_empty(), "首轮基线不发供电中断事件");
    }

    #[test]
    fn delivering_to_off_alerts() {
        let prev_rows = vec![prev(1, PSE_DELIVERING)];
        // 端口 1 由 delivering 转 fault(4) → 告警
        let events = diff_poe_power(&prev_rows, &[cur(1, 4)]);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, SNMP_EVENT_POE_OFF);
        assert_eq!(events[0].severity, "warning");
    }

    #[test]
    fn still_delivering_no_alert() {
        let prev_rows = vec![prev(1, PSE_DELIVERING)];
        assert!(diff_poe_power(&prev_rows, &[cur(1, PSE_DELIVERING)]).is_empty());
    }

    #[test]
    fn searching_transition_not_alerted() {
        let prev_rows = vec![prev(1, PSE_DELIVERING)];
        assert!(diff_poe_power(&prev_rows, &[cur(1, 2)]).is_empty());
    }

    #[test]
    fn was_off_now_off_no_alert() {
        let prev_rows = vec![prev(1, 4)];
        assert!(diff_poe_power(&prev_rows, &[cur(1, 4)]).is_empty());
    }
}
