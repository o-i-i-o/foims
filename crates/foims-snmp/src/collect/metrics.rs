//! SNMP 趋势指标采集（5 分钟路径）。
//!
//! 资源组（CPU/内存/磁盘/传感器）由调用方经 [`ResourceReader`] 解释
//! profile 采集计划产出（[`read_resources`] 负责读数映射），流量采集
//! 原语平移至 [`crate::collect::topology::traffic`]。本模块保留趋势编排：
//! - 流量差值编排：IF-MIB ifTable + ifXTable（64 位 HC 计数器优先，回落
//!   32 位）经 [`crate::collect::topology::traffic::collect_nets`]，差值
//!   状态 [`SnmpState`] 由调用方自 monitored_hosts.raw_metrics 私有键
//!   `_snmp_state` 读取，采集完成后新状态随 raw_metrics 写回
//!   （差值算不出时状态仍更新，保证下一轮可用）；
//! - 负载/交换分区/逻辑核数：UCD-MIB（未入采集计划，暂留本模块）；
//! - 观测事件纯函数：链路翻动/重启检测；
//! - 上报 JSON 合成（与 AgentReport 同形，前端契约）。
//!
//! 单轮失败容忍：任一指标类采集/解析失败仅该类为空，不影响其他类；
//! monitored_hosts 热列由 upsert 的 COALESCE 保留上一轮旧值。

use std::collections::BTreeMap;

use async_snmp::value::Value as SnmpValue;
use async_snmp::{Client, transport::UdpHandle};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::collect::resource::{IndexCache, ResourceReader};
use crate::collect::topology::traffic;
use crate::core::SnmpReader;
use crate::events::ObsEvent;
use crate::vendor::model::SensorKind;
use foims_models::{
    SNMP_EVENT_DEVICE_REBOOT, SNMP_EVENT_LINK_FLIP, SNMP_SEVERITY_CRITICAL, SNMP_SEVERITY_INFO,
    SNMP_SEVERITY_WARNING,
};

/// 温度传感器类型契约词：与 agent 上报 / ingest / 前端筛温度口径一致。
const SENSOR_KIND_TEMP: &str = "temp";

// 上一轮状态（raw_metrics 私有键 _snmp_state）

// UCD CPU 计数器快照（六个原始分量）：解释器 UCD 计数器候选执行后写回缓存，
// 趋势路径每轮消费进 [`SnmpState`]；失败轮保留上一轮快照。
use crate::collect::resource::cpu::CpuCounters;

// 流量类型与聚合（契约归属 collect/topology/traffic）；仅 net_sums 供下游
// 趋势路径具名调用，类型经字段类型原地可达，不在本模块重复导出。
pub use crate::collect::topology::traffic::net_sums;
use crate::collect::topology::traffic::{IfaceCounters, NetRate};

/// 上一轮 SNMP 采集状态（monitored_hosts.raw_metrics 私有键 `_snmp_state`）。
///
/// 由本版本完整写出与读回；字段缺失视为无效状态直接丢弃，首轮不出差值指标。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SnmpState {
    /// 采集时刻（unix 秒，差值时段分母）
    pub ts: i64,
    pub cpu: Option<CpuCounters>,
    pub ifaces: BTreeMap<String, IfaceCounters>,
    /// 上一轮各网口 ifOperStatus（IF-MIB 编码：1=up/2=down/…），供链路翻动检测
    pub if_status: BTreeMap<String, i32>,
    /// 上一轮各网口 ifAdminStatus，用于 admin-down 降噪标注
    pub if_admin: BTreeMap<String, i32>,
    /// 上一轮 sysUpTime（秒），供重启检测（回退即重启）
    pub last_boot_uptime: Option<i64>,
    /// 上一轮 uptime 来源（"hr"=hrSystemUptime / "sys"=sysUpTime）。两者口径
    /// 不同（主机 vs SNMP agent），来源切换时数值不可比，必须跳过重启判定。
    #[serde(default)]
    pub last_boot_source: Option<String>,
    /// 上一轮采集时刻（unix 秒），供重启估算停机时长与轮询间隔
    pub last_poll_ts: Option<i64>,
    /// 上一轮磁盘 IO 计数（UCD-DISKIO-MIB diskIOReads/diskIOWrites，
    /// 键为 diskIODevice 名）
    #[serde(default)]
    pub disk_io: BTreeMap<String, (u64, u64)>,
}

// 采集结果

/// 单磁盘/文件系统条目（字节；IOPS 由 UCD-DISKIO-MIB 差值补齐，缺失为 None）
pub struct DiskRow {
    /// 磁盘/挂载点显示名（SNMP 侧无独立 mount 概念，二者同源）
    pub name: String,
    pub total: u64,
    pub used: u64,
    /// 读请求速率（次/秒）
    pub read_iops: Option<f64>,
    /// 写请求速率（次/秒）
    pub write_iops: Option<f64>,
}

/// 单传感器读数（报告 JSON sensors 键）
pub struct SensorRow {
    pub label: String,
    /// 传感器类型（报告契约词表：温度固定 "temp"，与 agent 上报口径一致，
    /// ingest/前端按该值筛温度；其余取解释器类型键 voltage/current/…）
    pub kind: String,
    pub value: f64,
    /// 展示单位（rpm/%/℃等），不参与指标聚合。
    pub unit: &'static str,
}

