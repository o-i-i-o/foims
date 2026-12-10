//! SNMP 设备轮询采集（设计 docs/agent-design.md「SNMP 设备纳入主机监控」）。
//!
//! 周期任务：扫描 devices 表中已配置 SNMP 凭据（community/username）且带
//! 管理 IP 的设备，逐台采集并 upsert 为 `source='snmp'` 的 monitored_hosts 行：
//! - machine_id 合成 `snmp:{device_id}`，与 agent 机器指纹命名空间隔离；
//! - 无上报令牌：agent 上报路径凭共享注册令牌 + machine_id 查行，天然隔离；
//! - 设备删除时 monitored_hosts 行经 device_id 外键级联清理。
//!
//! 采集范围：MIB-II 系统组（sysObjectID/sysName/sysDescr）+ 设备识别
//! （[`foims_snmp::vendor::identify`]，profile 采集计划直接进解释器）+
//! 主机开机时长（hrSystemUptime 优先，回落 sysUpTime）+ 性能指标：
//! CPU/内存/磁盘/温度/传感器走 [`foims_snmp::collect::resource::ResourceReader`]，
//! 流量/负载/交换分区留 [`foims_snmp::collect::metrics`]。

use std::sync::Arc;
use std::time::Instant;

use async_snmp::transport::UdpHandle;
use async_snmp::{Client, Oid};
use chrono::Utc;
use serde_json::Value as JsonValue;
use sqlx::PgPool;
use tokio::sync::Semaphore;

use foims_snmp::collect::metrics as snmp_metrics;
use foims_snmp::collect::resource::IndexCache;
use foims_snmp::collect::topology::etherlike;
use foims_snmp::core::counter::{CounterDelta, low_rate_counter_delta, max_pps_from_bps};
use foims_snmp::core::{DeviceForSnmp, format_snmp_error, truncate_to_column_width};
use foims_snmp::events::record_events;
use foims_snmp::vendor;

use crate::metrics_aggregator::MetricsAggregator;

/// 单轮轮询的最大并发设备数：避免大量离线设备同时超时拖垮运行时
const POLL_CONCURRENCY: usize = 8;
/// hostname 入库截断宽度（与 ingest 文本校验上限对齐）。os 不对齐 ingest：
/// monitored_hosts 的 hostname/os 均为 TEXT 列无列宽约束，ingest 的 128 是
/// 上报路径的业务校验口径（超限拒绝），SNMP 路径 sysDescr 典型可达 200+
/// 字符（如华为 VRP 描述串），入库上限仅作异常超长文本的兜底
const MAX_HOSTNAME_LEN: usize = 255;
const MAX_OS_LEN: usize = 512;

/// SNMP 采集设备行：SNMP 配置（复用 foims-resource 的 DeviceForSnmp）+ 管理地址。
#[derive(Debug, sqlx::FromRow)]
pub(crate) struct SnmpDeviceRow {
    #[sqlx(flatten)]
    pub(crate) device: DeviceForSnmp,
    /// 设备首个网口 IP（host() 文本形式，IPv6 不含方括号）
    pub(crate) ip: String,
    /// 实时流量采集端口名（device_interfaces.monitored；未配置时为 None，
    /// 由采集器回落探测结果首端口）
    pub(crate) monitor_if: Option<String>,
    /// 对应 `monitored_hosts` 行 id（告警 episode 主体；基线行缺失时为 None）
    pub(crate) host_id: Option<uuid::Uuid>,
}

/// 单台设备本轮 SNMP 采集结果（MIB-II 系统组）。
struct SnmpSysInfo {
    /// sysObjectID（识别入口）
    object_id: Option<Oid>,
    /// sysName（trim 后为空时回落设备名，由调用方处理）
    hostname: Option<String>,
    /// sysDescr（设备描述串）
    os: Option<String>,
    /// 主机开机时长换算秒（hrSystemUptime 优先，回落 sysUpTime）
    uptime_secs: Option<i64>,
    /// uptime 来源（"hr"/"sys"）：来源切换时数值不可比，跳过重启判定
    uptime_source: Option<&'static str>,
    /// 设备时间偏差秒（hrSystemDate − 服务器时间；不可解析为 None，F5）
    time_offset_secs: Option<i32>,
}

