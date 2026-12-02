//! 温度族执行器（docs/SNMP模块重构方案.md §5.6）：值列（divisor/multiplier/
//! unit 换算）与 ENTITY-SENSOR-MIB 标准表（内建吸收）。

use crate::vendor::model;
use async_snmp::Value;

use super::{CandidateFailure, ExecArgs, ExecOutput, numeric, transform};
use model::{CandidateKind, Column};

pub(super) async fn exec<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::TempReading> {
    match &args.candidate.kind {
        CandidateKind::Columns(col) => exec_column(args, col).await,
        CandidateKind::EntitySensors => {
            let readings =
                super::sensors::exec_entity_sensors(args, Some(model::SensorKind::Temperature))
                    .await?;
            // 传感器行 → 温度行（entity_sensors 的 temperature 行即温度读数）
            let temps = readings
                .0
                .into_iter()
                .map(|s| super::TempReading {
                    index: s.index,
                    name: s.name,
                    celsius: s.value,
                })
                .collect();
            Ok((temps, readings.1))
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
    let to_c = |index: u32, value: Value| -> Option<super::TempReading> {
        let raw = numeric(&value)?;
        let celsius = transform::to_celsius(raw, col.unit, col.divisor, col.multiplier)?;
        Some(super::TempReading {
            index: index.to_string(),
            name: None,
            celsius,
        })
    };
    super::exec_value_column(args, col, to_c).await
}