/// 单轮 SNMP 指标采集结果：上报 JSON 明细 + 热列输入 + 写回状态
pub struct SnmpSnapshot {
    pub cpu_usage_pct: Option<f64>,
    /// 逻辑核数（hrProcessorLoad 行数；设备不支持 HOST-RESOURCES 时为 None）
    pub cores: Option<u64>,
    pub load: (Option<f64>, Option<f64>, Option<f64>),
    /// 内存（字节，used = total − available；仅百分比口径时为 None）
    pub mem_total: Option<u64>,
    pub mem_used: Option<u64>,
    /// 内存使用率（%）：total/used 可得时由消费方按字节聚合，仅百分比
    /// 口径（percent 无 total 候选）直接取读数使用率
    pub mem_usage_pct: Option<f64>,
    /// 交换分区（字节；设备未配置/不支持时为 None）
    pub swap_total: Option<u64>,
    pub swap_used: Option<u64>,
    pub disks: Vec<DiskRow>,
    pub sensors: Vec<SensorRow>,
    pub nets: Vec<NetRate>,
    /// 本轮新状态（写回 raw_metrics._snmp_state）
    pub state: SnmpState,
}

// 采集入口

/// 资源组读数（CPU/内存/磁盘/传感器）：由 [`read_resources`] 解释
/// profile 采集计划产出，[`collect`] 与计划外的 nets/load/swap/cores 组装。
pub struct TrendResources {
    /// CPU 使用率（%，多行读数已按族 pick 聚合）
    pub cpu_usage_pct: Option<f64>,
    /// 内存（字节；used 缺失时由 free 推算；仅百分比口径时为 None）
    pub mem_total: Option<u64>,
    pub mem_used: Option<u64>,
    /// 内存使用率（%，仅百分比口径直接取读数；字节口径由消费方聚合）
    pub mem_usage_pct: Option<f64>,
    /// 磁盘行
    pub disks: Vec<DiskRow>,
    /// 传感器行（含温度；max_temp 按 kind == "temp" 筛选）
    pub sensors: Vec<SensorRow>,
    /// 本轮 UCD CPU 计数器结果：`attempted=true` 表示实际执行过计数器候选，
    /// `counters` 仅在成功读取时为 Some。调用方据此决定失败轮是否沿用旧基线。
    pub cpu_counters_attempted: bool,
    pub cpu_counters: Option<CpuCounters>,
    /// generic hrProcessorLoad 候选已取得的逻辑核数，避免重复 walk。
    pub cores: Option<u64>,
}

/// 解释资源组采集计划（每轮全新 [`IndexCache`]，一遍走完；行级缓存仅
/// 单轮内复用），并从缓存取回本轮 UCD CPU 计数器写回状态。
///
/// 实时路径（live/collector.rs）跨轮复用缓存；趋势路径 5 分钟一轮，
/// 无跨轮缓存价值，候选回退语义由解释器保证。
pub async fn read_resources<R: SnmpReader>(
    reader: &ResourceReader<'_, R>,
    cache: &IndexCache,
) -> TrendResources {
    // IndexCache 跨轮复用时，核数观测也必须按轮重新采集。
    cache.clear_hr_processor_cores();
    let cpu_usage_pct = reader
        .cpu()
        .await
        .into_iter()
        .map(|r| r.usage_pct)
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m: f64| m.max(v))));
    // UCD 计数器成功时 CPU 族提前返回，核数仍需按原口径补采一次；若 CPU
    // 族已走过 hrProcessor 候选，这里直接复用其结果，不会重复 walk。
    let cores = reader.ensure_hr_processor_cores().await.filter(|n| *n > 0);
    let (mem_total, mem_used, mem_usage_pct) = match reader.mem().await {
        Some(m) => {
            let used = m.used.or_else(|| {
                m.total
                    .zip(m.free)
                    .map(|(total, free)| total.saturating_sub(free))
            });
            // 仅百分比口径（total 缺失）时读数只有 usage_percent，字节口径
            // 的使用率由消费方按 total/used 聚合
            let pct = if m.total.is_none() {
                m.usage_percent
            } else {
                None
            };
            (m.total, used, pct)
        }
        None => (None, None, None),
    };
    let disks = reader
        .storage()
        .await
        .into_iter()
        .filter_map(|d| {
            let name = d.name.clone().unwrap_or_else(|| d.index.clone());
            // used 缺失时整行丢弃：按 0 计会让面板显示虚假的 0% 使用率
            let total = d.total?;
            let used = d.used?;
            (total > 0).then_some(DiskRow {
                name,
                total,
                used,
                read_iops: None,
                write_iops: None,
            })
        })
        .collect();
    let mut sensors: Vec<SensorRow> = reader
        .sensors()
        .await
        .into_iter()
        .map(|s| SensorRow {
            label: s.name.clone().unwrap_or_else(|| s.index.clone()),
            kind: sensor_kind_key(s.kind),
            value: s.value,
            unit: s.unit,
        })
        .collect();
    // 趋势温度：多数 profile 仅声明 temp 族（无 sensors），须单独读取并合并；
    // generic 的 sensors 已含温度类型，同标签不重复追加
    let mut seen_temp: std::collections::BTreeSet<String> = sensors
        .iter()
        .filter(|s| s.kind == SENSOR_KIND_TEMP)
        .map(|s| s.label.clone())
        .collect();
    for t in reader.temp().await {
        let label = t.name.clone().unwrap_or_else(|| t.index.clone());
        if seen_temp.insert(label.clone()) {
            sensors.push(SensorRow {
                label,
                kind: SENSOR_KIND_TEMP.to_string(),
                value: t.celsius,
                unit: "℃",
            });
        }
    }
    let (cpu_counters_attempted, cpu_counters) = cache.take_cpu_counter_result();
    TrendResources {
        cpu_usage_pct,
        mem_total,
        mem_used,
        mem_usage_pct,
        disks,
        sensors,
        cpu_counters_attempted,
        cpu_counters,
        cores,
    }
}

