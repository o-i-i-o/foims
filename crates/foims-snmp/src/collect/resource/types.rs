//! 资源族读数与行索引类型。

use crate::vendor::model::SensorKind;

/// 表行完整索引弧；复合索引保留全部后缀。
pub(crate) type RowIndex = Vec<u32>;

/// CPU 读数。
#[derive(Debug, Clone)]
pub struct CpuReading {
    pub index: String,
    pub usage_pct: f64,
}

/// 内存/存储读数（字节口径）。
#[derive(Debug, Clone, Default)]
pub struct MemReading {
    pub index: String,
    pub name: Option<String>,
    pub used: Option<u64>,
    pub free: Option<u64>,
    pub total: Option<u64>,
    pub usage_percent: Option<f64>,
}

/// 温度读数（摄氏度）。
#[derive(Debug, Clone)]
pub struct TempReading {
    pub index: String,
    pub name: Option<String>,
    pub celsius: f64,
}

/// 传感器读数。
#[derive(Debug, Clone)]
pub struct SensorReading {
    pub index: String,
    pub kind: SensorKind,
    pub name: Option<String>,
    pub value: f64,
    pub unit: &'static str,
}
