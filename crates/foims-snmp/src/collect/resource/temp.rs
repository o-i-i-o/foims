//! 温度族执行器：值列（divisor/multiplier/
//! unit 换算）与 ENTITY-SENSOR-MIB 标准表（内建吸收）。

use crate::vendor::model;
use async_snmp::Value;

use super::{CandidateFailure, ExecArgs, ExecOutput, RowMeta, numeric, transform};
use model::{CandidateKind, Column};

pub(crate) async fn exec<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::TempReading> {
    match &args.candidate.kind {
        CandidateKind::Columns(col) => exec_column(args, col).await,
        CandidateKind::EntitySensors => {
            // 趋势编排先读全类型 sensors：直接复用其同轮结果，不再重复 walk
            // ENTITY-SENSOR 六列。样本取出即失效，不跨采集轮复用。
            let (sensors, rows) = if let Some(sample) = args.cache.take_entity_sensors() {
                let sensors: Vec<_> = sample
                    .readings
                    .iter()
                    .filter(|s| s.kind == model::SensorKind::Temperature)
                    .cloned()
                    .collect();
                if sensors.is_empty() {
                    return Err(CandidateFailure::Empty);
                }
                // 温度族缓存只保留温度行，避免后续定向 GET 其他传感器。
                let rows = sample
                    .rows
                    .iter()
                    .filter(|(_, meta)| {
                        matches!(
                            meta,
                            RowMeta::Sensor {
                                kind: model::SensorKind::Temperature,
                                ..
                            }
                        )
                    })
                    .map(|(index, meta)| (index.clone(), meta.clone()))
                    .collect();
                (sensors, Some(rows))
            } else {
                super::sensors::exec_entity_sensors(args, Some(model::SensorKind::Temperature))
                    .await?
            };
            // 传感器行 → 温度行（entity_sensors 的 temperature 行即温度读数）
            let temps = sensors
                .into_iter()
                .map(|s| super::TempReading {
                    index: s.index,
                    name: s.name,
                    celsius: s.value,
                })
                .collect();
            Ok((temps, rows))
        }
        _ => Err(CandidateFailure::Unsupported),
    }
}

/// 值列候选：raw × multiplier / divisor → 单位 → 摄氏度。有效区间以
/// [`transform::to_celsius`] 为准（物理下限 -273.15 至设备上报上限 200℃）。
async fn exec_column<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    col: &Column,
) -> ExecOutput<super::TempReading> {
    let to_c = |index: super::RowIndex, value: Value| -> Option<super::TempReading> {
        let raw = numeric(&value)?;
        let celsius = transform::to_celsius(raw, col.unit, col.divisor, col.multiplier)?;
        Some(super::TempReading {
            index: super::row_index_text(&index),
            name: None,
            celsius,
        })
    };
    super::exec_value_column(args, col, to_c).await
}