/// 传感器类型 → 报告契约词表：温度固定 "temp"（与 agent 上报一致，
/// ingest/前端按该值筛温度），其余取解释器类型键。
fn sensor_kind_key(kind: SensorKind) -> String {
    if kind == SensorKind::Temperature {
        SENSOR_KIND_TEMP.to_string()
    } else {
        kind.key().to_string()
    }
}

/// 采集单台设备计划外指标（流量/负载/交换分区/核数）并组装快照。
///
/// `resources` 为 [`read_resources`] 产出的资源组读数；`prev` 为上一轮
/// 状态（无历史时传 None，首轮差值指标为 None 但状态照常写入）；
/// `now` 为本轮采集时刻（状态时间戳与报告 collected_at 同源）。
pub async fn collect(
    client: &Client<UdpHandle>,
    mut resources: TrendResources,
    prev: Option<&SnmpState>,
    now: DateTime<Utc>,
) -> SnmpSnapshot {
    let now_unix = now.timestamp();
    // 上一轮状态切片注入流量差值编排（首轮 prev=None，差值指标为 None）
    let empty_ifaces = BTreeMap::new();
    let empty_status = BTreeMap::new();
    let cores = resources.cores.take();
    // 三组采集互不依赖：并发下发，避免串行 RTT 叠加；核数已随 CPU 候选取得。
    let (swap, nets_state, load, disk_io) = tokio::join!(
        ucd_swap(client),
        traffic::collect_nets(
            client,
            prev.map(|p| p.ts),
            prev.map_or(&empty_ifaces, |p| &p.ifaces),
            prev.map_or(&empty_status, |p| &p.if_status),
            prev.map_or(&empty_status, |p| &p.if_admin),
            now_unix,
        ),
        collect_load(client),
        collect_disk_io(client),
    );
    let (nets, state_ifaces, state_if_status, state_if_admin, state_ts) = nets_state;
    // 磁盘 IOPS 按上一轮计数差值补齐（diskIO 表缺失时全 None）；
    // 状态始终写本轮全量计数，下一轮差值不依赖本轮匹配结果
    let prev_disk_io = prev.map(|p| p.disk_io.clone()).unwrap_or_default();
    let elapsed_disk = prev.map(|p| now_unix - p.ts).unwrap_or(0);
    let mut disks = resources.disks;
    for disk in &mut disks {
        if let Some((key, cur)) = match_disk_io(&disk.name, &disk_io) {
            let (read_iops, write_iops) =
                disk_io_iops(prev_disk_io.get(key).copied(), cur, elapsed_disk);
            disk.read_iops = read_iops;
            disk.write_iops = write_iops;
        }
    }
    // 计数器读取失败时不能用 None 覆盖上一轮基线，否则下一轮又变成“首轮播种”；
    // 未执行计数器候选（非 UCD profile）才允许保持 None。
    let cpu_state = match resources.cpu_counters {
        Some(current) => Some(current),
        None if resources.cpu_counters_attempted => prev.and_then(|p| p.cpu),
        None => None,
    };
    // ifTable 失败时 state_ts 停留在上一轮，轮询时间也必须保留，否则下次
    // 重启检测的 gap 会漏掉失败轮覆盖的时间。
    let last_poll_ts = if state_ts == now_unix {
        Some(now_unix)
    } else {
        prev.and_then(|p| p.last_poll_ts).or(Some(now_unix))
    };

    SnmpSnapshot {
        cpu_usage_pct: resources.cpu_usage_pct,
        cores,
        load,
        mem_total: resources.mem_total,
        mem_used: resources.mem_used,
        mem_usage_pct: resources.mem_usage_pct,
        swap_total: swap.0,
        swap_used: swap.1,
        disks,
        sensors: resources.sensors,
        nets,
        state: SnmpState {
            ts: state_ts,
            cpu: cpu_state,
            ifaces: state_ifaces,
            if_status: state_if_status,
            if_admin: state_if_admin,
            // 重启检测所需的 sysUpTime 由调用方（snmp_poll 读 system 组）回填
            last_boot_uptime: None,
            last_boot_source: None,
            last_poll_ts,
            disk_io,
        },
    }
}

// 纯函数（差值/归一/聚合，单测覆盖）