/// 单轮 SNMP 轮询入口：采集全部已配置设备并 upsert `monitored_hosts`（source='snmp'）行，
/// 返回 (成功台数, 失败台数)。
///
/// `metrics` 为降采样聚合器喂料口：本路径 5 分钟一次喂入趋势层。实时开启时
/// 秒级实时路径与本路径共用同一键集（实时侧 disk 恒 null 占位，见 live_poll），
/// 指纹一致不拆桶；实时关闭时本路径是唯一喂料来源。
pub async fn poll_all(
    pool: &PgPool,
    interval_secs: u64,
    metrics: Arc<MetricsAggregator>,
) -> (usize, usize) {
    let devices = match load_snmp_devices(pool).await {
        Ok(d) => d,
        Err(e) => {
            foims_common::log_error!("log.task.agent_snmp_poll_failed", error = e);
            return (0, 0);
        }
    };
    if devices.is_empty() {
        return (0, 0);
    }

    let semaphore = Arc::new(Semaphore::new(POLL_CONCURRENCY));
    let mut tasks = tokio::task::JoinSet::new();
    for row in devices {
        let semaphore = semaphore.clone();
        let pool = pool.clone();
        let metrics = metrics.clone();
        tasks.spawn(async move {
            // 先取许可再采集，限制单轮并发；许可获取失败（信号量已关闭等
            // 运行时异常）记 warn 并跳过本轮采集
            let permit = match semaphore.acquire_owned().await {
                Ok(permit) => permit,
                Err(e) => {
                    foims_common::log_warn!("log.task.snmp_poll_permit_failed", error = e);
                    return Err(());
                }
            };
            let _permit = permit;
            poll_and_upsert(&pool, &row, &metrics).await
        });
    }

    let mut ok = 0;
    let mut fail = 0;
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(Ok(())) => ok += 1,
            _ => fail += 1,
        }
    }

    // 离线翻转：连续两轮（间隔 × 2）未成功的 active SNMP 行置 offline
    let threshold = interval_secs.saturating_mul(2);
    let _ = sqlx::query(
        r"UPDATE monitored_hosts SET status = 'offline'
           WHERE source = 'snmp'
             AND status = 'active'
             AND last_seen < NOW() - make_interval(secs => $1)",
    )
    .bind(threshold as f64)
    .execute(pool)
    .await
    .inspect_err(|e| {
        foims_common::log_error!("log.task.agent_snmp_poll_failed", error = e);
    });

    (ok, fail)
}

/// 查询全部「已配置 SNMP 凭据 + 已知管理地址」的设备。
///
/// 配置判定与设备列表 snmp_configured 字段同口径：community 或 username
/// 任一非空（snmp_version 列有 DEFAULT 'v2c'，不能作依据）；管理地址取
/// 设备首个网口的首个 IP（与设备 SNMP 测试路径同源）；`host_id` 经
/// `machine_id = 'snmp:{device_id}'` 关联出对应监控主机行，供实时路径
/// 直接落告警 episode（基线行由 [`ensure_snmp_host_present`] 补建）。
pub(crate) async fn load_snmp_devices(pool: &PgPool) -> Result<Vec<SnmpDeviceRow>, sqlx::Error> {
    sqlx::query_as::<_, SnmpDeviceRow>(
        r"SELECT d.id, d.name, d.snmp_version, d.snmp_community,
                  d.snmp_username, d.snmp_auth_protocol, d.snmp_auth_password,
                  d.snmp_priv_protocol, d.snmp_priv_password, d.snmp_port,
                  first_ip.ip AS ip,
                  mon.name AS monitor_if,
                  mh.id AS host_id
             FROM devices d
             LEFT JOIN LATERAL (
                 SELECT host(i.ip_address) AS ip
                   FROM interface_ips i
                   JOIN device_interfaces di ON i.device_interface_id = di.id
                  WHERE di.device_id = d.id
                  ORDER BY i.created_at
                  LIMIT 1
             ) first_ip ON true
             LEFT JOIN LATERAL (
                 SELECT di.name
                   FROM device_interfaces di
                  WHERE di.device_id = d.id AND di.monitored
                  ORDER BY di.sort_order, di.name
                  LIMIT 1
             ) mon ON true
             LEFT JOIN monitored_hosts mh
                        ON mh.machine_id = 'snmp:' || d.id::text
            WHERE (d.snmp_community IS NOT NULL OR d.snmp_username IS NOT NULL)
              AND first_ip.ip IS NOT NULL
              -- 人工禁用的主机不再采集：趋势轮询与实时 worker 共用本清单，
              -- 禁用后 worker 由 reconcile 的 retain 自动停止
              AND (mh.status IS NULL OR mh.status <> 'disabled')",
    )
    .fetch_all(pool)
    .await
}

/// SNMP 行的 machine_id 命名空间：`snmp:{device_id}`，与 agent 上报的机器指纹隔离。
pub(crate) fn snmp_machine_id(device_id: uuid::Uuid) -> String {
    format!("snmp:{device_id}")
}

