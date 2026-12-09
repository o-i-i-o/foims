//! 聚合口台账采集（ifTable + IEEE8023-LAG-MIB 成员归属 + 华为手工聚合扩展）。
//!
//! 聚合口识别取三源并集：
//! 1. `ifTable.ifType == 161(ieee8023adLag)`：标准/LACP 聚合口；
//! 2. HUAWEI-IF-EXT-MIB `hwTrunkIfTable`：华为手工负载分担（manual
//!    load-balance）Eth-Trunk 的 ifType 可能不是 161，按 hwTrunkIfType=
//!    ethTrunk(1) 收录其 hwTrunkIfIndex（ipTrunk 排除）；
//! 3. 常见聚合口命名兜底（Eth-Trunk/Port-Channel/Bridge-Aggregation/bond），
//!    覆盖不上报 161 且无厂商扩展表可用的手工聚合。
//!
//! 成员归属按优先级：
//! 1. 标准 `dot3adAggPortAttachedAggID`（1.2.840.10006.300.43.1.1.1.1.13，
//!    dot3adAggPortEntry 列 13）：行=成员端口 ifIndex，值=所属聚合口 ifIndex，
//!    Cisco/H3C 等标准实现走此列；
//! 2. 华为 CE 变体（标准列返回空时启用）：实测华为 CE12812 把成员行挂在
//!    `dot3adAggTable`（1.2.840.10006.300.43.1.2.1.1.13），列 12/13（Selected/
//!    Attached）值=所属聚合口 ifIndex，标准 portEntry 列反而为 0 行；
//! 3. 华为 `hwTrunkMemTable.hwTrunkValidEntry`（valid(1)）：手工聚合成员不
//!    参与 LACP，dot3ad 列通常为空，按 (hwTrunkIndex, hwTrunkMemifIndex) 补齐。
//!
//! 未附加成员以 0 或 2147483647（0x7FFFFFFF 哨兵）上报，过滤之。
//! 端口名统一取 ifDescr。无聚合口的设备返回空集。

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_snmp::{Client, Value, oid};
use tracing::{debug, info, warn};

use foims_models::LagRecord;

use foims_common::log_warn;

use super::ports::value_as_i32;
use crate::collect::walk::{walk_index_value_map, walk_index_value_map_checked, walk_varbinds};
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// ifType 常量：ieee8023adLag（LACP 链路聚合口）。
const IF_TYPE_LACP: i32 = 161;

/// HUAWEI-IF-EXT-MIB hwTrunkIfType：1=ethTrunk（2=ipTrunk，非以太聚合，排除）。
const HW_TRUNK_TYPE_ETH: i32 = 1;

/// HUAWEI-IF-EXT-MIB hwTrunkValidEntry：1=valid。
const HW_TRUNK_MEM_VALID: i32 = 1;

/// IF-MIB ifStackStatus：1=active。
const IF_STACK_ACTIVE: u32 = 1;

/// 未附加成员哨兵值：华为 CE 以 2147483647（0x7FFFFFFF）上报「未选择/未附加」。
const UNATTACHED_SENTINEL: i32 = i32::MAX;

/// 标准成员列「确认空集」记忆 TTL：实测华为 CE 对标准 portEntry.13 连 GETBULK
/// 探针都不响应（静默丢包），每次同步冷探针即白付 6s 才降级确认空表。MIB 支持
/// 属固件能力，短期不会变化；确认空表后 TTL 内跳过标准列直接走变体列。仅存
/// 进程内，重启后重新确认一次。
const STANDARD_EMPTY_TTL_SECS: u64 = 21600;

/// 空表记忆容量上限：超过后插入前惰性清理过期项，避免设备下线后
/// 「设备地址|OID」键无界增长。
const STANDARD_EMPTY_MAX_ENTRIES: usize = 4096;

/// 标准 portEntry.13 基 OID（写死与采集点一致的文本，供记忆键使用）。
const OID_STANDARD_ATTACHED: &str = "1.2.840.10006.300.43.1.1.1.1.13";