/// UCD-DISKIO-MIB diskIOTable 采集：设备名 + 读/写请求计数三列并发
/// walk，按设备名归并；表缺失（无 UCD-DISKIO）时返回空映射。
async fn collect_disk_io(client: &Client<UdpHandle>) -> BTreeMap<String, (u64, u64)> {
    let (devices, reads, writes) = tokio::join!(
        crate::collect::walk::walk_index_value_map(
            client,
            crate::core::oids::ucd_disk_io_device(),
            "log.device.snmp.resource_walk_failed",
        ),
        crate::collect::walk::walk_index_value_map(
            client,
            crate::core::oids::ucd_disk_io_reads(),
            "log.device.snmp.resource_walk_failed",
        ),
        crate::collect::walk::walk_index_value_map(
            client,
            crate::core::oids::ucd_disk_io_writes(),
            "log.device.snmp.resource_walk_failed",
        ),
    );
    devices
        .into_iter()
        .filter_map(|(idx, value)| {
            let name = value.as_str()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let reads = reads.get(&idx).and_then(|v| v.as_u64())?;
            let writes = writes.get(&idx).and_then(|v| v.as_u64())?;
            Some((name, (reads, writes)))
        })
        .collect()
}

/// 把 diskIODevice 名匹配到磁盘行显示名（纯函数）：diskIO 设备名
/// （如 `sda`/`nvme0n1`）按 basename 对齐磁盘行（hrStorage 名多为
/// `/dev/sda`/挂载路径），命中返回 (设备名, 计数)。
fn match_disk_io<'a>(
    disk_name: &str,
    io: &'a BTreeMap<String, (u64, u64)>,
) -> Option<(&'a String, (u64, u64))> {
    let basename = disk_name.rsplit('/').next();
    io.iter()
        .find(|(key, _)| basename == Some(key.as_str()))
        .or_else(|| io.iter().find(|(key, _)| disk_name.contains(key.as_str())))
        .map(|(key, counters)| (key, *counters))
}

/// 磁盘 IOPS 差值（纯函数）：上一轮计数缺失/回绕/间隔非正 → None。
fn disk_io_iops(
    prev: Option<(u64, u64)>,
    cur: (u64, u64),
    elapsed_secs: i64,
) -> (Option<f64>, Option<f64>) {
    let Some((prev_reads, prev_writes)) = prev else {
        return (None, None);
    };
    if elapsed_secs <= 0 || cur.0 < prev_reads || cur.1 < prev_writes {
        return (None, None);
    }
    let secs = elapsed_secs as f64;
    (
        Some((cur.0 - prev_reads) as f64 / secs),
        Some((cur.1 - prev_writes) as f64 / secs),
    )
}

/// 内存使用率（%）：total 缺失/为 0 → None，结果钳制 [0, 100]。
pub fn mem_usage_pct(mem: Option<(u64, u64)>) -> Option<f64> {
    let (total, used) = mem?;
    if total == 0 {
        return None;
    }
    Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// 磁盘使用率（%）：各盘 used/total 取最大值，无有效项 → None。
pub fn disk_usage_pct(disks: &[DiskRow]) -> Option<f64> {
    disks
        .iter()
        .filter(|d| d.total > 0)
        .map(|d| (d.used as f64 / d.total as f64 * 100.0).clamp(0.0, 100.0))
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}

/// 最高温度：kind == "temp" 的传感器中取最大，无有效读数 → None
///（电压/风扇等其他类型不参与温度口径）。
pub fn max_temp(sensors: &[SensorRow]) -> Option<f64> {
    sensors
        .iter()
        .filter(|s| s.kind == SENSOR_KIND_TEMP)
        .map(|s| s.value)
        .filter(|v| v.is_finite())
        .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |m| m.max(v))))
}

/// 重启判定的最小上机时长（秒）：上一轮 uptime 低于此值时不据此判重启
/// （刚上线/采集初期满载时钟不具参考性）。
const REBOOT_MIN_PREV_UPTIME_SECS: i64 = 300;

/// TimeTicks 32 位回绕上限（秒）：`u32::MAX` 百分之一秒 ≈ 497 天。
/// 回绕时本轮 uptime 会远小于上轮，若上轮已接近该上限则按回绕忽略，
/// 不误报重启（审计一 低-#）。
const SYSUPTIME_WRAP_SECS: i64 = u32::MAX as i64 / 100;
/// 判定回绕的容差：上轮 uptime 距回绕点不足一个轮询间隔量级时即视为回绕。
const SYSUPTIME_WRAP_MARGIN_SECS: i64 = 3600;

/// 基于上一轮与本轮 ifOperStatus 比对，检出链路翻动（up↔down）事件（纯函数）。
///
/// - 基线：`prev.if_status` 为空（首轮/旧数据）时不发事件；
/// - 方向：本轮 1=up、2=down 区分文案，其余编码归为 `changed`；
/// - 降噪：admin-down（ifAdminStatus=2）导致的 oper down 标注 `admin_down=true`
///   并降为 info（管理员主动关停不视为故障）；非 admin-down 的 down 为 critical，
///   up 恢复为 info。
pub fn detect_link_flips(
    prev: &SnmpState,
    cur_status: &BTreeMap<String, i32>,
    cur_admin: &BTreeMap<String, i32>,
) -> Vec<ObsEvent> {
    let mut events = Vec::new();
    // 空集表示本轮 ifTable 未采到数据（walk 抖动/设备异常），与「接口全部
    // 消失」不可区分；此时跳过 vanished 补报，避免整表误报 down
    if prev.if_status.is_empty() || cur_status.is_empty() {
        return events;
    }
    for (iface, &cur) in cur_status {
        let Some(&old) = prev.if_status.get(iface) else {
            continue;
        };
        if old == cur {
            continue;
        }
        let direction = match cur {
            1 => "up",
            2 => "down",
            _ => "changed",
        };
        let admin_down = cur == 2 && cur_admin.get(iface) == Some(&2);
        let severity = if direction == "up" || admin_down {
            SNMP_SEVERITY_INFO
        } else {
            SNMP_SEVERITY_CRITICAL
        };
        events.push(ObsEvent::new(
            SNMP_EVENT_LINK_FLIP,
            Some(iface.clone()),
            severity,
            json!({ "direction": direction, "admin_down": admin_down }),
        ));
    }
    // 接口消失补报：上轮 up 而本轮 ifTable 不再报告该接口（板卡拔出/
    // 子接口删除），标 vanished 并取 info 控制告警面
    for (iface, &old) in &prev.if_status {
        if old == 1 && !cur_status.contains_key(iface) {
            events.push(ObsEvent::new(
                SNMP_EVENT_LINK_FLIP,
                Some(iface.clone()),
                SNMP_SEVERITY_INFO,
                json!({ "direction": "down", "vanished": true }),
            ));
        }
    }
    events
}