/// 取设备对应的 `source='snmp'` 监控主机行 id（实时路径在基线行刚补建后回填）。
pub(crate) async fn load_snmp_host_id(pool: &PgPool, device_id: uuid::Uuid) -> Option<uuid::Uuid> {
    let result =
        sqlx::query_scalar::<_, uuid::Uuid>("SELECT id FROM monitored_hosts WHERE machine_id = $1")
            .bind(snmp_machine_id(device_id))
            .fetch_optional(pool)
            .await;
    match result {
        Ok(id) => id,
        Err(e) => {
            foims_common::log_error!(
                "system.snmp_live_host_id_failed",
                device_id = device_id,
                error = e
            );
            None
        }
    }
}

/// 为已配置 SNMP 且带管理地址的设备确保一条 `source='snmp'` 基线行存在
/// （设计「配置 SNMP 后自动入库」）：设备一经纳入轮询即在主机监控出现，
/// 首轮以设备台账名与 offline 落位，可达性由后续采集成功路径翻转为 active、
/// 失联由离线翻转维护。
///
/// 仅在行缺失时创建，冲突时不更新任何列：管理地址由设备台账唯一提供
/// （设备侧 IP 写入路径即时刷新），轮询不承担 `ip`/device_id 的维护，也不
/// 触碰 status/last_seen/hostname——避免把已 active 的可达设备在本轮采集前
/// 打回 offline。失败仅记日志，不阻断采集。
pub(crate) async fn ensure_snmp_host_present(
    pool: &PgPool,
    machine_id: &str,
    device_id: uuid::Uuid,
    device_name: &str,
    ip: &str,
) {
    let hostname = truncate_to_column_width(device_name, MAX_HOSTNAME_LEN);
    let result = sqlx::query(
        r"INSERT INTO monitored_hosts (machine_id, source, device_id, status,
                                      hostname, ip, first_seen, last_seen)
          VALUES ($1, 'snmp', $2, 'offline', $3, $4, NOW(), NOW())
          ON CONFLICT DO NOTHING",
    )
    .bind(machine_id)
    .bind(device_id)
    .bind(&hostname)
    .bind(ip)
    .execute(pool)
    .await;
    if let Err(e) = result {
        foims_common::log_error!(
            "log.task.agent_snmp_poll_failed",
            error = format!("设备 {device_name}（{device_id}）基线入库失败: {e}")
        );
    }
}

/// 采集单台设备并 upsert 对应 monitored_hosts 行 + 追加历史快照：基线行由
/// [`ensure_snmp_host_present`] 先行保证存在，采集任一步失败仅记录日志并提前
/// 返回（不标记 active、不刷新 last_seen，由调用方计入失败数，
/// 行 last_seen 不随失败推进，累积触发离线翻转）。
///
/// 成败均落轮询健康（[`record_poll_success`]/[`record_poll_failure`]，
/// F3）：成功记录响应时延与按日成功计数，失败累计连续失败与失败原因。
async fn poll_and_upsert(
    pool: &PgPool,
    row: &SnmpDeviceRow,
    metrics: &MetricsAggregator,
) -> Result<(), ()> {
    let device_id = row.device.id;
    match poll_device(pool, row, metrics).await {
        Ok((rtt_ms, time_offset_secs)) => {
            record_poll_success(pool, device_id, rtt_ms, time_offset_secs).await;
            Ok(())
        }
        Err(error_text) => {
            record_poll_failure(pool, device_id, &error_text).await;
            Err(())
        }
    }
}

