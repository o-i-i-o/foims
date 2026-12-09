//! ENTITY-MIB / ENTITY-SENSOR-MIB 采集（物理实体清单 + 传感器读数）。
//!
//! `entPhysicalTable`（1.3.6.1.2.1.47.1.1.1.1，RFC 6933）与
//! `entPhySensorTable`（1.3.6.1.2.1.99.1.1.1，RFC 3433）都以单一
//! entPhysicalIndex 为实例索引：列 OID 为表基 + entry(.1) + 列号，实例
//! 尾弧即实体索引。两表都以「各列索引并集」驱动遍历：单列缺失只把该字段
//! 降级为 NULL，不丢整行。vendor 差异或缺失列一律降级 NULL/跳过，不阻断同步。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_snmp::{Client, Value, oid};
use tracing::debug;
use uuid::Uuid;

use foims_models::{EntityRecord, SensorRecord};

use super::ports::value_as_i32;
use crate::collect::walk::walk_index_value_map;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// 实体名称只在同一设备连续执行「实体 → 传感器」两步时短暂复用。
/// device_id 是设备稳定主键，与 IP:port 共同构成缓存键，避免 IP 迁移/复用后
/// 的 60 秒内命中另一台设备的名称。不复制 community/密码等凭据，一分钟后失效。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EntityNameKey {
    device_id: Uuid,
    ip: String,
    port: i32,
}

struct EntityNameCacheEntry {
    fetched_at: Instant,
    names: HashMap<u32, Value>,
}

static ENTITY_NAME_CACHE: LazyLock<Mutex<HashMap<EntityNameKey, EntityNameCacheEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const ENTITY_NAME_CACHE_TTL: Duration = Duration::from_secs(60);
const ENTITY_NAME_CACHE_MAX_DEVICES: usize = 64;

fn entity_name_key(params: &SnmpParams, device_id: Uuid) -> EntityNameKey {
    EntityNameKey {
        device_id,
        ip: params.ip.clone(),
        port: params.port,
    }
}

fn cache_entity_names(params: &SnmpParams, device_id: Uuid, names: HashMap<u32, Value>) {
    let mut guard = ENTITY_NAME_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    guard.retain(|_, entry| entry.fetched_at.elapsed() <= ENTITY_NAME_CACHE_TTL);
    if guard.len() >= ENTITY_NAME_CACHE_MAX_DEVICES
        && let Some(key) = guard.keys().next().cloned()
    {
        guard.remove(&key);
    }
    guard.insert(
        entity_name_key(params, device_id),
        EntityNameCacheEntry {
            fetched_at: Instant::now(),
            names,
        },
    );
}

fn take_cached_entity_names(params: &SnmpParams, device_id: Uuid) -> Option<HashMap<u32, Value>> {
    let mut guard = ENTITY_NAME_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let key = entity_name_key(params, device_id);
    let fresh = guard
        .get(&key)
        .is_some_and(|entry| entry.fetched_at.elapsed() <= ENTITY_NAME_CACHE_TTL);
    if fresh {
        guard.remove(&key).map(|entry| entry.names)
    } else {
        guard.remove(&key);
        None
    }
}