/// 标准成员列「确认空集」记忆表：键=设备地址|OID，值=最近确认空表时刻。
static STANDARD_EMPTY_MEMORY: LazyLock<Mutex<HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn standard_empty_hit(key: &str) -> bool {
    let mut map = STANDARD_EMPTY_MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match map.get(key) {
        Some(at) if at.elapsed() <= Duration::from_secs(STANDARD_EMPTY_TTL_SECS) => true,
        Some(_) => {
            map.remove(key);
            false
        }
        None => false,
    }
}

fn standard_empty_confirm(key: &str) {
    let mut map = STANDARD_EMPTY_MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if map.len() >= STANDARD_EMPTY_MAX_ENTRIES {
        map.retain(|_, at| at.elapsed() <= Duration::from_secs(STANDARD_EMPTY_TTL_SECS));
    }
    map.insert(key.to_string(), Instant::now());
}

fn standard_empty_evict(key: &str) {
    STANDARD_EMPTY_MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
}

/// 成员归属列值有效性：正数且非未附加哨兵。
fn is_attached_agg_id(value: i32) -> bool {
    value > 0 && value != UNATTACHED_SENTINEL
}

/// 常见聚合口命名前缀：部分设备手工负载分担聚合口既不上报 ifType=161，
/// 也无可用厂商扩展表，按固定接口名兜底识别。
fn is_aggregate_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    ["eth-trunk", "port-channel", "bridge-aggregation", "bond"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// LACP 成员运行态位图 → 聚合口状态文本（E11，纯函数）。
///
/// 位定义（IEEE 802.3 30.7.2.1.20）：collecting(4)/distributing(5) 同时
/// 置位为正常转发。成员态全量未知 → None（手工聚合无 LACP 数据，不应
/// 伪造状态）；全部成员 collecting|distributing → "distributing"；部分
/// → "degraded"；无成员在转发 → "down"。
fn lacp_state_text(member_states: &[Option<u32>]) -> Option<String> {
    if member_states.iter().all(Option::is_none) {
        return None;
    }
    const COLLECTING: u32 = 1 << 4;
    const DISTRIBUTING: u32 = 1 << 5;
    let forwarding =
        |bits: Option<u32>| bits.is_some_and(|b| b & COLLECTING != 0 && b & DISTRIBUTING != 0);
    let forwarding_count = member_states.iter().filter(|s| forwarding(**s)).count();
    match forwarding_count {
        n if n == member_states.len() => Some("distributing".to_string()),
        0 => Some("down".to_string()),
        _ => Some("degraded".to_string()),
    }
}

/// 读取 sysDescr 判断是否华为设备：厂商扩展表仅对华为发起，避免非华为设备
/// 对未知 OID 的无效遍历。
async fn is_huawei_device(client: &Client) -> bool {
    match client.get(&crate::core::oids::sys_descr()).await {
        Ok(response) => response
            .varbinds
            .first()
            .and_then(|vb| vb.value.as_str())
            .is_some_and(|text| {
                let lower = text.to_ascii_lowercase();
                lower.contains("huawei") || lower.contains("vrp")
            }),
        Err(error) => {
            debug!("读取 sysDescr 判断厂商失败，跳过华为聚合扩展: {error:?}");
            false
        }
    }
}

/// 可选厂商表 walk：设备不支持/无响应属正常场景，失败仅 debug 留痕并返回空。
async fn walk_optional(client: &Client, base: async_snmp::Oid) -> Vec<async_snmp::VarBind> {
    match walk_varbinds(client, &base).await {
        Ok(varbinds) => varbinds,
        Err(error) => {
            debug!(
                "厂商聚合扩展表不可用: oid={base}, error={}",
                error.log_detail()
            );
            Vec::new()
        }
    }
}

/// 单弧索引列 → (末弧, 值) 映射。
fn single_arc_map(varbinds: Vec<async_snmp::VarBind>) -> HashMap<u32, Value> {
    varbinds
        .into_iter()
        .filter_map(|vb| vb.oid.arcs().last().map(|&index| (index, vb.value)))
        .collect()
}

/// 双弧索引列 → (末 2 弧, 值) 映射。
fn pair_arc_map(varbinds: Vec<async_snmp::VarBind>) -> HashMap<(u32, u32), Value> {
    varbinds
        .into_iter()
        .filter_map(|vb| {
            if let [.., a, b] = vb.oid.arcs() {
                Some(((*a, *b), vb.value))
            } else {
                None
            }
        })
        .collect()
}

/// hwTrunkIfTable：仅保留 ethTrunk，返回 (hwTrunkIndex → trunk ifIndex)。
///
/// 优先用 `hwTrunkIfIndex` 精确映射；部分平台不实现该列时，用
/// `hwTrunkIfID`（Trunk 编号）拼出 `Eth-Trunk{id}` 与 ifDescr 匹配兜底。
/// `hwTrunkIfType` 缺失时不做排除（该平台通常只有以太聚合）。
fn huawei_trunk_if_by_id(
    trunk_ids: &HashMap<u32, Value>,
    trunk_types: &HashMap<u32, Value>,
    trunk_if_indexes: &HashMap<u32, Value>,
    if_descr: &HashMap<u32, Value>,
) -> HashMap<u32, u32> {
    let mut trunk_indexes: HashSet<u32> = trunk_if_indexes.keys().copied().collect();
    trunk_indexes.extend(trunk_ids.keys().copied());

    let mut by_id = HashMap::new();
    for trunk_index in trunk_indexes {
        if let Some(trunk_type) = trunk_types.get(&trunk_index)
            && trunk_type.as_u32() != Some(HW_TRUNK_TYPE_ETH as u32)
        {
            continue;
        }
        if let Some(if_index) = trunk_if_indexes
            .get(&trunk_index)
            .and_then(|value| value.as_u32())
            .filter(|index| *index > 0)
        {
            by_id.insert(trunk_index, if_index);
            continue;
        }
        let Some(trunk_id) = trunk_ids.get(&trunk_index).and_then(|value| value.as_u32()) else {
            continue;
        };
        let expected = format!("eth-trunk{trunk_id}");
        if let Some((&if_index, _)) = if_descr.iter().find(|(_, name)| {
            name.as_str()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case(&expected))
        }) {
            by_id.insert(trunk_index, if_index);
        }
    }
    by_id
}