/// 单台设备采集主体：成功返回 (响应时延毫秒, 设备时间偏差秒)，失败返回
/// 失败原因文本（落 device_snmp_status.last_error）。
async fn poll_device(
    pool: &PgPool,
    row: &SnmpDeviceRow,
    metrics: &MetricsAggregator,
) -> Result<(i64, Option<i32>), String> {
    let device_id = row.device.id;
    let device_name = row.device.name.as_str();
    let ip = row.ip.as_str();
    let machine_id = snmp_machine_id(device_id);

    ensure_snmp_host_present(pool, &machine_id, device_id, device_name, ip).await;

    // SNMP 参数构造（含密文解密与 v1/v2c/v3 认证装配，复用设备测试路径）
    let params = match row.device.to_snmp_params_async(ip).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("SNMP 轮询参数构造失败: 设备 {device_name}（{device_id}）: {e}");
            return Err(format!("参数构造失败: {e}"));
        }
    };

    // 响应时延计时起点：建会话前（口径 = 建会话到系统组读取完成）
    let poll_started = Instant::now();
    let client = match connect_snmp(&params).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("SNMP 轮询失败: 设备 {device_name}（{device_id}，{ip}）: {e}");
            return Err(format!("创建会话失败: {e}"));
        }
    };

    let info = read_system_info(&client).await;
    // 设备可达性判定：系统组三个 OID 全部无响应说明设备不可达（后续指标采集
    // 必然同样超时），按采集失败处理；否则该行会被误标记 active 并永不触发
    // 离线翻转，仪表盘负载卡片与主机状态展示互相矛盾
    if info.hostname.is_none() && info.os.is_none() && info.uptime_secs.is_none() {
        tracing::debug!("SNMP 采集无任何响应: 设备 {device_name}（{device_id}，{ip}），按失败处理");
        return Err("SNMP 无任何响应".to_string());
    }
    let rtt_ms = i64::try_from(poll_started.elapsed().as_millis()).unwrap_or(i64::MAX);

    // 链路质量快照（F2）：EtherLike walk 失败（设备不支持）整组跳过，
    // 不影响本轮采集结果
    upsert_interface_quality(pool, device_id, &client).await;
    // sysName 缺失/为空时回落设备名，保证列表可读
    let hostname = info.hostname.unwrap_or_else(|| device_name.to_string());
    let hostname = truncate_to_column_width(&hostname, MAX_HOSTNAME_LEN);
    // Linux 描述串（uname 风格）补齐内核/架构，非 Linux 设备为 None（列留空）；
    // 解析必须先于 os 截断执行：arch 取自末尾 token，提前截断会丢架构标记
    let (kernel, arch) = info
        .os
        .as_deref()
        .and_then(snmp_metrics::parse_linux_sysdescr)
        .map_or((None, None), |(k, a)| (Some(k), Some(a)));
    let os = info
        .os
        .as_ref()
        .map(|s| truncate_to_column_width(s, MAX_OS_LEN));

    // 设备识别：profile 采集计划直接进解释器（识别失败回落 generic）
    let identity = identify_device(&client, info.object_id.as_ref(), info.os.as_deref()).await;
    // 识别未命中（generic 兜底）：后台旁路登记未知设备（首见/末见/次数），
    // 供运维补品牌 profile；best-effort 不阻塞采集
    foims_snmp::unknown::record_if_unknown(
        pool,
        &identity,
        device_id,
        info.object_id.as_ref(),
        info.os.as_deref(),
    );

    // 性能指标：资源组（CPU/内存/磁盘/温度/传感器）经 ResourceReader 解释
    // profile 采集计划（每轮全新缓存，一遍走完）；差值依赖上一轮
    // raw_metrics._snmp_state（UCD 计数器候选 require_prev，首轮自动跳过）
    let now = Utc::now();
    let prev_state = load_snmp_state(pool, &machine_id).await;
    let cache = IndexCache::new();
    let prev_cpu = prev_state.as_ref().and_then(|p| p.cpu);
    let reader = foims_snmp::collect::resource::ResourceReader::new(
        &client,
        identity.plan,
        identity.caps,
        prev_cpu.as_ref(),
        true,
        &cache,
    );
    let resources = snmp_metrics::read_resources(&reader, &cache).await;
    let mut snap = snmp_metrics::collect(&client, resources, prev_state.as_ref(), now).await;
    // 回填本轮 sysUpTime 到差值状态，供下一轮重启检测（uptime 回退即重启）
    snap.state.last_boot_uptime = info.uptime_secs;
    snap.state.last_boot_source = info.uptime_source.map(str::to_string);

    // 轮询侧观测事件：链路翻动（比对上一轮 ifOperStatus）+ 设备重启（uptime 回退）
    let empty_state = snmp_metrics::SnmpState::default();
    let prev_for_flip = prev_state.as_ref().unwrap_or(&empty_state);
    let mut obs_events =
        snmp_metrics::detect_link_flips(prev_for_flip, &snap.state.if_status, &snap.state.if_admin);
    let gap_secs = prev_state
        .as_ref()
        .and_then(|p| p.last_poll_ts)
        .map(|lp| now.timestamp() - lp)
        .unwrap_or(0);
    // uptime 来源切换（hr ↔ sys）时数值口径不同，不能做回退比较，否则
    // hrSystemUptime 缺失回落 sysUpTime 会被误判为主机重启
    let same_uptime_source = prev_state
        .as_ref()
        .is_some_and(|p| p.last_boot_source.as_deref() == info.uptime_source);
    if same_uptime_source
        && let Some(reboot) = snmp_metrics::detect_reboot(
            prev_state.as_ref().and_then(|p| p.last_boot_uptime),
            info.uptime_secs,
            gap_secs,
        )
    {
        obs_events.push(reboot);
    }

    let raw_metrics = snmp_metrics::build_report_json(
        &snmp_metrics::SnmpReportBase {
            machine_id: &machine_id,
            hostname: &hostname,
            os: os.as_deref(),
            kernel: kernel.as_deref(),
            arch: arch.as_deref(),
            uptime_secs: info.uptime_secs,
        },
        &snap,
        now,
    );

    // 热列输入：使用率/最高温度（内存/磁盘取百分比聚合；仅百分比口径的
    // 内存直接取读数使用率）
    let cpu_usage = snap.cpu_usage_pct;
    let mem_pct =
        snmp_metrics::mem_usage_pct(snap.mem_total.zip(snap.mem_used)).or(snap.mem_usage_pct);
    let disk_pct = snmp_metrics::disk_usage_pct(&snap.disks);
    let max_temp = snmp_metrics::max_temp(&snap.sensors);

    // upsert：热列仅在采得新值时覆盖（COALESCE），raw_metrics 整体写回
    let upsert = sqlx::query_scalar::<_, uuid::Uuid>(
        r"INSERT INTO monitored_hosts (machine_id, source, device_id, status,
                              hostname, ip, os, kernel, arch, uptime_secs,
                              cpu_usage, mem_usage_pct, disk_usage_pct, max_temp,
                              raw_metrics, first_seen, last_seen)
          VALUES ($1, 'snmp', $2, 'active', $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NOW(), NOW())
          ON CONFLICT (machine_id) WHERE machine_id IS NOT NULL DO UPDATE SET
              status = CASE WHEN monitored_hosts.status = 'offline' THEN 'active' ELSE monitored_hosts.status END,
              hostname = EXCLUDED.hostname,
              os = EXCLUDED.os,
              kernel = EXCLUDED.kernel,
              arch = EXCLUDED.arch,
              uptime_secs = EXCLUDED.uptime_secs,
              cpu_usage = COALESCE(EXCLUDED.cpu_usage, monitored_hosts.cpu_usage),
              mem_usage_pct = COALESCE(EXCLUDED.mem_usage_pct, monitored_hosts.mem_usage_pct),
              disk_usage_pct = COALESCE(EXCLUDED.disk_usage_pct, monitored_hosts.disk_usage_pct),
              max_temp = COALESCE(EXCLUDED.max_temp, monitored_hosts.max_temp),
              raw_metrics = EXCLUDED.raw_metrics,
              last_seen = NOW()
          RETURNING id",
    )
    .bind(&machine_id)
    .bind(device_id)
    .bind(&hostname)
    .bind(ip)
    .bind(&os)
    .bind(&kernel)
    .bind(&arch)
    .bind(info.uptime_secs)
    .bind(cpu_usage)
    .bind(mem_pct)
    .bind(disk_pct)
    .bind(max_temp)
    .bind(&raw_metrics)
    .fetch_one(pool)
    .await;

    let agent_id = match upsert {
        Ok(id) => id,
        Err(e) => {
            foims_common::log_error!(
                "log.task.agent_snmp_poll_failed",
                error = format!("设备 {device_name}（{device_id}）入库失败: {e}")
            );
            return Err(format!("monitored_hosts 入库失败: {e}"));
        }
    };

    // 事件落库 + 通知：失败仅记日志，不影响本轮采集结果（事件表为事实源）
    if !obs_events.is_empty()
        && let Err(e) = record_events(pool, device_id, &obs_events).await
    {
        foims_common::log_error!(
            "log.snmp.event_record_failed",
            device_id = device_id,
            error = e
        );
    }

    // 阈值告警评估不在本轮询路径：快照列刚写入，告警由 episode 运行时统一评估
    // （实时采集开启时走秒级 live 路径，否则由常驻兜底扫描读同一批快照列）

    // 历史曲线快照：cpu/mem/disk/temp + 流量合计（与 agent 上报路径
    // ingest 的快照键保持一致）
    let (rx_bps, tx_bps) = snmp_metrics::net_sums(&snap.nets);
    let history = serde_json::json!({
        "cpu": cpu_usage,
        "mem": mem_pct,
        "disk": disk_pct,
        "temp": max_temp,
        "rx_bps": rx_bps,
        "tx_bps": tx_bps,
    });
    // 喂入降采样聚合器（5min 桶趋势层）：趋势存储统一经聚合器落库，
    // 本路径不再直写 host_metrics_history
    metrics.ingest(agent_id, now, &history);
    Ok((rtt_ms, info.time_offset_secs))
}

