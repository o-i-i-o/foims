//! 流量采集原语（docs/SNMP模块重构方案.md §7：collect/metrics.rs 拆解，
//! 流量部分平移至此）。
//!
//! - 计数器差值速率纯函数 [`iface_rate_bps`]：32/64 位计数器分道回绕校正
//!   + 链路速率合理性校验，实时路径（live/collector.rs）与趋势路径共用；
//! - [`walk_all`]：统一 walk 原语的增强表容错包装（失败返回空集并降级）；
//! - [`collect_nets`]：ifTable + ifXTable 差值编排（趋势路径专用，
//!   上一轮状态由调用方从 raw_metrics._snmp_state 注入；ifTable 失败时
//!   保留上一轮基线与时间戳）。
//!
//! 本模块不持有跨轮状态：差值状态 [`crate::collect::metrics::SnmpState`]
//! 留在趋势编排层，依赖方向保持 metrics → traffic 单向。

use std::collections::BTreeMap;

use async_snmp::value::Value as SnmpValue;
use async_snmp::{Client, oid, transport::UdpHandle};

use crate::collect::resource::cpu::delta32;

/// 流量速率合理性兜底上限（bit/s）：ifSpeed 未知/过低（虚拟口）时的
/// 校验基准，对应 100 Gbps
const DEFAULT_SPEED_CAP_BPS: u64 = 100_000_000_000;
/// ifSpeed 视为"已知"的下限（bit/s）：低于该值（如虚拟口 10 bit/s）不参与
/// 速率合理性校验，避免把正常速率误杀
const MIN_KNOWN_SPEED_BPS: u64 = 1_000_000;
/// 速率计算所需的最小轮询间隔（秒）：间隔过短时差值抖动过大，不出速率
/// （状态仍更新）
const MIN_RATE_ELAPSED_SECS: i64 = 30;
/// ifType 24 = softwareLoopback（RFC 2863，环回口不参与流量与状态统计）。
const IF_TYPE_SOFTWARE_LOOPBACK: u64 = 24;
/// 网卡上报条数上限：按接口名排序后截断，防异常设备返回巨量虚拟接口
/// （48/96 口交换机需完整覆盖，取 128 兼顾保护与常见端口规模）
const MAX_TREND_IFACES: usize = 128;
/// 单网卡收发字节与错误/丢弃计数器快照（差值算速率与本轮错误增量）
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IfaceCounters {
    pub in_octets: u64,
    pub out_octets: u64,
    /// 入向错误计数（Counter32）
    pub in_errors: Option<u64>,
    pub out_errors: Option<u64>,
    pub in_discards: Option<u64>,
    pub out_discards: Option<u64>,
}

/// 单网卡速率结果（bit/s；差值不可得时为 None，与 agent 上报口径一致）
#[derive(Debug, Clone, Default)]
pub struct NetRate {
    pub iface: String,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
    /// ifOperStatus 文本（up/down/…）
    pub status: Option<String>,
    /// ifAdminStatus 文本（up/down/…）
    pub admin_status: Option<String>,
    /// 链路速率（Mbps，ifSpeed/1e6 归一，未知为 None）
    pub speed_mbps: Option<u64>,
    /// 本轮入向错误增量（Counter32 回绕校正；首轮/无增量为 None）
    pub err_in_delta: Option<u64>,
    pub err_out_delta: Option<u64>,
    pub disc_in_delta: Option<u64>,
    pub disc_out_delta: Option<u64>,
}

// 采集入口

