//! 各资源族执行器共享的失败分类、输出与入参协议。

use async_snmp::{Value, VarBind};

use super::cache::{FamilySelection, IndexCache, SelectionRows};
use super::cpu;
use crate::core::SnmpReader;
use crate::vendor::model::Candidate;

// 执行器公共协议

/// 候选失败分类。
#[derive(Debug, PartialEq)]
pub(crate) enum CandidateFailure {
    /// walk 无数据 / 候选行全空
    Empty,
    /// 数值全部无效（变换后过滤掉）
    Invalid,
    /// OID 无响应（设备不支持该 MIB）
    Unsupported,
    /// 超时/网络/协议错误——中止该族
    Error(String),
}

/// 执行器输出：读数 + 可选行缓存元数据。FamilySelection（含候选下标）
/// 由驱动层组装。
pub(crate) type ExecOutput<T> = Result<(Vec<T>, Option<SelectionRows>), CandidateFailure>;

/// 执行器入参：reader + 候选 + 缓存选择（None = 发现模式，Some = 定向采样）。
pub(crate) struct ExecArgs<'r, 'c, R: SnmpReader> {
    pub reader: &'r R,
    pub candidate: &'c Candidate,
    /// Some → 按缓存行定向 GET；None → 全量发现
    pub selection: Option<&'c FamilySelection>,
    /// 上一轮 UCD 计数器（counters 候选用）
    pub prev_cpu: Option<&'r cpu::CpuCounters>,
    /// 缓存句柄（counters 候选写回新计数器）
    pub cache: &'r IndexCache,
}

/// 响应值过滤：异常值（noSuchObject/noSuchInstance 等）视为无数据。
pub(crate) fn varbind_value(vb: &VarBind) -> Option<Value> {
    (!vb.value.is_exception()).then(|| vb.value.clone())
}

/// 响应值文本（探测比对 / 行名 / 状态映射用）。
pub(crate) fn varbind_text(value: &Value) -> Option<String> {
    match value {
        Value::OctetString(s) => Some(String::from_utf8_lossy(s).trim().to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Counter32(v) | Value::Gauge32(v) | Value::UInteger32(v) | Value::TimeTicks(v) => {
            Some(v.to_string())
        }
        Value::Counter64(v) => Some(v.to_string()),
        Value::ObjectIdentifier(o) => Some(o.to_string()),
        Value::IpAddress(v) => Some(v.iter().map(u8::to_string).collect::<Vec<_>>().join(".")),
        _ => None,
    }
}

/// 数值提取：有符号（温度可能为负）优先，其次无符号计数。
pub(crate) fn numeric(value: &Value) -> Option<f64> {
    value
        .as_i32()
        .map(f64::from)
        .or_else(|| value.as_u64().map(|v| v as f64))
}

/// 无符号提取（计数器/总量列）。
pub(crate) fn numeric_u64(value: &Value) -> Option<u64> {
    value.as_u64()
}
