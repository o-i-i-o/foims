//! POWER-ETHERNET-MIB（RFC 3621）PoE 供电端口采集（pethPsePortTable）与
//! 供电中断事件比对。
//!
//! pethPsePortTable（1.3.6.1.2.1.105.1.1.1）实例索引为
//! (pethPsePortGroupIndex, pethPsePortIndex) 双弧，RFC 3621 未定义 IfIndex
//! 列；主流厂商（Cisco/H3C 等）按 ifIndex 实例化 pethPsePortIndex，台账
//! 直接以表内端口号作 if_index，端口名经 ifDescr 表映射。实测功率
//! best-effort 取 Cisco `cpeExtPsePortPwrConsumption`（毫瓦），缺失为 NULL。

use std::collections::HashMap;

use async_snmp::{Client, Value, oid};
use tracing::debug;

use foims_models::{
    DevicePoePort, PoeBudget, PoeRecord, SNMP_EVENT_POE_OFF, SNMP_SEVERITY_WARNING,
};

use super::ports::value_as_i32;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};
use crate::events::ObsEvent;

/// PoE 检测态：deliveringPower(3)。
const PSE_DELIVERING: i32 = 3;

/// walk pethPsePortTable 单列，返回 `(group, port) → 值` 映射。
///
/// RFC 3621 pethPsePortEntry：AdminEnable(3)/PowerPriority(4)/PowerPairs(5)/
/// PowerPairsDetectionStatus(6)/PowerClassifications(10)；越界列号显式拒绝，
/// 禁止兜底分支静默 walk 错列。
async fn walk_poe_column(client: &Client, col: u32) -> HashMap<(u32, u32), Value> {
    // RFC 3621 pethPsePortEntry：AdminEnable(3)/PowerPriority(4)/
    // PowerPairs(5)/DetectionStatus(6)/PowerClassifications(10)；
    // 越界列号显式拒绝，禁止兜底分支静默 walk 错列
    if !matches!(col, 3 | 4 | 5 | 6 | 10) {
        tracing::debug!("未知 PoE 列号 {col}，跳过");
        return HashMap::new();
    }
    let base = crate::core::oids::column_oid(&[1, 3, 6, 1, 2, 1, 105, 1, 1], 1, col);
    crate::collect::walk::walk_pair_value_map(client, base, "log.device.snmp.poe_walk_failed").await
}

fn i32_at(map: &HashMap<(u32, u32), Value>, key: &(u32, u32)) -> Option<i32> {
    map.get(key).and_then(|v| value_as_i32(Some(v)))
}

/// walk `cpeExtPsePortPwrConsumption`（1.3.6.1.4.1.9.9.402.1.2.1.9，
/// CISCO-POWER-ETHERNET-EXT-MIB，单位毫瓦，索引双弧 (group, port)）：
/// 非 Cisco 设备不实现该表，walk 失败只记告警并返回空映射（实测功率落 NULL）。
async fn walk_poe_power_consumption(client: &Client) -> HashMap<(u32, u32), f64> {
    crate::collect::walk::walk_pair_value_map(
        client,
        oid!(1, 3, 6, 1, 4, 1, 9, 9, 402, 1, 2, 1, 9),
        "log.device.snmp.poe_walk_failed",
    )
    .await
    .into_iter()
    .filter_map(|(key, value)| value_as_i32(Some(&value)).map(|raw| (key, f64::from(raw) / 1000.0)))
    .collect()
}

/// 采集 PoE 端口与供电预算：pethPsePortTable 列 3/4/5/6/10（管理态/优先级/
/// 线对/检测态/功率类别）逐列 walk，行由列键并集驱动，再按 (group, port)
/// 对齐实测功率；预算取 pethMainPseTable 标量列 2/4（容量/实测，瓦）。
///
/// 错误仅来自鉴权构造与会话建立；表缺失或列缺失只降级为空值。
pub async fn get_poe_ports_via_snmp(
    params: &SnmpParams,
) -> Result<(Vec<PoeRecord>, PoeBudget), SnmpError> {
    let client = crate::core::open_session(params).await?;

    // 端口名 + 列 + 实测功率 + 预算标量互不依赖：并发下发
    let (
        if_descr,
        admin,
        priority,
        pairs,
        detection,
        class_map,
        power_map,
        main_power,
        main_consumed,
    ) = tokio::join!(
        crate::collect::walk::walk_index_value_map(
            &client,
            crate::core::oids::if_descr(),
            "log.device.snmp.poe_walk_failed",
        ),
        walk_poe_column(&client, 3),
        walk_poe_column(&client, 4),
        walk_poe_column(&client, 5),
        walk_poe_column(&client, 6),
        walk_poe_column(&client, 10),
        walk_poe_power_consumption(&client),
        crate::collect::walk::walk_index_value_map(
            &client,
            crate::core::oids::peth_main_pse_power(),
            "log.device.snmp.poe_walk_failed"
        ),
        crate::collect::walk::walk_index_value_map(
            &client,
            crate::core::oids::peth_main_pse_consumption_power(),
            "log.device.snmp.poe_walk_failed"
        ),
    );

    // 行由列键并集驱动；RFC 3621 无 IfIndex 列，主流厂商 pethPsePortIndex
    // 即 ifIndex，直接以表内端口号归属端口（见模块注释）
    let mut keys: Vec<(u32, u32)> = admin
        .keys()
        .chain(detection.keys())
        .chain(class_map.keys())
        .chain(priority.keys())
        .chain(pairs.keys())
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
            power_priority: i32_at(&priority, &(group, port)),
            power_pairs: i32_at(&pairs, &(group, port)),
        });
    }
    // 预算标量：每设备一组，取首实例值（多电源模块设备各实例按组号区分，
    // 求和无统一口径，首组即主 PSE）
    let budget = PoeBudget {
        // RFC 3621 pethMainPsePower/pethMainPseConsumptionPower 单位均为瓦
        capacity_watts: main_power
            .values()
            .next()
            .and_then(Value::as_u32)
            .map(f64::from),
        consumed_watts: main_consumed
            .values()
            .next()
            .and_then(Value::as_u32)
            .map(f64::from),
    };

    debug!("获取 PoE 端口完成: {} 条记录", ports.len());
    Ok((ports, budget))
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
            power_priority: None,
            power_pairs: None,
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
            power_priority: None,
            power_pairs: None,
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
