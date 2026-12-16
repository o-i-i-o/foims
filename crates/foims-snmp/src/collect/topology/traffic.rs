//! 流量采集原语。
//!
//! - 计数器差值速率纯函数 [`iface_rate_bps`]：位宽分道 + 多次回绕不可恢复
//!   判据 + 清零识别 + 链路速率预算校验（判定逻辑统一在
//!   [`crate::core::counter`]），实时路径（live/collector.rs）与趋势路径共用；
//! - [`walk_all`]：统一 walk 原语的增强表容错包装（失败返回空集并降级）；
//! - [`collect_nets`]：ifTable + ifXTable 差值编排（趋势路径专用，
//!   上一轮状态由调用方从 raw_metrics._snmp_state 注入；ifTable 失败时
//!   保留上一轮基线与时间戳）。
//!
//! 本模块不持有跨轮状态：差值状态 [`crate::collect::metrics::SnmpState`]
//! 留在趋势编排层，依赖方向保持 metrics → traffic 单向。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_snmp::value::Value as SnmpValue;
use async_snmp::{Client, oid, transport::UdpHandle};

use crate::core::counter::{
    CounterDelta, CounterWidth, bytes_per_sec_from_bps, counter_delta, low_rate_counter_delta,
    max_pps_from_bps,
};
use crate::core::speed::normalize_if_speed_bps;