/// 轮询健康常量：collect_flags 记录趋势轮询的采集覆盖范围（数据库为事实源，
/// 配置热重载不影响本口径——本路径覆盖范围由代码固定）。
fn collect_flags() -> JsonValue {
    serde_json::json!({
        "sections": ["system", "resources", "metrics", "traffic", "quality"]
    })
}

/// 轮询成功落健康状态：清空失败原因与连续失败计数、记录响应时延与
/// 设备时间偏差（F5），并累加按日成功计数（可用率分子分母同源，
/// 见 device_snmp_poll_daily）。
async fn record_poll_success(
    pool: &PgPool,
    device_id: uuid::Uuid,
    rtt_ms: i64,
    time_offset_secs: Option<i32>,
) {
    let result = sqlx::query(
        r"WITH upsert AS (
             INSERT INTO device_snmp_status (device_id, last_poll_at, last_success_at,
                                             last_error, consecutive_failures, rtt_ms,
                                             time_offset_secs, poll_enabled, collect_flags, updated_at)
             VALUES ($1, NOW(), NOW(), NULL, 0, $2, $3, TRUE, $4, NOW())
             ON CONFLICT (device_id) DO UPDATE SET
                 last_poll_at = NOW(),
                 last_success_at = NOW(),
                 last_error = NULL,
                 consecutive_failures = 0,
                 rtt_ms = EXCLUDED.rtt_ms,
                 time_offset_secs = EXCLUDED.time_offset_secs,
                 poll_enabled = TRUE,
                 collect_flags = EXCLUDED.collect_flags,
                 updated_at = NOW()
           )
           INSERT INTO device_snmp_poll_daily (device_id, day, planned, success)
           VALUES ($1, CURRENT_DATE, 1, 1)
           ON CONFLICT (device_id, day) DO UPDATE SET
               planned = device_snmp_poll_daily.planned + 1,
               success = device_snmp_poll_daily.success + 1,
               updated_at = NOW()",
    )
    .bind(device_id)
    .bind(rtt_ms)
    .bind(time_offset_secs)
    .bind(collect_flags())
    .execute(pool)
    .await;
    if let Err(e) = result {
        foims_common::log_error!(
            "log.task.agent_snmp_poll_failed",
            error = format!("设备 {device_id} 轮询健康记录失败: {e}")
        );
    }
}