/// 流量：bulk walk ifTable + ifXTable 按行索引合并 → 过滤 up 且非环回 →
/// 按接口名排序截断 → 与上一轮差值算速率与错误增量。HC 64 位计数器优先，回落 32 位。
///
/// 同时为全部非环回命名接口记录 ifOperStatus/ifAdminStatus（含 down），
/// 供上层链路翻动检测（`metrics::detect_link_flips`）比对上一轮状态。
///
/// `prev_ts`/`prev_ifaces` 为上一轮状态切片（首轮传 None/空表）。
pub(crate) async fn collect_nets(
    client: &Client<UdpHandle>,
    prev_ts: Option<i64>,
    prev_ifaces: &BTreeMap<String, IfaceCounters>,
    prev_status: &BTreeMap<String, i32>,
    prev_admin: &BTreeMap<String, i32>,
    now_unix: i64,
) -> (
    Vec<NetRate>,
    BTreeMap<String, IfaceCounters>,
    BTreeMap<String, i32>,
    BTreeMap<String, i32>,
    i64,
) {
    // ifTable（base 1.3.6.1.2.1.2.2.1 共 9 分量；col2 descr / col3 type /
    // col5 speed / col7 admin / col8 oper / col10 ifInOctets / col16 ifOutOctets，
    // 错误/丢弃：col13 ifInDiscards / col14 ifInErrors / col19 ifOutDiscards /
    // col20 ifOutErrors）
    let mut descrs: BTreeMap<u32, String> = BTreeMap::new();
    let mut types: BTreeMap<u32, u64> = BTreeMap::new();
    let mut speeds: BTreeMap<u32, u64> = BTreeMap::new();
    let mut admins: BTreeMap<u32, u64> = BTreeMap::new();
    let mut opers: BTreeMap<u32, u64> = BTreeMap::new();
    let mut in32: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out32: BTreeMap<u32, u64> = BTreeMap::new();
    // 错误/丢弃计数器（与 octets 同回落 32 位表）
    let mut in_err: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_err: BTreeMap<u32, u64> = BTreeMap::new();
    let mut in_disc: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_disc: BTreeMap<u32, u64> = BTreeMap::new();
    // ifTable / ifXTable 两次全表 walk 互不依赖：并发下发
    // ifTable 是状态与 32 位计数器的必需来源，失败必须与“设备确实无接口”
    // 区分；ifXTable 仅提供 HC/高速率增强，失败可退回 ifTable。
    let (if_table_result, ifx_table_result) = tokio::join!(
        walk_required(client, oid!(1, 3, 6, 1, 2, 1, 2, 2, 1)),
        walk_all(client, oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1)),
    );
    let if_table = match if_table_result {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                error = error.log_detail(),
                "SNMP ifTable 采集失败，保留上一轮接口状态与计数器基线"
            );
            return (
                Vec::new(),
                prev_ifaces.clone(),
                prev_status.clone(),
                prev_admin.clone(),
                prev_ts.unwrap_or(now_unix),
            );
        }
    };
    let ifx_table = ifx_table_result;
    for vb in &if_table {
        let Some((col, idx)) = table_parts(&vb.oid, 9) else {
            continue;
        };
        match col {
            2 => str_map(&vb.value, &mut descrs, idx),
            3 => num_map(&vb.value, &mut types, idx),
            5 => num_map(&vb.value, &mut speeds, idx),
            7 => num_map(&vb.value, &mut admins, idx),
            8 => num_map(&vb.value, &mut opers, idx),
            10 => num_map(&vb.value, &mut in32, idx),
            13 => num_map(&vb.value, &mut in_disc, idx),
            14 => num_map(&vb.value, &mut in_err, idx),
            16 => num_map(&vb.value, &mut out32, idx),
            19 => num_map(&vb.value, &mut out_disc, idx),
            20 => num_map(&vb.value, &mut out_err, idx),
            _ => {}
        }
    }
    // ifXTable（base 1.3.6.1.2.1.31.1.1.1 共 10 分量；col1 ifName /
    // col6 ifHCInOctets / col10 ifHCOutOctets / col15 ifHighSpeed）
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    let mut hc_in: BTreeMap<u32, u64> = BTreeMap::new();
    let mut hc_out: BTreeMap<u32, u64> = BTreeMap::new();
    let mut hc_speeds: BTreeMap<u32, u64> = BTreeMap::new();
    for vb in &ifx_table {
        let Some((col, idx)) = table_parts(&vb.oid, 10) else {
            continue;
        };
        match col {
            1 => str_map(&vb.value, &mut names, idx),
            6 => num_map(&vb.value, &mut hc_in, idx),
            10 => num_map(&vb.value, &mut hc_out, idx),
            15 => num_map(&vb.value, &mut hc_speeds, idx),
            _ => {}
        }
    }

    // 命名解析：ifName 优先、回落 ifDescr；非环回（type 24）且有 oper 的
    // 全部接口计入状态图（含 down），供链路翻动检测
    let name_of = |idx: &u32| -> Option<String> {
        names
            .get(idx)
            .or_else(|| descrs.get(idx))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let mut if_status: BTreeMap<String, i32> = BTreeMap::new();
    let mut if_admin: BTreeMap<String, i32> = BTreeMap::new();
    for idx in opers.keys() {
        if types.get(idx) == Some(&IF_TYPE_SOFTWARE_LOOPBACK) {
            continue;
        }
        let Some(name) = name_of(idx) else {
            continue;
        };
        if let Some(op) = opers.get(idx) {
            if_status.insert(name.clone(), *op as i32);
        }
        if let Some(ad) = admins.get(idx) {
            if_admin.insert(name, *ad as i32);
        }
    }
    // walk 返回了行却解析不出任何 operStatus，通常是响应截断或列结构异常，
    // 保留旧基线；若 ifTable 本身为空（正常的空表响应），则按真实空表处理，
    // 避免设备所有接口消失后旧状态被无限期保留。
    if !if_table.is_empty() && if_status.is_empty() && !prev_status.is_empty() {
        tracing::warn!("SNMP ifTable 未解析出接口状态，保留上一轮接口基线");
        return (
            Vec::new(),
            prev_ifaces.clone(),
            prev_status.clone(),
            prev_admin.clone(),
            prev_ts.unwrap_or(now_unix),
        );
    }

    let elapsed = prev_ts.map_or(0, |ts| now_unix - ts);
    // 速率/错误仅统计 up 且非环回接口（与既有展示口径一致），按名排序截断
    let mut idxs: Vec<u32> = opers
        .keys()
        .filter(|idx| {
            opers.get(idx) == Some(&1)
                && types.get(idx) != Some(&IF_TYPE_SOFTWARE_LOOPBACK)
                && (names.contains_key(idx) || descrs.contains_key(idx))
        })
        .copied()
        .collect();
    idxs.sort_by_cached_key(|idx| name_of(idx).unwrap_or_default());

    let mut nets = Vec::new();
    let mut state_ifaces = BTreeMap::new();
    for idx in idxs.into_iter().take(MAX_TREND_IFACES) {
        let Some(name) = name_of(&idx) else {
            continue;
        };
        let cur_in = hc_in.get(&idx).copied().or_else(|| in32.get(&idx).copied());
        let cur_out = hc_out
            .get(&idx)
            .copied()
            .or_else(|| out32.get(&idx).copied());
        // 链路速率：ifHighSpeed（Mbps，ifXTable col15）优先，10G/25G/100G
        // 接口的 ifSpeed（Gauge32）会饱和为 4294967295，不能作为速率上限；
        // 无 ifHighSpeed 时才回落 ifSpeed，且饱和值视为未知。
        let speed = hc_speeds
            .get(&idx)
            .filter(|mbps| **mbps > 0)
            .map(|mbps| mbps.saturating_mul(1_000_000))
            .or_else(|| {
                speeds
                    .get(&idx)
                    .copied()
                    .filter(|bps| *bps < u64::from(u32::MAX))
            });
        let (rx_bps, tx_bps) = match prev_ifaces.get(&name) {
            Some(p) if elapsed >= MIN_RATE_ELAPSED_SECS => (
                cur_in.and_then(|c| iface_rate_bps(p.in_octets, c, elapsed, speed)),
                cur_out.and_then(|c| iface_rate_bps(p.out_octets, c, elapsed, speed)),
            ),
            _ => (None, None),
        };
        // 错误/丢弃本轮增量：Counter32 回绕校正；上一轮无该字段时 None
        let prev_c = prev_ifaces.get(&name);
        let err_delta = |prev_v: Option<u64>, cur_v: Option<u64>| -> Option<u64> {
            match (prev_v, cur_v) {
                (Some(pv), Some(cv)) if elapsed >= MIN_RATE_ELAPSED_SECS => Some(delta32(pv, cv)),
                _ => None,
            }
        };
        let err_in_delta = err_delta(prev_c.and_then(|c| c.in_errors), in_err.get(&idx).copied());
        let err_out_delta = err_delta(
            prev_c.and_then(|c| c.out_errors),
            out_err.get(&idx).copied(),
        );
        let disc_in_delta = err_delta(
            prev_c.and_then(|c| c.in_discards),
            in_disc.get(&idx).copied(),
        );
        let disc_out_delta = err_delta(
            prev_c.and_then(|c| c.out_discards),
            out_disc.get(&idx).copied(),
        );

        if let (Some(ci), Some(co)) = (cur_in, cur_out) {
            state_ifaces.insert(
                name.clone(),
                IfaceCounters {
                    in_octets: ci,
                    out_octets: co,
                    in_errors: in_err.get(&idx).copied(),
                    out_errors: out_err.get(&idx).copied(),
                    in_discards: in_disc.get(&idx).copied(),
                    out_discards: out_disc.get(&idx).copied(),
                },
            );
        }
        // RFC 2863：ifSpeed=0 表示链路速率未知/无意义，报 None 而非误导性的 0
        nets.push(NetRate {
            speed_mbps: speed.filter(|s| *s > 0).map(|s| s / 1_000_000),
            status: opers.get(&idx).map(|c| if_status_text(*c).to_string()),
            admin_status: admins.get(&idx).map(|c| if_admin_text(*c).to_string()),
            err_in_delta,
            err_out_delta,
            disc_in_delta,
            disc_out_delta,
            iface: name,
            rx_bps,
            tx_bps,
        });
    }
    // admin 列缺失时沿用上一轮值，避免链路翻动被误标为非 admin-down。
    // 计数器不能按口沿用旧值而仍推进全局时间戳，否则下一轮会把跨两轮的
    // 增量除以一轮时长，产生约两倍的虚假速率；缺计数器的接口本轮不重建基线。
    for name in if_status.keys() {
        if !if_admin.contains_key(name)
            && let Some(previous_admin) = prev_admin.get(name)
        {
            if_admin.insert(name.clone(), *previous_admin);
        }
    }
    (nets, state_ifaces, if_status, if_admin, now_unix)
}

