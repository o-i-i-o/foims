//! 传感器族执行器：ENTITY-SENSOR-MIB 标准表（内建吸收）与值列候选。

use crate::vendor::model;

use std::collections::BTreeMap;

use async_snmp::{Oid, Value};

use super::{
    CandidateFailure, EntitySensorSample, ExecArgs, ExecOutput, RowIndex, RowMeta, SelectionRows,
    get_rows, numeric, row_index_text, transform, varbind_text, walk_indexed_column,
    walk_indexed_column_checked,
};
use model::{CandidateKind, Column, SensorKind};

/// entPhySensorTable 列号（RFC 3433）：Type(1)/Scale(2)/Precision(3)/
/// Value(4)/OperStatus(5)。列 OID 构造与拓扑侧共用 `core::oids`。
const COL_TYPE: u32 = 1;
const COL_SCALE: u32 = 2;
const COL_PRECISION: u32 = 3;
const COL_VALUE: u32 = 4;
const COL_STATUS: u32 = 5;

fn col_oid(col: u32) -> Oid {
    crate::core::oids::ent_phy_sensor_column(col)
}

fn physical_name_oid() -> Oid {
    crate::core::oids::ent_physical_name()
}

/// 按实体索引取 entPhysicalName 文本（缺失/不可读返回 None）。
fn sensor_name(names: &BTreeMap<RowIndex, Value>, index: &[u32]) -> Option<String> {
    let value = names.get(index)?;
    varbind_text(value)
}

/// entPhySensorType 枚举（RFC 3433 / IANA-ENTITY-MIB）→ 传感器类型映射：
/// voltsAC(3)/voltsDC(4) → 电压，amperes(5) → 电流，watts(6) → 功率，
/// hertz(7) → 频率，celsius(8) → 温度，percentRH(9) → 百分比，rpm(10) → 风扇。
fn sensor_kind_of(type_value: i32) -> Option<SensorKind> {
    Some(match type_value {
        3 | 4 => SensorKind::Voltage, // voltsAC / voltsDC
        5 => SensorKind::Current,     // amperes
        6 => SensorKind::Power,       // watts
        7 => SensorKind::Frequency,   // hertz
        8 => SensorKind::Temperature, // celsius
        9 => SensorKind::Percent,     // percentRelativeHumidity
        10 => SensorKind::Fan,        // rpm
        _ => return None,
    })
}

pub(super) async fn exec<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::SensorReading> {
    match &args.candidate.kind {
        CandidateKind::EntitySensors => {
            let filter = args.candidate.sensor;
            exec_entity_sensors(args, filter).await
        }
        CandidateKind::Columns(col) => exec_column(args, col).await,
        _ => Err(CandidateFailure::Unsupported),
    }
}