/// 基于 sysUpTime 回退检出设备重启（纯函数）。
///
/// `prev_uptime`/`cur_uptime` 为秒；本轮 < 上轮且上轮 > 300s 时判为重启，
/// 估算停机时长 = 轮询间隔 `gap_secs` − 当前 uptime（负值钳 0）。
pub fn detect_reboot(
    prev_uptime: Option<i64>,
    cur_uptime: Option<i64>,
    gap_secs: i64,
) -> Option<ObsEvent> {
    let (prev, cur) = match (prev_uptime, cur_uptime) {
        (Some(p), Some(c)) => (p, c),
        _ => return None,
    };
    if cur >= prev || prev <= REBOOT_MIN_PREV_UPTIME_SECS {
        return None;
    }
    // 32 位 TimeTicks 回绕：上轮接近上限、本轮回到小值，属正常回绕而非重启
    if prev >= SYSUPTIME_WRAP_SECS - SYSUPTIME_WRAP_MARGIN_SECS {
        return None;
    }
    let downtime = (gap_secs - cur).max(0);
    Some(ObsEvent::new(
        SNMP_EVENT_DEVICE_REBOOT,
        None,
        SNMP_SEVERITY_WARNING,
        json!({ "downtime": format_secs(downtime), "downtime_secs": downtime }),
    ))
}

/// 秒数格式化为 `Xh Ym Zs`（供重启通知文案 uptime 回退后估算停机时长）。
fn format_secs(secs: i64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h}h {m}m {s}s")
}

/// Linux sysDescr 解析（uname 风格）：`Linux <主机名> <内核版本> <编译信息…> <架构>`，
/// 取第 3 段为内核版本、末段为架构；仅识别 `Linux ` 前缀（网络设备描述串
/// 格式各异不解析），返回 (kernel, arch)。
pub fn parse_linux_sysdescr(descr: &str) -> Option<(String, String)> {
    let tokens: Vec<&str> = descr.split_whitespace().collect();
    if tokens.first() == Some(&"Linux") && tokens.len() >= 4 {
        return Some((tokens[2].to_string(), tokens[tokens.len() - 1].to_string()));
    }
    None
}

/// hrSystemDate（HOST-RESOURCES-MIB，DateAndTime 八位串）解析并计算
/// 与服务器时间的偏差秒数（纯函数）。
///
/// DateAndTime 编码：年(2B, 网络序) 月 日 时 分 秒 分秒 [方向 时 分]，
/// 后三字节（时区）可选：8 字节视为 UTC，11 字节按携带的时区偏移解析。
/// 解析失败（长度非法/字段越界）返回 None。设备时钟可解析是偏差判断的
/// 前提；NTP 状态 OID 需真机核对，首版不做。
pub fn hr_system_date_offset_secs(bytes: &[u8], server_now: DateTime<Utc>) -> Option<i32> {
    if bytes.len() != 8 && bytes.len() != 11 {
        return None;
    }
    let year = u16::from_be_bytes([bytes[0], bytes[1]]);
    let month = i32::from(bytes[2]);
    let day = i32::from(bytes[3]);
    let hour = i32::from(bytes[4]);
    let minute = i32::from(bytes[5]);
    let second = i32::from(bytes[6]);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // 时区偏移（秒）：11 字节时方向 '+'/'-'，偏移 = 时×3600 + 分×60；
    // 8 字节（无时区）视为设备报 UTC
    let tz_offset: i32 = if bytes.len() == 11 {
        let sign = match bytes[7] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        sign * (i32::from(bytes[8]) * 3600 + i32::from(bytes[9]) * 60)
    } else {
        0
    };
    let local = chrono::NaiveDate::from_ymd_opt(i32::from(year), month as u32, day as u32)?
        .and_hms_opt(hour as u32, minute as u32, second as u32)?;
    // 设备本地时间 − 时区偏移 = 设备 UTC；偏差 = 设备 UTC − 服务器 UTC
    let device_utc = local.and_utc().timestamp() - i64::from(tz_offset);
    i32::try_from(device_utc - server_now.timestamp()).ok()
}

