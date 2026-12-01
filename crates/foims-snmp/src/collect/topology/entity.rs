//! ENTITY-MIB / ENTITY-SENSOR-MIB 采集（物理实体清单 + 传感器读数）。
//!
//! `entPhysicalTable`（1.3.6.1.2.1.47.1.1.1.1，RFC 6933）与
//! `entPhySensorTable`（1.3.6.1.2.1.99.1.1.1，RFC 3433）都以单一
//! entPhysicalIndex 为实例索引：列 OID 为表基 + entry(.1) + 列号，实例
//! 尾弧即实体索引。两表都以「各列索引并集」驱动遍历：单列缺失只把该字段
//! 降级为 NULL，不丢整行。vendor 差异或缺失列一律降级 NULL/跳过，不阻断同步。

use std::collections::HashMap;

use async_snmp::{Client, Value, oid};
use tracing::debug;

use foims_models::{EntityRecord, SensorRecord};

use super::ports::value_as_i32;
use crate::collect::walk::walk_index_value_map;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// entPhysicalClass 数值 → 可读类别名（未知值回退 `class<N>`）。
fn ent_class_name(raw: Option<i32>) -> Option<String> {
    let value = raw?;
    let name = match value {
        1 => "other",
        2 => "unknown",
        3 => "chassis",
        4 => "port",
        5 => "powerSupply",
        6 => "fan",
        7 => "module",
        8 => "card",
        9 => "sensor",
        10 => "tModule",
        11 => "backplane",
        12 => "container",
        _ => return Some(format!("class{value}")),
    };
    Some(name.to_string())
}

/// SNMP TruthValue（1=true/2=false）→ Option<bool>。
fn truth_to_bool(raw: Option<i32>) -> Option<bool> {
    match raw? {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// 取单弧索引列映射里的字符串值（复用 B3 归一：trim/空串/异常字面量 → None）。
fn str_value(map: &HashMap<u32, Value>, index: u32) -> Option<String> {
    clean_snmp_text(map.get(&index).and_then(|v| v.as_str()))
}

/// 采集物理实体清单（类别/名称/型号/序列号/厂商/三级版本/FRU/父实体）。
///
/// 错误仅来自鉴权构造与会话建立；单列 walk 失败只记日志并降级为空值。
pub async fn get_entities_via_snmp(params: &SnmpParams) -> Result<Vec<EntityRecord>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    let descr = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 2),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let class_map = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 5),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let contained = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 4),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let name_map = walk_index_value_map(
        &client,
        crate::core::oids::ent_physical_name(),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let hw_rev = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 8),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let fw_rev = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 9),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let sw_rev = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 10),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let serial = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 11),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let mfg = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 12),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let model = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 13),
        "log.device.snmp.entity_walk_failed",
    )
    .await;
    let is_fru = walk_index_value_map(
        &client,
        oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 16),
        "log.device.snmp.entity_walk_failed",
    )
    .await;

    let mut entities = Vec::new();
    // 排序去重保证台账输出确定性
    let mut indexes: Vec<u32> = descr
        .keys()
        .chain(name_map.keys())
        .chain(class_map.keys())
        .chain(model.keys())
        .chain(serial.keys())
        .copied()
        .collect();
    indexes.sort_unstable();
    indexes.dedup();
    for index in indexes {
        let index = &index;
        entities.push(EntityRecord {
            ent_index: i32::try_from(*index).unwrap_or(0),
            ent_class: ent_class_name(value_as_i32(class_map.get(index))),
            name: str_value(&name_map, *index),
            descr: str_value(&descr, *index),
            model_name: str_value(&model, *index),
            serial_num: str_value(&serial, *index),
            mfg_name: str_value(&mfg, *index),
            hw_rev: str_value(&hw_rev, *index),
            fw_rev: str_value(&fw_rev, *index),
            sw_rev: str_value(&sw_rev, *index),
            is_fru: truth_to_bool(value_as_i32(is_fru.get(index))),
            parent_index: value_as_i32(contained.get(index)),
        });
    }

    debug!("获取物理实体完成: {} 条记录", entities.len());
    Ok(entities)
}