/// hwTrunkMemTable：valid(1) 成员按 (hwTrunkIndex, hwTrunkMemifIndex) 归到
/// trunk ifIndex，返回 (聚合口 ifIndex → 成员 ifIndex 列表)。
fn huawei_trunk_members(
    trunk_if_by_id: &HashMap<u32, u32>,
    valid_entries: &HashMap<(u32, u32), Value>,
) -> HashMap<u32, Vec<u32>> {
    let mut members: HashMap<u32, Vec<u32>> = HashMap::new();
    for ((trunk_id, member_if_index), value) in valid_entries {
        if value.as_u32() != Some(HW_TRUNK_MEM_VALID as u32) {
            continue;
        }
        let Some(&agg_if_index) = trunk_if_by_id.get(trunk_id) else {
            continue;
        };
        if *member_if_index == 0 || *member_if_index == agg_if_index {
            continue;
        }
        members
            .entry(agg_if_index)
            .or_default()
            .push(*member_if_index);
    }
    members
}

/// 华为手工聚合扩展采集：返回（hwTrunkIndex → 聚合口 ifIndex，聚合口 → 成员）。
async fn collect_huawei_trunks(
    client: &Client,
    if_descr: &HashMap<u32, Value>,
) -> (HashMap<u32, u32>, HashMap<u32, Vec<u32>>) {
    let trunk_ids = single_arc_map(
        walk_optional(
            client,
            oid!(1, 3, 6, 1, 4, 1, 2011, 5, 25, 41, 1, 3, 3, 1, 2),
        )
        .await,
    );
    let trunk_types = single_arc_map(
        walk_optional(
            client,
            oid!(1, 3, 6, 1, 4, 1, 2011, 5, 25, 41, 1, 3, 3, 1, 3),
        )
        .await,
    );
    let trunk_if_indexes = single_arc_map(
        walk_optional(
            client,
            oid!(1, 3, 6, 1, 4, 1, 2011, 5, 25, 41, 1, 3, 3, 1, 4),
        )
        .await,
    );
    let by_id = huawei_trunk_if_by_id(&trunk_ids, &trunk_types, &trunk_if_indexes, if_descr);
    if by_id.is_empty() {
        return (by_id, HashMap::new());
    }
    let valid_entries = pair_arc_map(
        walk_optional(
            client,
            oid!(1, 3, 6, 1, 4, 1, 2011, 5, 25, 41, 1, 4, 1, 1, 2),
        )
        .await,
    );
    let members = huawei_trunk_members(&by_id, &valid_entries);
    debug!(
        "华为手工聚合扩展: {} 个聚合口, {} 个成员",
        by_id.len(),
        members.values().map(Vec::len).sum::<usize>()
    );
    (by_id, members)
}