/// 轮询失败落健康状态：累计连续失败、记录失败原因，并累加按日计划计数。
async fn record_poll_failure(pool: &PgPool, device_id: uuid::Uuid, error_text: &str) {
    let result = sqlx::query(
        r"WITH upsert AS (
             INSERT INTO device_snmp_status (device_id, last_poll_at, last_success_at,
                                             last_error, consecutive_failures, rtt_ms,
                                             time_offset_secs, poll_enabled, collect_flags, updated_at)
             VALUES ($1, NOW(), NULL, $2, 1, NULL, NULL, TRUE, $3, NOW())
             ON CONFLICT (device_id) DO UPDATE SET
                 last_poll_at = NOW(),
                 last_error = EXCLUDED.last_error,
                 consecutive_failures = device_snmp_status.consecutive_failures + 1,
                 poll_enabled = TRUE,
                 collect_flags = EXCLUDED.collect_flags,
                 updated_at = NOW()
           )
           INSERT INTO device_snmp_poll_daily (device_id, day, planned, success)
           VALUES ($1, CURRENT_DATE, 1, 0)
           ON CONFLICT (device_id, day) DO UPDATE SET
               planned = device_snmp_poll_daily.planned + 1,
               updated_at = NOW()",
    )
    .bind(device_id)
    .bind(error_text)
    .bind(collect_flags())
    .execute(pool)
    .await;
    if let Err(e) = result {
        foims_common::log_error!(
            "log.task.agent_snmp_poll_failed",
            error = format!("设备 {device_id} 轮询健康记录失败: {e}")
        );
    }
}