/// UCD 交换分区：memTotalSwap(4.3)/memAvailSwap(4.4)，KB → 字节；
/// 未配置（total=0）或不支持 → (None, None)。
async fn ucd_swap(client: &Client<UdpHandle>) -> (Option<u64>, Option<u64>) {
    let Some(total_kb) = get_nonneg_scalar(client, crate::core::oids::ucd_mem_total_swap()).await
    else {
        return (None, None);
    };
    let Some(avail_kb) = get_nonneg_scalar(client, crate::core::oids::ucd_mem_avail_swap()).await
    else {
        return (None, None);
    };
    if total_kb == 0 {
        return (None, None);
    }
    let total = total_kb.saturating_mul(1024);
    let used = total_kb.saturating_sub(avail_kb).saturating_mul(1024);
    (Some(total), Some(used))
}

/// 负载：GET laLoad.1/2/3（字符串形式浮点），解析失败容忍缺失
async fn collect_load(client: &Client<UdpHandle>) -> (Option<f64>, Option<f64>, Option<f64>) {
    let load1 = get_f64_string(client, crate::core::oids::ucd_la_load(1)).await;
    let load5 = get_f64_string(client, crate::core::oids::ucd_la_load(2)).await;
    let load15 = get_f64_string(client, crate::core::oids::ucd_la_load(3)).await;
    (load1, load5, load15)
}

// 采集工具函数

/// 整数值提取：Integer32 优先，其次无符号类型（Gauge/Counter），负值
/// 由调用方语义处理
fn int_value(v: &SnmpValue) -> Option<i64> {
    if let Some(i) = v.as_i32() {
        return Some(i64::from(i));
    }
    v.as_u64().and_then(|u| i64::try_from(u).ok())
}

/// 非负标量 GET（UCD 内存/交换分区，KB）
async fn get_nonneg_scalar(client: &Client<UdpHandle>, oid_val: async_snmp::Oid) -> Option<u64> {
    let resp = client.get(&oid_val).await.ok()?;
    let vb = resp.varbinds.first()?;
    if vb.value.is_exception() {
        return None;
    }
    int_value(&vb.value)?.try_into().ok()
}

/// 字符串标量 GET 后解析浮点（UCD laLoad 为字符串形式）
async fn get_f64_string(client: &Client<UdpHandle>, oid_val: async_snmp::Oid) -> Option<f64> {
    let resp = client.get(&oid_val).await.ok()?;
    let vb = resp.varbinds.first()?;
    if vb.value.is_exception() {
        return None;
    }
    vb.value.as_str()?.trim().parse::<f64>().ok()
}

// 上报 JSON 合成

/// 报告静态段：设备身份 + 系统组信息（每轮采集内不变，单独成参避免
/// build_report_json 参数膨胀）。
pub struct SnmpReportBase<'a> {
    pub machine_id: &'a str,
    pub hostname: &'a str,
    pub os: Option<&'a str>,
    pub kernel: Option<&'a str>,
    pub arch: Option<&'a str>,
    pub uptime_secs: Option<i64>,
}