/// ENTITY-SENSOR 标准表：walk Type/Scale/Precision/Value/Status 五列，
/// Status=ok(1) 行换算 `raw × 10^scale × 10^(-precision)`（仅正 precision
/// 表示小数位数；0/负值不改变读数）。
/// `filter` 为 Some 时只保留该类型（温度族复用）；None = 全类型。
pub(super) async fn exec_entity_sensors<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    filter: Option<SensorKind>,
) -> ExecOutput<super::SensorReading> {
    // 定向采样：缓存行（scale/precision 元数据）→ GET value
    if let Some(selection) = args.selection {
        let value_oid = col_oid(COL_VALUE);
        let values = get_rows(
            args.reader,
            &[(&value_oid, true)],
            selection.rows.keys().cloned(),
        )
        .await?;
        // 行名已在发现期缓存，定向采样不再重走 entPhysicalName 全表
        let mut readings = Vec::new();
        for ((_, index), value) in values {
            let Some(RowMeta::Sensor {
                kind,
                scale,
                precision,
                name,
            }) = selection.rows.get(&index)
            else {
                continue;
            };
            // 定向采样同样应用类型过滤（缓存已按 kind 标记）
            if let Some(filter) = filter
                && *kind != filter
            {
                continue;
            }
            if let Some(reading) =
                sensor_reading(&index, name.clone(), *kind, &value, *scale, *precision)
            {
                readings.push(reading);
            }
        }
        if readings.is_empty() {
            return Err(CandidateFailure::Empty);
        }
        return Ok((readings, None));
    }

    // 主列（Type 决定行集合、Value 决定读数）用校验版：采集失败应中止
    // 该族而非被当成空表/无效值静默降级；标定列与名称列属辅助列，缺失
    // 只降级对应行
    let types = walk_indexed_column_checked(args.reader, &col_oid(COL_TYPE)).await?;
    if types.is_empty() {
        return Err(CandidateFailure::Empty);
    }
    let scales = walk_indexed_column(args.reader, &col_oid(COL_SCALE)).await;
    let precisions = walk_indexed_column(args.reader, &col_oid(COL_PRECISION)).await;
    let values = walk_indexed_column_checked(args.reader, &col_oid(COL_VALUE)).await?;
    let statuses = walk_indexed_column(args.reader, &col_oid(COL_STATUS)).await;
    // 名称：entPhysicalName 与传感器同 entPhysicalIndex 索引
    let names = walk_indexed_column(args.reader, &physical_name_oid()).await;

    let mut cached = SelectionRows::new();
    let mut readings = Vec::new();
    for (index, type_value) in types {
        // 类型过滤 + 状态过滤（ok=1）
        let Some(kind_value) = type_value.as_i32() else {
            continue;
        };
        let Some(kind) = sensor_kind_of(kind_value) else {
            continue;
        };
        if let Some(filter) = filter
            && kind != filter
        {
            continue;
        }
        // OperStatus 列整体缺失（部分设备不实现）时不做状态过滤，避免
        // 整个候选被误判为空；列存在但非 ok(1) 才剔除该行
        if let Some(status) = statuses.get(&index).and_then(|v| v.as_i32())
            && status != 1
        {
            continue;
        }
        let Some(value) = values.get(&index) else {
            continue;
        };
        let scale = match scales.get(&index).and_then(|v| v.as_i32()) {
            Some(scale) => scale,
            None => {
                tracing::debug!(
                    "ENTITY-SENSOR 行 {} 缺 entPhySensorScale，按 units(9) 处理",
                    row_index_text(&index)
                );
                9
            }
        };
        let precision = precisions.get(&index).and_then(|v| v.as_i32()).unwrap_or(0);
        // 行名一次性取出：既用于本轮读数，也缓存供后续定向采样复用
        let name = sensor_name(&names, &index);
        cached.insert(
            index.clone(),
            RowMeta::Sensor {
                kind,
                scale,
                precision,
                name: name.clone(),
            },
        );
        if let Some(reading) = sensor_reading(&index, name, kind, value, scale, precision) {
            readings.push(reading);
        }
    }
    if readings.is_empty() {
        return Err(CandidateFailure::Invalid);
    }
    // 全类型 sensors 成功后保留同轮原始选择结果；随后 temp 族可直接筛选
    // 温度行，避免 Type/Scale/Precision/Value/Status/Name 六列再走一遍。
    if filter.is_none() {
        args.cache
            .set_entity_sensors(std::sync::Arc::new(EntitySensorSample {
                readings: readings.clone(),
                rows: cached.clone(),
            }));
    }
    Ok((readings, Some(cached)))
}

/// 换算单行：`raw × 10^scale / 10^precision`；状态类保持原值。
fn sensor_reading(
    index: &[u32],
    name: Option<String>,
    kind: SensorKind,
    value: &Value,
    scale: i32,
    precision: i32,
) -> Option<super::SensorReading> {
    let raw = numeric(value)?;
    let scale = match transform::entity_scale_factor(scale) {
        Some(factor) => factor,
        None => {
            tracing::debug!(
                "ENTITY-SENSOR 行 {} 的 scale={scale} 超出范围，按 units 处理",
                row_index_text(index)
            );
            1.0
        }
    };
    let precision = transform::entity_precision_factor(precision);
    let value = raw * scale * precision;
    let value = if kind == SensorKind::Temperature {
        transform::to_celsius(value, None, 1, 1)?
    } else if kind == SensorKind::Status {
        // 状态类不换算，走 states 映射在调用方
        raw
    } else {
        transform::sensor_value(value, None)?
    };
    Some(super::SensorReading {
        index: row_index_text(index),
        kind,
        name,
        value,
        unit: kind.default_unit(),
    })
}

/// 值列传感器候选：sensor 类型标记 + 单位换算 + 状态映射。
async fn exec_column<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    col: &Column,
) -> ExecOutput<super::SensorReading> {
    let Some(kind) = args.candidate.sensor else {
        return Err(CandidateFailure::Unsupported);
    };
    let to_reading = |index: RowIndex, value: Value| -> Option<super::SensorReading> {
        let unit = col.display_unit(kind);
        if kind == SensorKind::Status {
            // 状态类：states 数值映射（未命中回退原值十进制）
            let raw = numeric(&value)?;
            let text = match value {
                Value::OctetString(_) => varbind_text(&value)?,
                _ => transform::map_state(&args.candidate.states, raw as i64),
            };
            let value = text.parse::<f64>().ok()?;
            return Some(super::SensorReading {
                index: row_index_text(&index),
                kind,
                name: None,
                value,
                unit,
            });
        }
        let raw = numeric(&value)?;
        let value =
            transform::sensor_value(raw * col.multiplier as f64 / col.divisor as f64, col.unit)?;
        Some(super::SensorReading {
            index: row_index_text(&index),
            kind,
            name: None,
            value,
            unit,
        })
    };

    super::exec_value_column(args, col, to_reading).await
}

#[cfg(test)]
mod tests {
    use super::super::{CpuSeeding, IndexCache, child_oid};
    use super::*;
    use crate::core::SnmpGetError;
    use crate::vendor::identify;
    use async_snmp::{Oid, VarBind};
    use std::sync::Mutex;

