//! EtherLike-MIB 链路质量采集（dot3StatsTable，修复方案 §9/F2）。
//!
//! 供趋势轮询路径（snmp_poll）在既有会话上追加 walk：设备不支持
//! EtherLike-MIB 时 walk 失败返回空集，整组跳过（不记失败）。
//! 差值计算不在本模块：落库侧比对上一轮快照行，统一走
//! [`crate::core::counter::counter_delta`]（禁止另立回绕/清零口径）。

use std::collections::HashMap;

use async_snmp::Client;

use crate::collect::walk::walk_varbinds;
use foims_models::EtherlikeSample;

/// dot3StatsTable 列号（RFC 3635）：本模块采集的列
const COL_ALIGNMENT: u32 = 2;
const COL_FCS: u32 = 3;
const COL_SINGLE_COLLISION: u32 = 4;
const COL_MULTIPLE_COLLISION: u32 = 5;
const COL_LATE_COLLISION: u32 = 8;
const COL_EXCESSIVE_COLLISION: u32 = 9;
const COL_CARRIER_SENSE: u32 = 11;
const COL_FRAME_TOO_LONG: u32 = 13;
const COL_INTERNAL_MAC_RX: u32 = 16;
const COL_SYMBOL: u32 = 18;
const COL_DUPLEX: u32 = 19;

/// dot3StatsDuplexStatus 枚举文本（1 unknown / 2 half / 3 full）
fn duplex_text(code: u32) -> &'static str {
    match code {
        2 => "half",
        3 => "full",
        _ => "unknown",
    }
}

/// walk dot3StatsTable 并按 ifIndex 聚合为样本行。
///
/// walk 失败（设备不支持 EtherLike-MIB）返回空集，整组跳过；
/// 单列缺失按 0 计（计数器语义：未提供 = 无计数上报，落库列非空约束
/// 以 0 兜底，双工缺失为 NULL）。
pub async fn read_etherlike_samples(client: &Client) -> Vec<EtherlikeSample> {
    let table_oid = crate::core::oids::dot3_stats_table();
    let varbinds = match walk_varbinds(client, &table_oid).await {
        Ok(vbs) => vbs,
        Err(e) => {
            tracing::info!(
                "EtherLike dot3StatsTable 不可用，本轮链路质量整组跳过: {}",
                e.log_detail()
            );
            return Vec::new();
        }
    };

    // 行暂存：ifIndex → (错误类 6 列, 冲突类 4 列, 双工)
    struct Row {
        errors: [Option<u64>; 6],
        collisions: [Option<u64>; 4],
        duplex: Option<u32>,
    }
    let mut rows: HashMap<i32, Row> = HashMap::new();
    let base_len = table_oid.len();
    for vb in &varbinds {
        let arcs = vb.oid.arcs();
        if arcs.len() != base_len + 2 {
            continue;
        }
        let col = arcs[arcs.len() - 2];
        let Ok(if_index) = i32::try_from(arcs[arcs.len() - 1]) else {
            continue;
        };
        if col == COL_DUPLEX {
            let row = rows.entry(if_index).or_insert(Row {
                errors: [None; 6],
                collisions: [None; 4],
                duplex: None,
            });
            row.duplex = vb.value.as_u32();
            continue;
        }
        let slot = match col {
            COL_ALIGNMENT => Some(0),
            COL_FCS => Some(1),
            COL_CARRIER_SENSE => Some(2),
            COL_FRAME_TOO_LONG => Some(3),
            COL_INTERNAL_MAC_RX => Some(4),
            COL_SYMBOL => Some(5),
            COL_SINGLE_COLLISION => Some(6),
            COL_MULTIPLE_COLLISION => Some(7),
            COL_LATE_COLLISION => Some(8),
            COL_EXCESSIVE_COLLISION => Some(9),
            _ => None,
        };
        if let Some(slot) = slot
            && let Some(v) = vb.value.as_u64()
        {
            let row = rows.entry(if_index).or_insert(Row {
                errors: [None; 6],
                collisions: [None; 4],
                duplex: None,
            });
            if slot < 6 {
                row.errors[slot] = Some(v);
            } else {
                row.collisions[slot - 6] = Some(v);
            }
        }
    }

    // 全部计数与双工均缺失的行视为异常实例，不上报
    rows.into_iter()
        .filter(|(_, row)| row.duplex.is_some() || row.errors.iter().any(Option::is_some))
        .map(|(if_index, row)| EtherlikeSample {
            if_index,
            duplex_raw: row.duplex,
            errors: row.errors.map(|v| v.unwrap_or(0)),
            collisions: row.collisions.map(|v| v.unwrap_or(0)),
        })
        .collect()
}

/// 双工原始值 → 文本（供落库侧复用，避免第二套枚举口径）。
pub fn duplex_status_text(code: Option<u32>) -> Option<String> {
    code.map(|c| duplex_text(c).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 双工文本() {
        assert_eq!(duplex_text(2), "half");
        assert_eq!(duplex_text(3), "full");
        assert_eq!(duplex_text(1), "unknown");
        assert_eq!(duplex_text(9), "unknown");
        assert_eq!(duplex_status_text(None), None);
        assert_eq!(duplex_status_text(Some(3)), Some("full".to_string()));
    }
}