/// 合并成员来源：已有成员优先，仅补缺。
fn merge_members(target: &mut HashMap<u32, Vec<u32>>, extra: HashMap<u32, Vec<u32>>) {
    for (agg, members) in extra {
        let entry = target.entry(agg).or_default();
        for member in members {
            if !entry.contains(&member) {
                entry.push(member);
            }
        }
    }
}

/// 从 ifStackTable 关系筛出「聚合口在上、物理成员在下」的行。
///
/// 部分设备（尤其手工聚合）不填充 dot3ad 成员列，也不实现华为
/// hwTrunkMemTable，但 IF-MIB ifStackStatus 会给出接口层叠关系。
fn if_stack_members_from(
    entries: HashMap<(u32, u32), Value>,
    aggregators: &HashSet<u32>,
    if_descr: &HashMap<u32, Value>,
) -> HashMap<u32, Vec<u32>> {
    let mut members: HashMap<u32, Vec<u32>> = HashMap::new();
    for ((higher, lower), value) in entries {
        if value.as_u32() != Some(IF_STACK_ACTIVE) {
            continue;
        }
        // 仅收录“聚合口 → 非聚合口”的层叠关系，避免 VLAN 子接口等噪声
        if higher == lower
            || !aggregators.contains(&higher)
            || aggregators.contains(&lower)
            || !if_descr.contains_key(&lower)
        {
            continue;
        }
        members.entry(higher).or_default().push(lower);
    }
    members
}

/// 标准 ifStackTable 成员归属采集（末 2 弧 = 高层 ifIndex、低层 ifIndex）。
async fn collect_if_stack_members(
    client: &Client,
    aggregators: &HashSet<u32>,
    if_descr: &HashMap<u32, Value>,
) -> HashMap<u32, Vec<u32>> {
    let entries = pair_arc_map(walk_optional(client, oid!(1, 3, 6, 1, 2, 1, 31, 1, 2, 1, 3)).await);
    if_stack_members_from(entries, aggregators, if_descr)
}

