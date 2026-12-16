//! 5 分钟趋势编排：流量、交换分区、负载、磁盘 IO 与状态推进。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_snmp::{Client, Value as SnmpValue, transport::UdpHandle};
use chrono::{DateTime, Utc};

use super::types::{SnmpSnapshot, SnmpState, TrendResources};
use crate::collect::topology::traffic;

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
    let empty_ifaces = Arc::new(BTreeMap::new());
    let empty_status = Arc::new(BTreeMap::new());
    let prev_ifaces = prev.map_or_else(|| Arc::clone(&empty_ifaces), |p| Arc::new(p.ifaces.clone()));
    let prev_status = prev.map_or_else(|| Arc::clone(&empty_status), |p| Arc::new(p.if_status.clone()));
    let prev_admin = prev.map_or_else(|| Arc::clone(&empty_status), |p| Arc::new(p.if_admin.clone()));
    let cores = resources.cores.take();
    // 三组采集互不依赖：并发下发，避免串行 RTT 叠加；核数已随 CPU 候选取得。
    let (swap, nets_state, load, disk_io) = tokio::join!(
        ucd_swap(client),
        traffic::collect_nets(
            client,
            prev.map(|p| p.ts),
            &prev_ifaces,
            &prev_status,
            &prev_admin,
            now_unix,
        ),
        collect_load(client),
        collect_disk_io(client),
    );
    let (nets, state_ifaces, state_if_status, state_if_admin, state_ts) = nets_state;
    let state_ifaces = Arc::try_unwrap(state_ifaces).unwrap_or_else(|arc| (*arc).clone());
    let state_if_status = Arc::try_unwrap(state_if_status).unwrap_or_else(|arc| (*arc).clone());
    let state_if_admin = Arc::try_unwrap(state_if_admin).unwrap_or_else(|arc| (*arc).clone());
    // 磁盘 IOPS 按上一轮计数差值补齐（diskIO 表缺失时全 None）；
    // 状态始终写本轮全量计数，下一轮差值不依赖本轮匹配结果
    let prev_disk_io = prev.map(|p| &p.disk_io);
    let elapsed_disk = prev.map(|p| now_unix - p.ts).unwrap_or(0);
    let mut disks = resources.disks;
    for disk in &mut disks {
        if let Some((key, cur)) = match_disk_io(&disk.name, &disk_io) {
            let (read_iops, write_iops) = disk_io_iops(
                prev_disk_io.and_then(|io| io.get(key)).copied(),
                cur,
                elapsed_disk,
            );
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