// 纯函数与采集原语（单测覆盖）

/// 网卡速率（bit/s）：Δbytes×8/elapsed，按计数器位宽分道回绕处理。
///
/// 合理性校验：Δbytes ≤ elapsed×cap/8×1.1（cap 取 ifSpeed，低于
/// [`MIN_KNOWN_SPEED_BPS`] 视为未知用 100 Gbps 兜底）；超限（计数器未校正/
/// 设备计数清零）→ None，防止出现虚假峰值。
///
/// B2：ifHCInOctets（Counter64）与 ifInOctets（Counter32）共用本函数，
/// cur<prev 时仅当 prev 落在 32 位计数空间才按 2^32 回绕校正；
/// prev 超过 u32 最大值说明本轮使用的是 64 位计数器，其 cur<prev 只
/// 可能是设备重启计数清零（2^64 回绕在现实流量下不可达），无法可信
/// 差值 → None；无差别加 2^32 会产出虚假峰值，且 prev−cur>2^32 时
/// u64 减法下溢。
pub fn iface_rate_bps(
    prev: u64,
    cur: u64,
    elapsed_secs: i64,
    speed_bps: Option<u64>,
) -> Option<f64> {
    if elapsed_secs <= 0 {
        return None;
    }
    let delta = if cur >= prev {
        cur - prev
    } else if prev <= u64::from(u32::MAX) {
        // Counter32 回绕校正，32 位空间内不会下溢
        (u64::from(u32::MAX) - prev) + cur + 1
    } else {
        return None;
    };
    let cap = match speed_bps {
        Some(s) if s >= MIN_KNOWN_SPEED_BPS => s,
        _ => DEFAULT_SPEED_CAP_BPS,
    };
    let max_bytes = elapsed_secs as f64 * cap as f64 / 8.0 * 1.1;
    if delta as f64 > max_bytes {
        return None;
    }
    Some(delta as f64 * 8.0 / elapsed_secs as f64)
}