/// 流量速率合理性兜底上限（bit/s）：ifSpeed 未知/过低（虚拟口）时的
/// 校验基准，对应 100 Gbps
pub(crate) const DEFAULT_SPEED_CAP_BPS: u64 = 100_000_000_000;
/// ifSpeed 视为"已知"的下限（bit/s）：低于该值（如虚拟口 10 bit/s）不参与
/// 速率合理性校验，避免把正常速率误杀
pub(crate) const MIN_KNOWN_SPEED_BPS: u64 = 1_000_000;
/// 速率计算所需的最小轮询间隔（秒）：间隔过短时差值抖动过大，不出速率
/// （状态仍更新）
const MIN_RATE_ELAPSED_SECS: i64 = 30;
/// ifType 24 = softwareLoopback（RFC 2863，环回口不参与流量与状态统计）。
const IF_TYPE_SOFTWARE_LOOPBACK: u64 = 24;
/// 网卡上报条数上限：按接口名排序后截断，防异常设备返回巨量虚拟接口
/// （48/96 口交换机需完整覆盖，取 128 兼顾保护与常见端口规模）
const MAX_TREND_IFACES: usize = 128;
/// 单网卡收发字节与错误/丢弃计数器快照（差值算速率与本轮错误增量）。
/// 字节计数器带位宽标记：HC 列命中为 64 位，回落 ifTable 为 32 位；
/// 位宽跨轮变化时差值不可信。
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IfaceCounters {
    pub in_octets: u64,
    pub out_octets: u64,
    /// 入向字节计数器位宽（存量状态 JSON 缺省按 32 位解析）
    #[serde(default)]
    pub in_width: CounterWidth,
    /// 出向字节计数器位宽
    #[serde(default)]
    pub out_width: CounterWidth,
    /// 入向错误计数（Counter32）
    pub in_errors: Option<u64>,
    pub out_errors: Option<u64>,
    pub in_discards: Option<u64>,
    pub out_discards: Option<u64>,
    /// 入向包计数（unicast+multicast+broadcast 合计，Counter32）
    #[serde(default)]
    pub in_pkts: Option<u64>,
    /// 出向包计数
    #[serde(default)]
    pub out_pkts: Option<u64>,
    /// 入向未知协议包计数（ifInUnknownProtos）
    #[serde(default)]
    pub unknown_protos: Option<u64>,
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
    /// 入向包速率（包/秒；unicast+multicast+broadcast 差值合计）
    pub pkts_in_pps: Option<f64>,
    /// 出向包速率（包/秒）
    pub pkts_out_pps: Option<f64>,
    /// 入向未知协议包增量（按包计数差值）
    pub unknown_protos_delta: Option<u64>,
    /// 出向队列长度（ifOutQLen Gauge32，当前态非差值）
    pub out_qlen: Option<u64>,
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
    prev_ifaces: &Arc<BTreeMap<String, IfaceCounters>>,
    prev_status: &Arc<BTreeMap<String, i32>>,
    prev_admin: &Arc<BTreeMap<String, i32>>,
    now_unix: i64,
) -> (
    Vec<NetRate>,
    Arc<BTreeMap<String, IfaceCounters>>,
    Arc<BTreeMap<String, i32>>,
    Arc<BTreeMap<String, i32>>,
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
    // 包级计数与队列长度
    let mut in_ucast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_ucast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut in_mcast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut in_bcast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_mcast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_bcast: BTreeMap<u32, u64> = BTreeMap::new();
    let mut unknown_protos: BTreeMap<u32, u64> = BTreeMap::new();
    let mut out_qlen: BTreeMap<u32, u64> = BTreeMap::new();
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
                Arc::clone(prev_ifaces),
                Arc::clone(prev_status),
                Arc::clone(prev_admin),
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
            // 包级计数（col11/12/15/17/18）与队列长度（col21）
            11 => num_map(&vb.value, &mut in_ucast, idx),
            15 => num_map(&vb.value, &mut unknown_protos, idx),
            17 => num_map(&vb.value, &mut out_ucast, idx),
            21 => num_map(&vb.value, &mut out_qlen, idx),
            13 => num_map(&vb.value, &mut in_disc, idx),
            14 => num_map(&vb.value, &mut in_err, idx),
            16 => num_map(&vb.value, &mut out32, idx),
            19 => num_map(&vb.value, &mut out_disc, idx),
            20 => num_map(&vb.value, &mut out_err, idx),
            _ => {}
        }
    }
    // ifXTable（base 1.3.6.1.2.1.31.1.1.1 共 10 分量；col1 ifName /
    // col2/3 入向组播/广播 / col4/5 出向组播/广播 / col6 ifHCInOctets /
    // col10 ifHCOutOctets / col15 ifHighSpeed）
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
            // 组播/广播包计数（Counter32，与包合计差值同源）
            2 => num_map(&vb.value, &mut in_mcast, idx),
            3 => num_map(&vb.value, &mut in_bcast, idx),
            4 => num_map(&vb.value, &mut out_mcast, idx),
            5 => num_map(&vb.value, &mut out_bcast, idx),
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
        let (cur_in, in_width) = match hc_in.get(&idx) {
            Some(v) => (Some(*v), CounterWidth::Bits64),
            None => (in32.get(&idx).copied(), CounterWidth::Bits32),
        };
        let (cur_out, out_width) = match hc_out.get(&idx) {
            Some(v) => (Some(*v), CounterWidth::Bits64),
            None => (out32.get(&idx).copied(), CounterWidth::Bits32),
        };
        // 链路速率：ifHighSpeed（Mbps，ifXTable col15）优先，10G/25G/100G
        // 接口的 ifSpeed（Gauge32）会饱和为 4294967295，不能作为速率上限；
        // 无 ifHighSpeed 时才回落 ifSpeed，且饱和值视为未知。
        let speed = hc_speeds
            .get(&idx)
            .filter(|mbps| **mbps > 0)
            .map(|mbps| mbps.saturating_mul(1_000_000))
            .or_else(|| speeds.get(&idx).copied().and_then(normalize_if_speed_bps));
        // 速率与错误增量的物理预算基准：速率已知用链路速率，未知/过低
        // （虚拟口）用兜底上限
        let cap_bps = match speed {
            Some(s) if s >= MIN_KNOWN_SPEED_BPS => s,
            _ => DEFAULT_SPEED_CAP_BPS,
        };
        let (rx_bps, tx_bps) = match prev_ifaces.get(&name) {
            Some(p) if elapsed >= MIN_RATE_ELAPSED_SECS => (
                cur_in.and_then(|c| {
                    iface_rate_bps(p.in_octets, p.in_width, c, in_width, elapsed, cap_bps)
                }),
                cur_out.and_then(|c| {
                    iface_rate_bps(p.out_octets, p.out_width, c, out_width, elapsed, cap_bps)
                }),
            ),
            _ => (None, None),
        };
        // 错误/丢弃本轮增量：Counter32 包计数走低速校正，高速口不会因
        // 字节预算覆盖 2^32 被误判；清零/超预算不产出增量；
        // 上一轮无该字段时 None
        let prev_c = prev_ifaces.get(&name);
        let err_delta = |prev_v: Option<u64>, cur_v: Option<u64>| -> Option<u64> {
            match (prev_v, cur_v) {
                (Some(pv), Some(cv)) => packet_counter_delta(pv, cv, elapsed, cap_bps),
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
        // 包合计（unicast+multicast+broadcast，各列缺测按缺失参与求和）
        // 与差值包率；未知协议仅记增量
        let sum3 = |parts: [Option<u64>; 3]| -> Option<u64> {
            match parts {
                [Some(a), Some(b), Some(c)] => Some(a.saturating_add(b).saturating_add(c)),
                [Some(a), Some(b), None] | [Some(a), None, Some(b)] | [None, Some(a), Some(b)] => {
                    Some(a.saturating_add(b))
                }
                [Some(a), None, None] | [None, Some(a), None] | [None, None, Some(a)] => Some(a),
                _ => None,
            }
        };
        let cur_in_pkts = sum3([
            in_ucast.get(&idx).copied(),
            in_mcast.get(&idx).copied(),
            in_bcast.get(&idx).copied(),
        ]);
        let cur_out_pkts = sum3([
            out_ucast.get(&idx).copied(),
            out_mcast.get(&idx).copied(),
            out_bcast.get(&idx).copied(),
        ]);
        let pkts_delta_pps = |prev_v: Option<u64>, cur_v: Option<u64>| -> Option<f64> {
            err_delta(prev_v, cur_v).map(|delta| delta as f64 / elapsed as f64)
        };
        let pkts_in_pps = pkts_delta_pps(prev_c.and_then(|c| c.in_pkts), cur_in_pkts);
        let pkts_out_pps = pkts_delta_pps(prev_c.and_then(|c| c.out_pkts), cur_out_pkts);
        let unknown_protos_delta = err_delta(
            prev_c.and_then(|c| c.unknown_protos),
            unknown_protos.get(&idx).copied(),
        );

        if let (Some(ci), Some(co)) = (cur_in, cur_out) {
            state_ifaces.insert(
                name.clone(),
                IfaceCounters {
                    in_octets: ci,
                    out_octets: co,
                    in_width,
                    out_width,
                    in_errors: in_err.get(&idx).copied(),
                    out_errors: out_err.get(&idx).copied(),
                    in_discards: in_disc.get(&idx).copied(),
                    out_discards: out_disc.get(&idx).copied(),
                    in_pkts: cur_in_pkts,
                    out_pkts: cur_out_pkts,
                    unknown_protos: unknown_protos.get(&idx).copied(),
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
            pkts_in_pps,
            pkts_out_pps,
            unknown_protos_delta,
            out_qlen: out_qlen.get(&idx).copied(),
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
    (
        nets,
        Arc::new(state_ifaces),
        Arc::new(if_status),
        Arc::new(if_admin),
        now_unix,
    )
}

// 纯函数与采集原语（单测覆盖）

/// Counter32 包计数（错误/丢弃/单播组播广播/未知协议）差值。
///
/// 这些计数即使达到线速包率也远低于字节数增长率，故不能因高速口的字节预算
/// 覆盖 2^32 而整轮放弃；统一走低速回绕校正。间隔过短、清零或异常超预算
/// 时返回 None，由调用方以下一轮读数重建基线。
pub(crate) fn packet_counter_delta(
    prev: u64,
    cur: u64,
    elapsed_secs: i64,
    cap_bps: u64,
) -> Option<u64> {
    if elapsed_secs < MIN_RATE_ELAPSED_SECS {
        return None;
    }
    match low_rate_counter_delta(prev, cur, elapsed_secs, max_pps_from_bps(cap_bps)) {
        CounterDelta::Value(delta) => Some(delta),
        CounterDelta::Reset | CounterDelta::Ambiguous | CounterDelta::Implausible => None,
    }
}

/// 网卡速率（bit/s）：Δbytes×8/elapsed，差值判定统一走
/// [`crate::core::counter::counter_delta`]（位宽分道、多次回绕判不可恢复、
/// 清零识别、链路速率预算校验）。
///
/// 位宽跨轮变化（HC 列出现/消失）时差值不可信 → None；基线仍按本轮
/// 位宽更新，下一轮恢复。预算基准 `cap_bps` 由调用方归一（速率已知且
/// ≥ [`MIN_KNOWN_SPEED_BPS`] 用链路速率，否则用 [`DEFAULT_SPEED_CAP_BPS`]）。
///
/// 32 位计数器在 Gbps 链路 300s 窗口内可回绕多次，单次 2^32 校正会把
/// 「n 次回绕」截断为偏低增量，budget ≥ 2^32 时整轮判 Ambiguous 不出速率
///（无 HC 则不产出该轮速率，而不是产出偏低速率）。
pub fn iface_rate_bps(
    prev: u64,
    prev_width: CounterWidth,
    cur: u64,
    cur_width: CounterWidth,
    elapsed_secs: i64,
    cap_bps: u64,
) -> Option<f64> {
    if prev_width != cur_width {
        return None;
    }
    match counter_delta(
        prev,
        cur,
        cur_width,
        elapsed_secs,
        bytes_per_sec_from_bps(cap_bps),
    ) {
        CounterDelta::Value(delta) => Some(delta as f64 * 8.0 / elapsed_secs as f64),
        _ => None,
    }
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
        const W32: CounterWidth = CounterWidth::Bits32;
        const W64: CounterWidth = CounterWidth::Bits64;
        // 300s 内走 37.5GB → 恰好 1 Gbps（预算 37.5GB < 2^32，单次回绕可恢复）
        let rate = iface_rate_bps(0, W64, 37_500_000_000, W64, 300, 1_000_000_000).unwrap();
        assert!((rate - 1_000_000_000.0).abs() < 1.0);
        // 超速（计数器清零类异常）：cap 1Gbps，1.1 倍容差外拒绝
        assert_eq!(
            iface_rate_bps(0, W64, 500_000_000_000, W64, 300, 1_000_000_000),
            None,
            "超出链路速率容差应判 None"
        );
        // 速率未知用 100Gbps 兜底（64 位计数器）
        let rate = iface_rate_bps(0, W64, 3_750_000_000_000, W64, 300, 100_000_000_000).unwrap();
        assert!((rate - 100_000_000_000.0).abs() < 1.0);
        // 低速虚拟口（10 bit/s）不作为校验基准，按兜底上限校验
        assert!(
            iface_rate_bps(0, W64, 37_500_000_000, W64, 300, 100_000_000_000).is_some(),
            "ifSpeed 过低应视为未知"
        );
        // 32 位回绕：100Mbps 链路预算 3.75GB < 2^32，prev=MAX−149 回绕归零
        // → Δ=150 字节 → 4 bit/s
        let rate =
            iface_rate_bps(u64::from(u32::MAX) - 149, W32, 0, W32, 300, 100_000_000).unwrap();
        assert!((rate - 4.0).abs() < 0.01);
        // 高项：32 位计数器 + 1Gbps 链路 300s 可回绕多次，不可恢复 → 不出速率
        assert_eq!(
            iface_rate_bps(0, W32, 37_500_000_000, W32, 300, 1_000_000_000),
            None,
            "预算覆盖计数空间时 32 位差值应判 Ambiguous"
        );
        // 位宽切换：上一轮 32 位本轮 HC → 差值不可信
        assert_eq!(
            iface_rate_bps(100, W32, 200, W64, 300, 1_000_000_000),
            None,
            "位宽不一致应判 None"
        );
        // B2 回归：64 位计数器 cur<prev 属计数清零
        assert_eq!(
            iface_rate_bps(40_000_000_000, W64, 100, W64, 300, 1_000_000_000),
            None,
            "64 位计数器 cur<prev 应判 None"
        );
        assert_eq!(iface_rate_bps(0, W64, 100, W64, 0, 1_000_000_000), None);
        assert_eq!(iface_rate_bps(0, W64, 100, W64, -5, 1_000_000_000), None);
    }

    #[test]
    fn 高速口32位包计数正常增量与回绕可计算() {
        // 10G 口 300s 的字节预算远大于 2^32，标准 counter_delta 会判
        // Ambiguous；错误/丢包/包速率仍应得到正常小增量。
        assert_eq!(
            packet_counter_delta(1_000_000, 1_000_042, 300, 10_000_000_000),
            Some(42)
        );
        assert_eq!(
            packet_counter_delta(u64::from(u32::MAX) - 19, 22, 300, 10_000_000_000),
            Some(42),
            "单次回绕应校正为 42"
        );
        assert_eq!(packet_counter_delta(100, 110, 29, 10_000_000_000), None);
        assert_eq!(
            packet_counter_delta(400_000_000, 100, 300, 1_000_000_000),
            None,
            "预算小于计数空间时，设备重启式下降不能伪装成巨大回绕增量"
        );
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