/// 采集聚合口台账（聚合口 + 成员端口名/ifIndex + LACP 运行态）。
///
/// 错误仅来自鉴权构造与会话建立；无聚合口的设备返回空集。
/// `lacp_state` 按成员 dot3adAggPortActorOperState 聚合（E11），无 LACP
/// 数据（手工聚合）为 None。
pub async fn get_lags_via_snmp(params: &SnmpParams) -> Result<Vec<LagRecord>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    let if_descr = walk_index_value_map(
        &client,
        crate::core::oids::if_descr(),
        "log.device.snmp.lag_walk_failed",
    )
    .await;
    let if_type = walk_index_value_map(
        &client,
        crate::core::oids::if_type(),
        "log.device.snmp.lag_walk_failed",
    )
    .await;

    // 华为手工聚合扩展（HUAWEI-IF-EXT-MIB）：手工负载分担 Eth-Trunk 的
    // ifType 可能不是 161，按厂商表补聚合口与成员。设备名含 Eth-Trunk 或
    // sysDescr 含 huawei/vrp 时启用（FutureMatrix 等子品牌 sysDescr 可能
    // 不含 Huawei，不能只依赖 sysDescr 判断）。
    let has_eth_trunk = if_descr.values().any(|value| {
        value
            .as_str()
            .is_some_and(|name| name.trim().to_ascii_lowercase().starts_with("eth-trunk"))
    });
    let (hw_trunks, hw_members) = if has_eth_trunk || is_huawei_device(&client).await {
        collect_huawei_trunks(&client, &if_descr).await
    } else {
        (HashMap::new(), HashMap::new())
    };

    let lacp_count = if_type
        .iter()
        .filter(|(_, v)| value_as_i32(Some(v)) == Some(IF_TYPE_LACP))
        .count();
    let named_count = if_descr
        .values()
        .filter(|value| value.as_str().is_some_and(is_aggregate_name))
        .count();

    // 聚合口识别三源并集：ifType=161 + 华为厂商表 + 常见命名兜底
    let mut aggregator_set: HashSet<u32> = if_type
        .iter()
        .filter(|(_, v)| value_as_i32(Some(v)) == Some(IF_TYPE_LACP))
        .map(|(idx, _)| *idx)
        .collect();
    aggregator_set.extend(hw_trunks.values().copied());
    for (idx, value) in &if_descr {
        if value.as_str().is_some_and(is_aggregate_name) {
            aggregator_set.insert(*idx);
        }
    }
    // 接口表未出现的索引不输出（防厂商表脏数据）
    aggregator_set.retain(|idx| if_descr.contains_key(idx) || if_type.contains_key(idx));

    // 排序保证台账输出确定性
    let mut aggregators: Vec<u32> = aggregator_set.iter().copied().collect();
    aggregators.sort_unstable();
    if aggregators.is_empty() {
        debug!("设备无聚合口，返回空集");
        return Ok(Vec::new());
    }

    // 成员归属：标准 dot3adAggPortAttachedAggID 优先；为空（华为 CE 等非标
    // 实现）回退华为变体列。两列行语义一致：末弧=成员端口 ifIndex，值=聚合口。
    // 标准列采集失败（设备故障语义，非空表）不记忆直接走变体列并留痕告警；
    // 确认空表写入记忆，TTL 内跳过标准列白付的探针等待
    let memory_key = format!("{}|{OID_STANDARD_ATTACHED}", client.peer_addr());
    let attached = if standard_empty_hit(&memory_key) {
        walk_index_value_map(
            &client,
            oid!(1, 2, 840, 10006, 300, 43, 1, 2, 1, 1, 13),
            "log.device.snmp.lag_walk_failed",
        )
        .await
    } else {
        match walk_index_value_map_checked(&client, oid!(1, 2, 840, 10006, 300, 43, 1, 1, 1, 1, 13))
            .await
        {
            Ok(map) if !map.is_empty() => {
                standard_empty_evict(&memory_key);
                map
            }
            Ok(_) => {
                standard_empty_confirm(&memory_key);
                walk_index_value_map(
                    &client,
                    oid!(1, 2, 840, 10006, 300, 43, 1, 2, 1, 1, 13),
                    "log.device.snmp.lag_walk_failed",
                )
                .await
            }
            Err(e) => {
                log_warn!(
                    "log.device.snmp.lag_walk_failed",
                    error = e.message().log_string()
                );
                walk_index_value_map(
                    &client,
                    oid!(1, 2, 840, 10006, 300, 43, 1, 2, 1, 1, 13),
                    "log.device.snmp.lag_walk_failed",
                )
                .await
            }
        }
    };
    let mut members_by_agg: HashMap<u32, Vec<u32>> = attached
        .iter()
        .filter_map(|(member, value)| {
            let agg = value_as_i32(Some(value))?;
            if !is_attached_agg_id(agg) {
                return None;
            }
            u32::try_from(agg).ok().map(|a| (a, *member))
        })
        .fold(
            HashMap::new(),
            |mut acc: HashMap<u32, Vec<u32>>, (agg, member)| {
                acc.entry(agg).or_default().push(member);
                acc
            },
        );

    // 华为手工聚合成员补齐：LACP 列已给出的成员以标准/变体列为准，仅补缺。
    merge_members(&mut members_by_agg, hw_members);

    // ifStackTable 兜底：部分设备仅用层叠关系表达聚合口与成员（不填 dot3ad
    // 成员列，也无华为 hwTrunkMemTable）。
    let if_stack_members = collect_if_stack_members(&client, &aggregator_set, &if_descr).await;
    let if_stack_count = if_stack_members.values().map(Vec::len).sum::<usize>();
    merge_members(&mut members_by_agg, if_stack_members);

    // E11：成员 LACP 运行态（dot3adAggPortActorOperState，末弧=成员 ifIndex）；
    // 无 LACP 设备该表为空，成员态全 None → lacp_state 保持 None
    let oper_states: HashMap<u32, Option<u32>> = walk_optional(
        &client,
        crate::core::oids::dot3ad_agg_port_actor_oper_state(),
    )
    .await
    .into_iter()
    .filter_map(|vb| {
        let index = vb.oid.arcs().last().copied()?;
        Some((index, vb.value.as_u32()))
    })
    .collect();

    info!(
        "聚合口采集: {} 个聚合口（ifType=161 {} / 厂商表 {} / 命名命中 {}），成员 {} 个（ifStack {}）",
        aggregators.len(),
        lacp_count,
        hw_trunks.len(),
        named_count,
        members_by_agg.values().map(Vec::len).sum::<usize>(),
        if_stack_count
    );

    let mut lags = Vec::new();
    // 成员归属指向的聚合口未出现在聚合口识别集合（非聚合口/接口表缺失）：
    // 该成员会被忽略，留痕避免静默丢行
    let aggregator_set: HashSet<u32> = aggregators.iter().copied().collect();
    let orphaned: Vec<u32> = members_by_agg
        .keys()
        .filter(|agg| !aggregator_set.contains(agg))
        .copied()
        .collect();
    if !orphaned.is_empty() {
        warn!(
            "成员归属指向未识别的聚合口（ifType/厂商表/命名均未命中），已忽略: {:?}",
            orphaned
        );
    }
    for agg in aggregators {
        let mut member_ifindexes = members_by_agg.get(&agg).cloned().unwrap_or_default();
        member_ifindexes.sort_unstable();
        let member_names = member_ifindexes
            .iter()
            .map(|m| {
                clean_snmp_text(if_descr.get(m).and_then(|v| v.as_str()))
                    .unwrap_or_else(|| m.to_string())
            })
            .collect();
        // E11：按成员 ifIndex 对齐 LACP 运行态，聚合为整组状态文本
        let lacp_state = lacp_state_text(
            &member_ifindexes
                .iter()
                .map(|m| oper_states.get(m).copied().flatten())
                .collect::<Vec<_>>(),
        );
        lags.push(LagRecord {
            agg_ifindex: i32::try_from(agg).unwrap_or(0),
            agg_name: clean_snmp_text(if_descr.get(&agg).and_then(|v| v.as_str())),
            member_ifindexes,
            member_names,
            lacp_state,
        });
    }

    debug!("获取 LAG 聚合口完成: {} 条记录", lags.len());
    Ok(lags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lacp_state_text_按成员转发位聚合() {
        const COLLECTING: u32 = 1 << 4;
        const DISTRIBUTING: u32 = 1 << 5;
        let ok = Some(COLLECTING | DISTRIBUTING);
        // 全部成员 collecting|distributing
        assert_eq!(lacp_state_text(&[ok, ok]).as_deref(), Some("distributing"));
        // 部分成员未转发 → degraded
        assert_eq!(lacp_state_text(&[ok, Some(0)]).as_deref(), Some("degraded"));
        // 无成员在转发 → down
        assert_eq!(
            lacp_state_text(&[Some(0), Some(16)]).as_deref(),
            Some("down")
        );
        // 成员态全未知 → None（手工聚合不伪造状态）
        assert_eq!(lacp_state_text(&[None, None]), None);
        assert_eq!(lacp_state_text(&[]), None);
    }

    #[test]
    fn is_attached_agg_id_哨兵与非法值过滤() {
        assert!(is_attached_agg_id(511));
        assert!(!is_attached_agg_id(0)); // 未附加
        assert!(!is_attached_agg_id(-1)); // 负值
        assert!(!is_attached_agg_id(i32::MAX)); // 华为未附加哨兵 2147483647
    }

    #[test]
    fn is_aggregate_name_识别常见聚合口命名() {
        assert!(is_aggregate_name("Eth-Trunk100"));
        assert!(is_aggregate_name("Port-Channel1"));
        assert!(is_aggregate_name("Bridge-Aggregation2"));
        assert!(is_aggregate_name("bond0"));
        assert!(!is_aggregate_name("GigabitEthernet1/0/1"));
        assert!(!is_aggregate_name("Vlanif10"));
    }

    #[test]
    fn huawei_trunk_if_by_id_仅保留以太聚合() {
        let trunk_ids = HashMap::from([(1u32, Value::Integer(110)), (2, Value::Integer(111))]);
        let types = HashMap::from([(1u32, Value::Integer(1)), (2, Value::Integer(2))]);
        let indexes = HashMap::from([(1u32, Value::Integer(19)), (2, Value::Integer(20))]);
        let if_descr = HashMap::new();
        let by_id = huawei_trunk_if_by_id(&trunk_ids, &types, &indexes, &if_descr);
        assert_eq!(by_id.get(&1), Some(&19));
        // ipTrunk 不纳入以太聚合
        assert!(!by_id.contains_key(&2));
    }

    #[test]
    fn huawei_trunk_if_by_id_无ifindex时按eth_trunk名称兜底() {
        let trunk_ids = HashMap::from([(7u32, Value::Integer(100))]);
        let types = HashMap::new();
        let indexes = HashMap::new();
        let if_descr = HashMap::from([
            (19u32, Value::OctetString(b"Eth-Trunk100".to_vec().into())),
            (20u32, Value::OctetString(b"Eth-Trunk200".to_vec().into())),
        ]);
        let by_id = huawei_trunk_if_by_id(&trunk_ids, &types, &indexes, &if_descr);
        assert_eq!(by_id.get(&7), Some(&19));
    }

    #[test]
    fn if_stack_members_from_仅收聚合口到非聚合口的活跃关系() {
        let aggregators: HashSet<u32> = [19u32, 20].into_iter().collect();
        let if_descr = HashMap::from([
            (3u32, Value::OctetString(b"GE0/0/3".to_vec().into())),
            (4u32, Value::OctetString(b"GE0/0/4".to_vec().into())),
            (19u32, Value::OctetString(b"Eth-Trunk100".to_vec().into())),
            (20u32, Value::OctetString(b"Eth-Trunk110".to_vec().into())),
        ]);
        let entries = HashMap::from([
            ((19u32, 3u32), Value::Integer(1)),  // 收录
            ((19u32, 4u32), Value::Integer(2)),  // 非 active
            ((19u32, 20u32), Value::Integer(1)), // 聚合口互为成员，排除
            ((20u32, 5u32), Value::Integer(1)),  // 成员不在 ifDescr，排除
        ]);
        let members = if_stack_members_from(entries, &aggregators, &if_descr);
        assert_eq!(members.get(&19), Some(&vec![3]));
        assert_eq!(members.len(), 1);
    }

    #[test]
    fn huawei_trunk_members_仅保留有效成员并映射聚合口() {
        let by_id = HashMap::from([(7u32, 19u32)]);
        let valid = HashMap::from([
            ((7u32, 3u32), Value::Integer(1)), // valid
            ((7u32, 4u32), Value::Integer(2)), // invalid
            ((8u32, 5u32), Value::Integer(1)), // 未知 trunk
        ]);
        let members = huawei_trunk_members(&by_id, &valid);
        assert_eq!(members.get(&19), Some(&vec![3]));
        assert_eq!(members.len(), 1);
    }
}