/// 流量合计（bit/s）：各网卡速率求和，全 None → None（历史快照曲线键）。
pub fn net_sums(nets: &[NetRate]) -> (Option<f64>, Option<f64>) {
    let mut rx = None::<f64>;
    let mut tx = None::<f64>;
    for n in nets {
        if let Some(v) = n.rx_bps {
            rx = Some(rx.unwrap_or(0.0) + v);
        }
        if let Some(v) = n.tx_bps {
            tx = Some(tx.unwrap_or(0.0) + v);
        }
    }
    (rx, tx)
}

/// 必需表 walk：失败向上返回，由调用方保留上一轮完整状态。
async fn walk_required(
    client: &Client<UdpHandle>,
    base: async_snmp::Oid,
) -> Result<Vec<async_snmp::VarBind>, crate::collect::walk::WalkError> {
    crate::collect::walk::walk_varbinds(client, &base).await
}

/// 统一 walk 原语的容错包装：增强表失败返回空集并告警，由调用方按"该类
/// 数据缺失"降级到基础表。禁止在此直连 bulk_walk 另立口径。
pub(crate) async fn walk_all(
    client: &Client<UdpHandle>,
    base: async_snmp::Oid,
) -> Vec<async_snmp::VarBind> {
    match crate::collect::walk::walk_varbinds(client, &base).await {
        Ok(varbinds) => varbinds,
        Err(e) => {
            tracing::warn!(
                "SNMP walk 失败，按空结果处理: oid={base}, error={}",
                e.log_detail()
            );
            Vec::new()
        }
    }
}