/// 采集传感器读数（类型/量程标度/精度/当前值/状态/名称，按实体索引归属）。
///
/// 名称取自 entPhysicalTable 的 entPhysicalName（同一 entPhysicalIndex 索引）。
pub async fn get_sensors_via_snmp(params: &SnmpParams) -> Result<Vec<SensorRecord>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    let mut by_key: HashMap<u32, SensorRecord> = HashMap::new();

    let type_map = walk_sensor_columns(&client, 1).await;
    let scale_map = walk_sensor_columns(&client, 2).await;
    let precision_map = walk_sensor_columns(&client, 3).await;
    let value_map = walk_sensor_columns(&client, 4).await;
    let status_map = walk_sensor_columns(&client, 5).await;
    // 名称：entPhysicalName 与传感器共用 entPhysicalIndex 索引
    let name_map = walk_index_value_map(
        &client,
        crate::core::oids::ent_physical_name(),
        "log.device.snmp.entity_walk_failed",
    )
    .await;

    for key in type_map
        .keys()
        .chain(value_map.keys())
        .chain(scale_map.keys())
        .chain(precision_map.keys())
        .chain(status_map.keys())
        .copied()
    {
        let sensor_scale = value_as_i32(scale_map.get(&key));
        // RFC 3433：读数以 10^scale 为单位（如 milli=10^-3），落库前换算为
        // 基准单位，避免毫摄氏度等原始值差千倍
        let factor =
            crate::collect::resource::transform::entity_scale_factor(sensor_scale.unwrap_or(9))
                .unwrap_or(1.0);
        by_key.insert(
            key,
            SensorRecord {
                ent_index: i32::try_from(key).unwrap_or(0),
                sensor_type: value_as_i32(type_map.get(&key)),
                sensor_scale,
                sensor_precision: value_as_i32(precision_map.get(&key)),
                sensor_value: value_map
                    .get(&key)
                    .and_then(|v| {
                        v.as_i32()
                            .map(f64::from)
                            .or_else(|| v.as_u64().map(|u| u as f64))
                    })
                    .map(|raw| raw * factor),
                sensor_status: value_as_i32(status_map.get(&key)),
                name: str_value(&name_map, key),
            },
        );
    }

    let mut sensors: Vec<SensorRecord> = by_key.into_values().collect();
    // 输出按实体索引排序，保证台账确定性
    sensors.sort_by_key(|s| s.ent_index);
    debug!("获取传感器完成: {} 条记录", sensors.len());
    Ok(sensors)
}

/// walk entPhySensorTable 单列，返回 `entPhysicalIndex → 值` 映射
///（RFC 3433：单弧索引，实例尾弧即实体索引）。
async fn walk_sensor_columns(client: &Client, col: u32) -> HashMap<u32, async_snmp::Value> {
    // 列 OID = 表基(9 弧：1.3.6.1.2.1.99.1.1) + entry(.1) + 列号；
    // RFC 3433 entPhySensorEntry：Type(1)/Scale(2)/Precision(3)/Value(4)/OperStatus(5)
    let base = match col {
        1 => oid!(1, 3, 6, 1, 2, 1, 99, 1, 1, 1, 1),
        2 => oid!(1, 3, 6, 1, 2, 1, 99, 1, 1, 1, 2),
        3 => oid!(1, 3, 6, 1, 2, 1, 99, 1, 1, 1, 3),
        4 => oid!(1, 3, 6, 1, 2, 1, 99, 1, 1, 1, 4),
        5 => oid!(1, 3, 6, 1, 2, 1, 99, 1, 1, 1, 5),
        // 未知列号直接跳过，不给兜底 OID（否则静默 walk 到错列）
        other => {
            tracing::debug!("未知传感器列号 {other}，跳过");
            return HashMap::new();
        }
    };
    walk_index_value_map(client, base, "log.device.snmp.sensor_walk_failed").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ent_class_name_映射已知与未知类别() {
        assert_eq!(ent_class_name(Some(3)).as_deref(), Some("chassis"));
        assert_eq!(ent_class_name(Some(4)).as_deref(), Some("port"));
        assert_eq!(ent_class_name(Some(6)).as_deref(), Some("fan"));
        assert_eq!(ent_class_name(Some(99)).as_deref(), Some("class99"));
        assert_eq!(ent_class_name(None), None);
    }

    #[test]
    fn truth_to_bool_仅识别_1_与_2() {
        assert_eq!(truth_to_bool(Some(1)), Some(true));
        assert_eq!(truth_to_bool(Some(2)), Some(false));
        assert_eq!(truth_to_bool(Some(0)), None);
        assert_eq!(truth_to_bool(Some(3)), None);
        assert_eq!(truth_to_bool(None), None);
    }
}