/// entPhysicalClass 数值 → 可读类别名（RFC 6933；未知值回退 `class<N>`）。
fn ent_class_name(raw: Option<i32>) -> Option<String> {
    let value = raw?;
    let name = match value {
        1 => "other",
        2 => "unknown",
        3 => "chassis",
        4 => "backplane",
        5 => "container",
        6 => "powerSupply",
        7 => "fan",
        8 => "sensor",
        9 => "module",
        10 => "port",
        11 => "stack",
        12 => "cpu",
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
pub async fn get_entities_via_snmp(
    params: &SnmpParams,
    device_id: Uuid,
) -> Result<Vec<EntityRecord>, SnmpError> {
    let client = crate::core::open_session(params).await?;
    let (entities, names) = collect_entities(&client).await;
    // 空映射不缓存：若名称列仅本轮 walk 失败，传感器侧仍可独立重试一次。
    if !names.is_empty() {
        cache_entity_names(params, device_id, names);
    }
    Ok(entities)
}

/// 实体清单与名称映射同次采集：供同步入口复用名称，避免传感器再走一遍
/// entPhysicalName 全表。E13 别名映射（entAliasMappingTable）同步 walk：
/// 实例索引 = 逻辑实体号.ifIndex，值为实体索引，按 ifIndex 归到实体。
async fn collect_entities(client: &Client) -> (Vec<EntityRecord>, HashMap<u32, Value>) {
    // 12 项互不依赖：并发下发，避免串行 RTT 叠加（端口/LLDP 采集同口径）
    let (
        descr,
        class_map,
        contained,
        name_map,
        hw_rev,
        fw_rev,
        sw_rev,
        serial,
        mfg,
        model,
        is_fru,
        alias,
    ) = tokio::join!(
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 2),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 5),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 4),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            crate::core::oids::ent_physical_name(),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 8),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 9),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 10),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 11),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 12),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 13),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 16),
            "log.device.snmp.entity_walk_failed",
        ),
        walk_index_value_map(
            client,
            crate::core::oids::ent_alias_mapping_identifier(),
            "log.device.snmp.entity_walk_failed",
        ),
    );

    // E13：别名映射 ifIndex → 实体索引（实例尾 2 弧 = 逻辑实体号.ifIndex）
    let mut if_to_entity: HashMap<u32, u32> = HashMap::new();
    for (if_index, value) in &alias {
        if let Some(entity) = value_as_i32(Some(value))
            && let Some(entity) = u32::try_from(entity).ok()
        {
            if_to_entity.insert(*if_index, entity);
        }
    }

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
            interface_ifindexes: if_to_entity
                .iter()
                .filter(|(_, entity)| **entity == *index)
                .map(|(&if_index, _)| if_index)
                .collect(),
        });
    }

    debug!("获取物理实体完成: {} 条记录", entities.len());
    (entities, name_map)
}

/// RFC 3433 entPhySensorType → 计量单位文本（E13）：unknown 类型与
/// other/truthvalue 不出单位；未知类型值回退 None。
fn sensor_unit(sensor_type: Option<i32>) -> Option<&'static str> {
    match sensor_type? {
        3 => Some("V"),
        4 => Some("A"),
        5 => Some("W"),
        6 => Some("Hz"),
        7 => Some("°C"),
        8 => Some("%RH"),
        9 => Some("rpm"),
        10 => Some("cmm"),
        _ => None,
    }
}

/// 采集传感器读数（类型/量程标度/精度/当前值/状态/名称/单位，按实体索引归属）。
///
/// 名称取自 entPhysicalTable 的 entPhysicalName（同一 entPhysicalIndex 索引）。
pub async fn get_sensors_via_snmp(
    params: &SnmpParams,
    device_id: Uuid,
) -> Result<Vec<SensorRecord>, SnmpError> {
    let names = take_cached_entity_names(params, device_id);
    let client = crate::core::open_session(params).await?;
    Ok(collect_sensors(&client, names.as_ref()).await)
}