/// 表行列号提取：`oid` 长于 base（hrStorage/ifXTable 10 分量、ifTable
/// 9 分量等）且余下恰好为 [列号, 行索引] 时返回之。
fn table_parts(oid: &async_snmp::Oid, base_len: usize) -> Option<(u32, u32)> {
    if oid.len() <= base_len {
        return None;
    }
    let suffix = oid.suffix(oid.len() - base_len)?;
    if suffix.len() != 2 {
        return None;
    }
    Some((suffix[0], suffix[1]))
}

/// ifOperStatus 文本（1 up/2 down/3 testing/4 unknown/5 dormant/6 notPresent/7 lowerLayerUp）
fn if_status_text(code: u64) -> &'static str {
    match code {
        1 => "up",
        2 => "down",
        3 => "testing",
        4 => "unknown",
        5 => "dormant",
        6 => "notPresent",
        7 => "lowerLayerUp",
        _ => "unknown",
    }
}

/// ifAdminStatus 文本（1 up/2 down/3 testing）
fn if_admin_text(code: u64) -> &'static str {
    match code {
        1 => "up",
        2 => "down",
        3 => "testing",
        _ => "unknown",
    }
}

/// 字符串列入表（trim 后非空才收录）
fn str_map(value: &SnmpValue, map: &mut BTreeMap<u32, String>, idx: u32) {
    if let Some(s) = value.as_str() {
        let s = s.trim();
        if !s.is_empty() {
            map.insert(idx, s.to_string());
        }
    }
}

/// 数值列入表（异常值天然被 as_u64 拒绝）
fn num_map(value: &SnmpValue, map: &mut BTreeMap<u32, u64>, idx: u32) {
    if let Some(v) = value.as_u64() {
        map.insert(idx, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 网卡速率_计算与合理性校验() {
        // 300s 内走 37.5GB → 恰好 1 Gbps
        let rate = iface_rate_bps(0, 37_500_000_000, 300, Some(1_000_000_000)).unwrap();
        assert!((rate - 1_000_000_000.0).abs() < 1.0);
        // 超速（计数器清零类异常）：cap 1Gbps，1.1 倍容差外拒绝
        assert_eq!(
            iface_rate_bps(0, 500_000_000_000, 300, Some(1_000_000_000)),
            None,
            "超出链路速率容差应判 None"
        );
        // 速率未知用 100Gbps 兜底
        let rate = iface_rate_bps(0, 3_750_000_000_000, 300, None).unwrap();
        assert!((rate - 100_000_000_000.0).abs() < 1.0);
        // 低速虚拟口（10 bit/s）不作为校验基准
        assert!(
            iface_rate_bps(0, 37_500_000_000, 300, Some(10)).is_some(),
            "ifSpeed 过低应视为未知"
        );
        // 32 位回绕：prev=MAX−149 回绕归零 → Δ=150 字节 → 4 bit/s
        let rate = iface_rate_bps(u64::from(u32::MAX) - 149, 0, 300, Some(1_000_000)).unwrap();
        assert!((rate - 4.0).abs() < 0.01);
        // B2 回归：prev 超出 32 位空间（Counter64）时 cur<prev 属计数清零
        assert_eq!(
            iface_rate_bps(40_000_000_000, 100, 300, Some(1_000_000_000)),
            None,
            "64 位计数器 cur<prev 应判 None"
        );
        assert_eq!(iface_rate_bps(0, 100, 0, None), None);
        assert_eq!(iface_rate_bps(0, 100, -5, None), None);
    }

    #[test]
    fn 流量求和_none不计入且全none为none() {
        let nets = vec![
            NetRate {
                iface: "eth0".into(),
                rx_bps: Some(100.0),
                tx_bps: None,
                ..Default::default()
            },
            NetRate {
                iface: "eth1".into(),
                rx_bps: Some(50.0),
                tx_bps: Some(20.0),
                ..Default::default()
            },
        ];
        let (rx, tx) = net_sums(&nets);
        assert_eq!(rx, Some(150.0));
        assert_eq!(tx, Some(20.0));
        let empty = [NetRate {
            iface: "eth0".into(),
            rx_bps: None,
            tx_bps: None,
            ..Default::default()
        }];
        assert_eq!(net_sums(&empty), (None, None));
    }
}