/// 合成与 AgentReport 同形的上报 JSON（前端主机详情弹窗无需改动即可
/// 渲染；agent_version 缺省、kernel/arch 非联网设备侧不可得字段置 null，
/// 前端回落 "-"）。附加私有键 `_snmp_state` 随 raw_metrics 持久化，
/// 供下一轮差值计算（前端忽略未知键）。
pub fn build_report_json(
    base: &SnmpReportBase<'_>,
    snap: &SnmpSnapshot,
    now: DateTime<Utc>,
) -> Value {
    let (load1, load5, load15) = snap.load;
    json!({
        "machine_id": base.machine_id,
        "hostname": base.hostname,
        "collected_at": now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "system": {
            "os": base.os,
            "kernel": base.kernel,
            "arch": base.arch,
            "uptime_secs": base.uptime_secs,
        },
        "cpu": {
            "usage_pct": snap.cpu_usage_pct,
            "cores": snap.cores,
            "load1": load1,
            "load5": load5,
            "load15": load15,
        },
        "memory": {
            "total": snap.mem_total,
            "used": snap.mem_used,
            "swap_total": snap.swap_total,
            "swap_used": snap.swap_used,
        },
        "disks": snap.disks.iter().map(|d| json!({
            "device": d.name,
            "mount": d.name,
            "total": d.total,
            "used": d.used,
            "read_iops": d.read_iops,
            "write_iops": d.write_iops,
            "util_pct": Value::Null,
        })).collect::<Vec<Value>>(),
        "nets": snap.nets.iter().map(|n| json!({
            "iface": n.iface,
            "rx_bps": n.rx_bps,
            "tx_bps": n.tx_bps,
            "status": n.status,
            "admin_status": n.admin_status,
            "speed_mbps": n.speed_mbps,
            "errors": {
                "in": n.err_in_delta,
                "out": n.err_out_delta,
                "in_discards": n.disc_in_delta,
                "out_discards": n.disc_out_delta,
            },
            // 包级速率与队列长度（缺失为 null，消费方按需展示）
            "packets": {
                "in_pps": n.pkts_in_pps,
                "out_pps": n.pkts_out_pps,
                "unknown_protos": n.unknown_protos_delta,
            },
            "out_qlen": n.out_qlen,
        })).collect::<Vec<Value>>(),
        "sensors": snap.sensors.iter().map(|s| json!({
            "label": s.label,
            "kind": s.kind,
            "value": s.value,
            "unit": s.unit,
        })).collect::<Vec<Value>>(),
        "_snmp_state": snap.state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hr_system_date_偏差解析() {
        use chrono::TimeZone;
        // 2026-12-10 12:00:00 +08:00（11 字节带时区），服务器同时刻 UTC → 偏差 0
        let server = chrono::Utc.with_ymd_and_hms(2026, 12, 10, 4, 0, 0).unwrap();
        let bytes: [u8; 11] = [0x07, 0xEA, 12, 10, 12, 0, 0, b'+', 8, 0, 0];
        assert_eq!(hr_system_date_offset_secs(&bytes, server), Some(0));
        // 设备慢 5 分钟 → 偏差 -300s
        let slow: [u8; 11] = [0x07, 0xEA, 12, 10, 11, 55, 0, b'+', 8, 0, 0];
        assert_eq!(hr_system_date_offset_secs(&slow, server), Some(-300));
        // 8 字节无时区视为 UTC
        let no_tz: [u8; 8] = [0x07, 0xEA, 12, 10, 4, 0, 0, 0];
        assert_eq!(hr_system_date_offset_secs(&no_tz, server), Some(0));
        // 非法输入：长度越界 / 月份 0 / 时区方向未知
        assert_eq!(hr_system_date_offset_secs(&bytes[..7], server), None);
        let bad_month: [u8; 8] = [0x07, 0xEA, 0, 10, 4, 0, 0, 0];
        assert_eq!(hr_system_date_offset_secs(&bad_month, server), None);
        let bad_tz: [u8; 11] = [0x07, 0xEA, 12, 10, 12, 0, 0, b'x', 8, 0, 0];
        assert_eq!(hr_system_date_offset_secs(&bad_tz, server), None);
    }

    #[test]
    fn 使用率聚合_内存磁盘温度() {
        assert_eq!(mem_usage_pct(None), None);
        assert_eq!(mem_usage_pct(Some((0, 100))), None, "total=0 应为 None");
        assert_eq!(mem_usage_pct(Some((1000, 250))), Some(25.0));
        assert_eq!(mem_usage_pct(Some((1000, 2000))), Some(100.0), "越界钳制");
        let disks = vec![
            DiskRow {
                name: "a".into(),
                total: 1000,
                used: 100,
                read_iops: None,
                write_iops: None,
            },
            DiskRow {
                name: "b".into(),
                total: 2000,
                used: 1000,
                read_iops: None,
                write_iops: None,
            },
            DiskRow {
                name: "c".into(),
                total: 0,
                used: 500,
                read_iops: None,
                write_iops: None,
            },
        ];
        assert_eq!(disk_usage_pct(&disks), Some(50.0));
        assert_eq!(disk_usage_pct(&[]), None);
        let sensors = vec![
            SensorRow {
                label: "a".into(),
                kind: "temp".into(),
                value: 45.0,
                unit: "℃",
            },
            SensorRow {
                label: "b".into(),
                kind: "temp".into(),
                value: 62.5,
                unit: "℃",
            },
            // 非温度类型不参与 max_temp 温度口径
            SensorRow {
                label: "c".into(),
                kind: "voltage".into(),
                value: 120.0,
                unit: "V",
            },
        ];
        assert_eq!(max_temp(&sensors), Some(62.5));
        assert_eq!(max_temp(&[]), None);
    }

    #[test]
    fn 状态反序列化_完整解析与缺字段丢弃() {
        let full = r#"{"ts":1000,"cpu":{"values":[10,null,null,8,null,null]},"ifaces":{"eth0":{"in_octets":1,"out_octets":2}},"if_status":{},"if_admin":{},"last_boot_uptime":null,"last_poll_ts":null}"#;
        let state: SnmpState = serde_json::from_str(full).unwrap_or_default();
        assert_eq!(state.ts, 1000);
        assert_eq!(
            state.cpu,
            Some(CpuCounters {
                values: [Some(10), None, None, Some(8), None, None]
            })
        );
        assert_eq!(state.ifaces.get("eth0").map(|c| c.in_octets), Some(1));
        // 字段缺失即视为无效状态，不再按 default 降级
        assert!(serde_json::from_str::<SnmpState>(r#"{"ts":1000}"#).is_err());
        assert!(serde_json::from_str::<SnmpState>("{}").is_err());
    }

    #[test]
    fn 上报json合成_与agent同形且含状态() {
        let snap = SnmpSnapshot {
            cpu_usage_pct: Some(12.5),
            cores: Some(8),
            load: (Some(0.5), Some(0.4), Some(0.3)),
            mem_total: Some(1000),
            mem_used: Some(250),
            mem_usage_pct: None,
            swap_total: None,
            swap_used: None,
            disks: vec![DiskRow {
                name: "/".into(),
                total: 1000,
                used: 100,
                read_iops: None,
                write_iops: None,
            }],
            sensors: vec![SensorRow {
                label: "coretemp".into(),
                kind: "temp".into(),
                value: 54.0,
                unit: "℃",
            }],
            nets: vec![NetRate {
                iface: "eth0".into(),
                rx_bps: None,
                tx_bps: Some(8000.0),
                status: Some("up".into()),
                err_in_delta: Some(3),
                ..Default::default()
            }],
            state: SnmpState {
                ts: 1728,
                cpu: Some(CpuCounters {
                    values: [Some(10), None, None, Some(8), None, None],
                }),
                ifaces: BTreeMap::new(),
                ..Default::default()
            },
        };
        let now = Utc::now();
        let base = SnmpReportBase {
            machine_id: "snmp:1",
            hostname: "dev-01",
            os: Some("Linux dev 5.9"),
            kernel: Some("5.9.0"),
            arch: Some("x86_64"),
            uptime_secs: Some(3600),
        };
        let report = build_report_json(&base, &snap, now);
        // 前端渲染依赖键存在
        assert_eq!(report["machine_id"], "snmp:1");
        assert_eq!(report["hostname"], "dev-01");
        assert_eq!(report["system"]["os"], "Linux dev 5.9");
        assert_eq!(report["system"]["kernel"], "5.9.0");
        assert_eq!(report["system"]["arch"], "x86_64");
        assert_eq!(report["cpu"]["usage_pct"], 12.5);
        assert_eq!(report["cpu"]["cores"], 8);
        assert_eq!(report["memory"]["used"], 250);
        assert_eq!(report["disks"][0]["total"], 1000);
        assert!(report["disks"][0]["util_pct"].is_null());
        assert_eq!(report["nets"][0]["tx_bps"], 8000.0);
        assert_eq!(report["nets"][0]["status"], "up");
        assert_eq!(report["nets"][0]["errors"]["in"], 3);
        assert_eq!(report["sensors"][0]["kind"], "temp");
        assert_eq!(report["sensors"][0]["value"], 54.0);
        assert_eq!(report["_snmp_state"]["cpu"]["values"][0], 10);
        assert!(report["collected_at"].is_string());
    }

    fn state_with_status(pairs: &[(&str, i32)]) -> SnmpState {
        let mut s = SnmpState::default();
        for (k, v) in pairs {
            s.if_status.insert((*k).to_string(), *v);
        }
        s
    }

    #[test]
    fn 链路翻动_基线不发事件与方向区分() {
        let prev = SnmpState::default();
        let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
        let admin: BTreeMap<String, i32> = BTreeMap::new();
        assert!(detect_link_flips(&prev, &cur, &admin).is_empty());

        // 上一轮 up(1)，本轮 down(2) 且 admin up(1)
        let prev = state_with_status(&[("ge0/1", 1)]);
        let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
        let admin: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
        let events = detect_link_flips(&prev, &cur, &admin);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "link_flip");
        assert_eq!(events[0].severity, "critical");
        assert_eq!(events[0].detail["direction"], "down");
        assert_eq!(events[0].detail["admin_down"], false);

        let prev = state_with_status(&[("ge0/1", 2)]);
        let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 1)].into_iter().collect();
        let events = detect_link_flips(&prev, &cur, &BTreeMap::new());
        assert_eq!(events[0].severity, "info");
        assert_eq!(events[0].detail["direction"], "up");
    }

    #[test]
    fn 链路翻动_admin_down降噪为info() {
        // oper down(2) 且 admin down(2)
        let prev = state_with_status(&[("ge0/1", 1)]);
        let cur: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
        let admin: BTreeMap<String, i32> = [("ge0/1".to_string(), 2)].into_iter().collect();
        let events = detect_link_flips(&prev, &cur, &admin);
        assert_eq!(events[0].severity, "info");
        assert_eq!(events[0].detail["admin_down"], true);
    }

    #[test]
    fn 重启检测_回退与边界() {
        assert!(detect_reboot(None, Some(100), 300).is_none());
        assert!(detect_reboot(Some(1000), None, 300).is_none());
        assert!(detect_reboot(Some(1000), Some(1300), 300).is_none());
        // 上一轮 uptime 200s 未过 REBOOT_MIN_PREV_UPTIME_SECS 门槛
        assert!(detect_reboot(Some(200), Some(50), 300).is_none());
        // 回退：上轮 3600s、本轮 60s、间隔 300s → 停机 = 300-60 = 240s
        let ev = detect_reboot(Some(3600), Some(60), 300).unwrap_or_else(|| panic!("应检出重启"));
        assert_eq!(ev.event_type, "device_reboot");
        assert_eq!(ev.detail["downtime_secs"], 240);
        let ev = detect_reboot(Some(3600), Some(300), 100).unwrap_or_else(|| panic!("应检出重启"));
        assert_eq!(ev.detail["downtime_secs"], 0);
        // 32 位 TimeTicks 回绕：上轮接近 497 天上限、本轮回到小值 → 非重启
        assert!(detect_reboot(Some(SYSUPTIME_WRAP_SECS - 10), Some(60), 300).is_none());
    }

    #[test]
    fn linux_sysdescr解析_主机命中与设备不命中() {
        let (kernel, arch) = parse_linux_sysdescr(
            "Linux oi-io-Precision-3551 7.3.0-10-generic #10-Ubuntu SMP PREEMPT_DYNAMIC Thu Oct 22 07:35:54 UTC 2026 x86_64",
        )
        .unwrap_or_else(|| panic!("uname 风格描述串应解析"));
        assert_eq!(kernel, "7.3.0-10-generic");
        assert_eq!(arch, "x86_64");
        assert_eq!(
            parse_linux_sysdescr("Linux dev 5.9"),
            None,
            "段数不足不解析"
        );
        // 网络设备/Windows 描述串不识别
        assert!(parse_linux_sysdescr("Cisco IOS Software, Version 15.2").is_none());
        assert!(parse_linux_sysdescr("Microsoft Windows Version 10.0 Build 17763").is_none());
        assert!(parse_linux_sysdescr("").is_none());
    }
}