    struct FanReader {
        rows: Vec<VarBind>,
        gets: Mutex<Vec<Vec<Oid>>>,
    }

    impl FanReader {
        fn new(rows: Vec<VarBind>) -> Self {
            Self {
                rows,
                gets: Mutex::new(Vec::new()),
            }
        }
    }

    impl crate::core::SnmpReader for FanReader {
        async fn get_many(&self, oids: &[Oid]) -> Result<Vec<VarBind>, String> {
            self.gets
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(oids.to_vec());
            oids.iter()
                .map(|oid| {
                    self.rows
                        .iter()
                        .find(|vb| &vb.oid == oid)
                        .cloned()
                        .ok_or_else(|| "noSuchName".to_string())
                })
                .collect()
        }

        async fn get_many_classified(&self, oids: &[Oid]) -> Result<Vec<VarBind>, SnmpGetError> {
            self.get_many(oids).await.map_err(SnmpGetError::Protocol)
        }

        async fn walk(&self, base: &Oid) -> Result<Vec<VarBind>, String> {
            Ok(self
                .rows
                .iter()
                .filter(|vb| vb.oid.starts_with(base))
                .cloned()
                .collect())
        }
    }

    #[tokio::test]
    async fn 华为风扇_复合索引发现与定向采样均保留完整后缀() {
        let speed = Oid::parse("1.3.6.1.4.1.56813.5.25.31.1.1.10.1.5").unwrap();
        let mut rows: Vec<VarBind> = [30u32, 31]
            .into_iter()
            .map(|slot| {
                let oid = child_oid(&speed, &[slot, 1]);
                VarBind::new(oid, Value::Integer(51))
            })
            .collect();
        // 同一设备另有 ENTITY-SENSOR 电压和重复风扇行；风扇专用候选不能
        // 遮蔽电压，通用候选中的 fan 也不得重复追加。
        for (index, sensor_type, value) in [(7u32, 3, 12), (8, 10, 4200)] {
            for (column, snmp_value) in [
                (COL_TYPE, Value::Integer(sensor_type)),
                (COL_VALUE, Value::Gauge32(value)),
            ] {
                let oid = child_oid(&col_oid(column), &[index]);
                rows.push(VarBind::new(oid, snmp_value));
            }
        }
        let reader = FanReader::new(rows);
        let identity = identify(
            Some(&Oid::parse("1.3.6.1.4.1.56813.2.23.853").unwrap()),
            Some("FutureMatrix Versatile Routing Platform"),
            None,
        )
        .unwrap();
        assert_eq!(identity.profile.id, "futurematrix");
        let planned = identity.plan.family(crate::vendor::model::Family::Sensors);
        assert_eq!(planned.candidates.len(), 3, "厂商 fan + ENTITY + LM");
        assert!(identity.caps.entity_sensors);
        let types = walk_indexed_column_checked(&reader, &col_oid(COL_TYPE))
            .await
            .unwrap();
        assert_eq!(types.len(), 2);
        let values = walk_indexed_column_checked(&reader, &col_oid(COL_VALUE))
            .await
            .unwrap();
        assert_eq!(values.len(), 2);
        let cache = IndexCache::new();
        let resources = super::super::ResourceReader::new(
            &reader,
            identity.plan,
            identity.caps,
            None,
            CpuSeeding::SkipWithoutPrevious,
            &cache,
        );

        let first = resources.sensors().await;
        assert_eq!(first.len(), 3, "两个风扇 + 一个电压: {first:?}");
        assert_eq!(first[0].index, "30.1");
        assert_eq!(first[0].value, 51.0);
        assert_eq!(first[0].unit, "%");
        assert!(first.iter().any(|row| row.kind == SensorKind::Voltage));

        let second = resources.sensors().await;
        assert_eq!(second.len(), 3, "第二轮应分别走候选缓存定向 GET");
        let gets = reader.gets.lock().unwrap_or_else(|err| err.into_inner());
        assert!(
            gets.iter()
                .flatten()
                .any(|oid| { oid.to_string().ends_with(".10.1.5.30.1") }),
            "第二轮 GET 必须带槽位和风扇序号两段索引，实际: {gets:?}"
        );
    }

    /// ENTITY-SENSOR 表基必须是 RFC 3433 `99.1.1.1`：
    /// Type 列完整 OID = 1.3.6.1.2.1.99.1.1.1.1。
    #[test]
    fn 传感器表基oid_rfc3433() {
        assert_eq!(col_oid(COL_TYPE).to_string(), "1.3.6.1.2.1.99.1.1.1.1");
        assert_eq!(col_oid(COL_VALUE).to_string(), "1.3.6.1.2.1.99.1.1.1.4");
        assert_eq!(physical_name_oid().to_string(), "1.3.6.1.2.1.47.1.1.1.1.7");
    }
}
