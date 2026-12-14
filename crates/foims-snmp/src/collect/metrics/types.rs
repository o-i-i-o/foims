//! 趋势状态、采集结果与资源读数类型。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::collect::resource::cpu::CpuCounters;
use crate::collect::topology::traffic::IfaceCounters;
use crate::collect::topology::traffic::NetRate;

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