async fn collect_sensors(
    client: &Client,
    names: Option<&HashMap<u32, Value>>,
) -> Vec<SensorRecord> {
    let mut by_key: HashMap<u32, SensorRecord> = HashMap::new();

    // 五个传感器列互不依赖：并发下发；名称由调用方同会话复用时不再 walk。
    let (type_map, scale_map, precision_map, value_map, status_map, walked_names) = tokio::join!(
        walk_sensor_columns(client, 1),
        walk_sensor_columns(client, 2),
        walk_sensor_columns(client, 3),
        walk_sensor_columns(client, 4),
        walk_sensor_columns(client, 5),
        async {
            match names {
                Some(_) => HashMap::new(),
                None => {
                    walk_index_value_map(
                        client,
                        crate::core::oids::ent_physical_name(),
                        "log.device.snmp.entity_walk_failed",
                    )
                    .await
                }
            }
        },
    );
    let name_map = names.unwrap_or(&walked_names);

    for key in type_map
        .keys()
        .chain(value_map.keys())
        .chain(scale_map.keys())
        .chain(precision_map.keys())
        .chain(status_map.keys())
        .copied()
    {
        let sensor_scale = value_as_i32(scale_map.get(&key));
        let sensor_precision = value_as_i32(precision_map.get(&key));
        // RFC 3433：读数以 10^scale 为单位（如 milli=10^-3），且正 precision
        // 表示定点小数位数，落库前统一换算为基准单位，避免毫摄氏度或
        // 放大 10/100 倍的原始值入台账
        let scale_factor =
            crate::collect::resource::transform::entity_scale_factor(sensor_scale.unwrap_or(9))
                .unwrap_or(1.0);
        let precision_factor = crate::collect::resource::transform::entity_precision_factor(
            sensor_precision.unwrap_or(0),
        );
        let sensor_type = value_as_i32(type_map.get(&key));
        by_key.insert(
            key,
            SensorRecord {
                ent_index: i32::try_from(key).unwrap_or(0),
                sensor_type,
                sensor_scale,
                sensor_precision,
                sensor_value: value_map
                    .get(&key)
                    .and_then(|v| {
                        v.as_i32()
                            .map(f64::from)
                            .or_else(|| v.as_u64().map(|u| u as f64))
                    })
                    .map(|raw| raw * scale_factor * precision_factor),
                sensor_status: value_as_i32(status_map.get(&key)),
                name: str_value(name_map, key),
                sensor_unit: sensor_unit(sensor_type).map(str::to_string),
            },
        );
    }

    let mut sensors: Vec<SensorRecord> = by_key.into_values().collect();
    // 输出按实体索引排序，保证台账确定性
    sensors.sort_by_key(|s| s.ent_index);
    debug!("获取传感器完成: {} 条记录", sensors.len());
    sensors
}

/// walk entPhySensorTable 单列，返回 `entPhysicalIndex → 值` 映射
///（RFC 3433：单弧索引，实例尾弧即实体索引）。
async fn walk_sensor_columns(client: &Client, col: u32) -> HashMap<u32, async_snmp::Value> {
    // RFC 3433 entPhySensorEntry：Type(1)/Scale(2)/Precision(3)/Value(4)/
    // OperStatus(5)；列 OID 与资源侧共用 `core::oids`，避免两套实现漂移
    if !(1..=5).contains(&col) {
        tracing::debug!("未知传感器列号 {col}，跳过");
        return HashMap::new();
    }
    walk_index_value_map(
        client,
        crate::core::oids::ent_phy_sensor_column(col),
        "log.device.snmp.sensor_walk_failed",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ent_class_name_映射已知与未知类别() {
        assert_eq!(ent_class_name(Some(3)).as_deref(), Some("chassis"));
        assert_eq!(ent_class_name(Some(4)).as_deref(), Some("backplane"));
        assert_eq!(ent_class_name(Some(6)).as_deref(), Some("powerSupply"));
        assert_eq!(ent_class_name(Some(8)).as_deref(), Some("sensor"));
        assert_eq!(ent_class_name(Some(10)).as_deref(), Some("port"));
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

    fn test_snmp_params() -> SnmpParams {
        SnmpParams {
            ip: "192.0.2.10".to_string(),
            port: 161,
            version: "v2c".to_string(),
            community: None,
            username: None,
            auth_proto: None,
            auth_pass: None,
            priv_proto: None,
            priv_pass: None,
            timeout_secs: 1,
            retries: 0,
        }
    }

    #[test]
    fn entity_name_cache_按_device_id_隔离_即使_ip_port_相同() {
        let params = test_snmp_params();
        let device_a = Uuid::new_v4();
        let device_b = Uuid::new_v4();
        let mut names_a = HashMap::new();
        names_a.insert(1u32, Value::OctetString(b"device-a".to_vec().into()));
        let mut names_b = HashMap::new();
        names_b.insert(1u32, Value::OctetString(b"device-b".to_vec().into()));

        cache_entity_names(&params, device_a, names_a);
        cache_entity_names(&params, device_b, names_b);

        let cached_a = take_cached_entity_names(&params, device_a)
            .unwrap_or_else(|| panic!("设备 A 的名称缓存应存在"));
        let cached_b = take_cached_entity_names(&params, device_b)
            .unwrap_or_else(|| panic!("设备 B 的名称缓存应存在"));
        assert_eq!(str_value(&cached_a, 1).as_deref(), Some("device-a"));
        assert_eq!(str_value(&cached_b, 1).as_deref(), Some("device-b"));
    }
}