/// EtherLike 链路质量快照落库（F2）：walk dot3StatsTable（设备不支持时
/// 空集整组跳过），对每行按上一轮快照计数器计算错误/冲突增量——低速
/// 计数器走 [`low_rate_counter_delta`]（单次回绕校正 + 包率物理预算），
/// 与标准 [`CounterDelta`] 口径同源（见 core/counter.rs 文档）。
async fn upsert_interface_quality(
    pool: &PgPool,
    device_id: uuid::Uuid,
    client: &Client<UdpHandle>,
) {
    let samples = etherlike::read_etherlike_samples(client).await;
    if samples.is_empty() {
        return;
    }
    // 错误/冲突计数的物理预算基准：100G 线速最小帧包率（无 per 端口速率时
    // 的保守上限，预算校验只拦截异常跳变，真实劣化增量远低于此）
    let max_pps = max_pps_from_bps(100_000_000_000);
    let now = Utc::now();

    for sample in &samples {
        // 上一轮快照（计数器 + 时间）：行缺失或时间不可解析 → 首轮不出增量
        let prev: Option<(Vec<i64>, chrono::DateTime<Utc>)> = sqlx::query_as(
            r"SELECT alignment_errors, fcs_errors, carrier_sense_errors, frame_too_longs,
                      internal_mac_rx_errors, symbol_errors, single_collisions,
                      multiple_collisions, late_collisions, excessive_collisions, collected_at
                 FROM device_interface_quality
                WHERE device_id = $1 AND if_index = $2",
        )
        .bind(device_id)
        .bind(sample.if_index)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        // 增量计算：两组计数器逐列判差后求和，任一列不可信 → 整组 NULL
        let delta_of = |prev_values: &[i64], cur: &[u64]| -> Option<i64> {
            let prev_ts = prev.as_ref()?.1;
            let elapsed = (now - prev_ts).num_seconds();
            let mut total = 0i64;
            for (p, c) in prev_values.iter().zip(cur.iter()) {
                let delta = match low_rate_counter_delta(
                    u64::try_from(*p).unwrap_or(u64::MAX),
                    *c,
                    elapsed,
                    max_pps,
                ) {
                    CounterDelta::Value(d) => d,
                    _ => return None,
                };
                total += i64::try_from(delta).unwrap_or(i64::MAX);
            }
            Some(total)
        };
        let prev_counters = prev.as_ref().map(|(c, _)| c.clone());
        let errors_delta = prev_counters
            .as_deref()
            .and_then(|c| delta_of(&c[..6], &sample.errors));
        let collisions_delta = prev_counters
            .as_deref()
            .and_then(|c| delta_of(&c[6..10], &sample.collisions));

        let duplex = etherlike::duplex_status_text(sample.duplex_raw);
        let result = sqlx::query(
            r"INSERT INTO device_interface_quality (device_id, if_index, duplex_status,
                     alignment_errors, fcs_errors, single_collisions, multiple_collisions,
                     late_collisions, excessive_collisions, carrier_sense_errors,
                     frame_too_longs, internal_mac_rx_errors, symbol_errors,
                     errors_delta, collisions_delta, prev_collected_at, collected_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $17)
             ON CONFLICT (device_id, if_index) DO UPDATE SET
                 duplex_status = EXCLUDED.duplex_status,
                 alignment_errors = EXCLUDED.alignment_errors,
                 fcs_errors = EXCLUDED.fcs_errors,
                 single_collisions = EXCLUDED.single_collisions,
                 multiple_collisions = EXCLUDED.multiple_collisions,
                 late_collisions = EXCLUDED.late_collisions,
                 excessive_collisions = EXCLUDED.excessive_collisions,
                 carrier_sense_errors = EXCLUDED.carrier_sense_errors,
                 frame_too_longs = EXCLUDED.frame_too_longs,
                 internal_mac_rx_errors = EXCLUDED.internal_mac_rx_errors,
                 symbol_errors = EXCLUDED.symbol_errors,
                 errors_delta = EXCLUDED.errors_delta,
                 collisions_delta = EXCLUDED.collisions_delta,
                 prev_collected_at = device_interface_quality.collected_at,
                 collected_at = EXCLUDED.collected_at,
                 updated_at = NOW()",
        )
        .bind(device_id)
        .bind(sample.if_index)
        .bind(duplex)
        .bind(i64::try_from(sample.errors[0]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.errors[1]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.collisions[0]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.collisions[1]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.collisions[2]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.collisions[3]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.errors[2]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.errors[3]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.errors[4]).unwrap_or(i64::MAX))
        .bind(i64::try_from(sample.errors[5]).unwrap_or(i64::MAX))
        .bind(errors_delta)
        .bind(collisions_delta)
        .bind(prev.as_ref().map(|(_, ts)| *ts))
        .bind(now)
        .execute(pool)
        .await;
        if let Err(e) = result {
            foims_common::log_error!(
                "log.task.agent_snmp_poll_failed",
                error = format!(
                    "设备 {device_id} 端口 {} 链路质量落库失败: {e}",
                    sample.if_index
                )
            );
        }
    }
}

/// 读取上一轮差值状态（raw_metrics 私有键 `_snmp_state`）；行不存在/
/// 键缺失/结构不合法时返回 None（首轮不出差值指标，状态本轮重建）。
async fn load_snmp_state(pool: &PgPool, machine_id: &str) -> Option<snmp_metrics::SnmpState> {
    let row: Option<Option<JsonValue>> = sqlx::query_scalar(
        "SELECT raw_metrics -> '_snmp_state' FROM monitored_hosts WHERE machine_id = $1",
    )
    .bind(machine_id)
    .fetch_optional(pool)
    .await
    .ok()?;
    row.flatten().and_then(|v| serde_json::from_value(v).ok())
}

/// 建立设备 SNMP 会话（统一走 [`foims_snmp::core::open_session`]，超时/重试
/// 与 `[snmp]` 配置段同源）。
async fn connect_snmp(params: &foims_snmp::SnmpParams) -> Result<Client<UdpHandle>, String> {
    foims_snmp::core::open_session(params)
        .await
        .map_err(|e| format!("创建SNMP会话失败: {}", e.message().log_string()))
}

/// 读取系统组（sysObjectID/sysName/sysDescr + 开机时长，同一会话顺序
/// 请求，缺失容忍）。
async fn read_system_info(client: &Client<UdpHandle>) -> SnmpSysInfo {
    // sysObjectID → 识别入口；设备不支持该 OID 时容忍缺失
    let object_id = match client.get(&foims_snmp::core::oids::sys_object_id()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_oid().cloned()),
        Err(e) => {
            tracing::debug!(
                "sysObjectID 读取失败（容忍缺失）: {}",
                format_snmp_error(e).log_string()
            );
            None
        }
    };

    // sysName → 主机名；设备不支持该 OID 时容忍缺失
    let hostname = match client.get(&foims_snmp::core::oids::sys_name()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Err(e) => {
            tracing::debug!(
                "sysName 读取失败（容忍缺失）: {}",
                format_snmp_error(e).log_string()
            );
            None
        }
    };

    // sysDescr → 系统描述（os 列）；异常时容忍缺失
    let os = match client.get(&foims_snmp::core::oids::sys_descr()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        Err(e) => {
            tracing::debug!(
                "sysDescr 读取失败（容忍缺失）: {}",
                format_snmp_error(e).log_string()
            );
            None
        }
    };

    // 开机时长：优先 HOST-RESOURCES-MIB hrSystemUptime（主机上次初始化以来的
    // 时长）；SNMPv2-MIB sysUpTime 是 SNMP agent 自身初始化时长，snmpd 重启/
    // 重载会回退，直接使用会把 uptime 缩短并把 snmpd 重启误判成主机重启，
    // 仅在不支持 HOST-RESOURCES 的设备上回落。
    let uptime = read_uptime_ticks(client).await;
    let uptime_secs = uptime.map(|(ticks, _)| i64::from(ticks) / 100);

    // 设备时间偏差（F5）：hrSystemDate 可解析时算与服务器时间的偏移秒，
    // 不可解析（不支持/格式差异）容忍为 None，不影响其余采集
    let time_offset_secs = match client.get(&foims_snmp::core::oids::hr_system_date()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_bytes())
            .and_then(|bytes| snmp_metrics::hr_system_date_offset_secs(bytes, Utc::now())),
        _ => None,
    };

    SnmpSysInfo {
        object_id,
        hostname,
        os,
        uptime_secs,
        uptime_source: uptime.map(|(_, source)| source),
        time_offset_secs,
    }
}

/// 设备识别（§5.4）：静态双通道（前缀/描述词/正则）优先；全未命中且注册表
/// 存在探测规则时预取探测 OID 值走探测通道（与实时探测 live::probe 同语义）。
/// 识别失败回落 generic 兜底 profile。
async fn identify_device(
    client: &Client<UdpHandle>,
    object_id: Option<&Oid>,
    descr: Option<&str>,
) -> vendor::Identity {
    let identity = foims_snmp::live::identify_with_probe(client, object_id, descr).await;
    tracing::debug!(
        "SNMP 趋势识别: profile={}, brand={}, platform={}",
        identity.profile.id,
        identity.brand,
        identity.platform.unwrap_or("unknown")
    );
    identity
}

/// 读开机时长 TimeTicks 及其来源：hrSystemUptime（主机）优先，失败回落
/// sysUpTime（SNMP agent 进程时长）；两者均无响应时 None。来源标识用于
/// 避免回落切换被误判为重启。
async fn read_uptime_ticks(client: &Client<UdpHandle>) -> Option<(u32, &'static str)> {
    // hrSystemUptime 与 sysUpTime 可能同轮有效，但 hrSystemUptime 才是主机口径，
    // 命中即用；都读不到返回 None（uptime_secs 缺失，重启检测自然跳过）
    if let Some(ticks) = read_ticks(client, &foims_snmp::core::oids::hr_system_uptime()).await {
        return Some((ticks, "hr"));
    }
    read_ticks(client, &foims_snmp::core::oids::sys_uptime())
        .await
        .map(|ticks| (ticks, "sys"))
}

/// 单 OID TimeTicks GET（读取/换算失败容忍缺失）。
async fn read_ticks(client: &Client<UdpHandle>, oid_val: &async_snmp::Oid) -> Option<u32> {
    match client.get(oid_val).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_u32()),
        Err(e) => {
            tracing::debug!(
                "开机时长 OID 读取失败（容忍缺失）: {}",
                format_snmp_error(e).log_string()
            );
            None
        }
    }
}
