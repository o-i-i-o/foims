//! SNMP 实时快照 Web API。
//!
//! 数据来自 [`crate::live_poll::LiveRegistry`]（只驻内存，不落库）：
//! [`list_live`] 给全量摘要列表（首次加载与 SSE 不可用时的兜底），
//! [`live_stream`] 推送变更（摘要 + 可选单设备端口明细）。
//!
//! 鉴权沿用 `/api/agents` nest 内的 `agent_admin_guard`（admin/secadmin）；
//! 浏览器 EventSource 同源请求自动携带 HttpOnly Cookie，无需令牌参数。

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderName, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_stream::wrappers::IntervalStream;
use uuid::Uuid;

use foims_auth::extractor::AdminOrSecAdminUser;
use foims_common::{AppError, msg};

use crate::live_interest::{InterestLease, InterestScope, LiveInterest};
use crate::live_poll::{AgentLiveRegistry, IpmiLiveRegistry, LIVE_SNAPSHOT_TTL_SECS, LiveRegistry};

mod agent_view;
mod ipmi_view;
mod snmp_view;
use agent_view::agent_summary_row;
use ipmi_view::ipmi_summary_row;
use snmp_view::{device_detail, summary_row};

/// SSE 推送节拍：注册表有更新时按该节拍检查。
const SSE_TICK_SECS: u64 = 1;
/// 仪表盘摘要的最小推送间隔：卡片需要全设备数据，但无需秒级。
const SSE_OVERVIEW_EMIT_SECS: u64 = 5;
/// SSE 心跳间隔：低于常见代理 60s 空闲超时，避免连接被误断。
const SSE_KEEPALIVE_SECS: u64 = 15;
/// 单次订阅允许登记的设备上限（主机列表当前页通常远小于该值）。
const MAX_WATCH_DEVICES: usize = 500;

/// 读取实时注册表的 AppState 能力（避免 collect-server 反向依赖主 crate）。
pub trait LiveProvider {
    fn live_registry(&self) -> Arc<LiveRegistry>;

    /// IPMI 实时快照注册表（与 SNMP 同一 SSE/列表载荷中按 source 区分）。
    fn ipmi_live_registry(&self) -> Arc<IpmiLiveRegistry>;

    /// Agent 上报实时快照注册表（ingest 入库成功后写入，按 machine_id 键）。
    fn agent_live_registry(&self) -> Arc<AgentLiveRegistry>;

    /// 实时观察订阅表：SSE 连接按 scope 登记，采集 worker 据此切换档位。
    fn live_interest(&self) -> Arc<LiveInterest>;

    /// 服务关闭信号：SSE 长连接需在退出时主动结束，否则会阻塞优雅关闭。
    fn live_shutdown(&self) -> tokio::sync::broadcast::Receiver<()>;
}

/// GET /api/agents/live/stream 查询参数。
#[derive(Debug, Deserialize)]
pub struct LiveStreamQuery {
    /// 可选：订阅单台设备的端口明细（详情弹窗使用）
    device_id: Option<Uuid>,
    /// 观察范围：`dashboard`（全设备汇总）或 `agents`（当前列表设备）。
    scope: Option<String>,
    /// `scope=agents` 时登记的当前页设备 id，逗号分隔。
    device_ids: Option<String>,
}

/// 单个传感器读数（风扇/电压明细；SNMP/IPMI 来源）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct LiveSensorRow {
    pub name: String,
    pub value: f64,
    pub unit: String,
}

/// 单设备实时摘要（SSE `summary` 事件元素与列表接口共用）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct LiveSummaryRow {
    pub device_id: Uuid,
    pub device_name: String,
    pub ip: String,
    pub collected_at: String,
    /// 采集来源：`snmp` | `ipmi` | `agent`（前端徽标与展示板块据此区分）
    pub source: String,
    pub vendor: String,
    pub cpu_usage_pct: Option<f64>,
    pub mem_usage_pct: Option<f64>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    /// 磁盘使用率（仅 agent 来源有实时读数；SNMP/IPMI 为 None，磁盘只有
    /// 5 分钟全量轮询有读数）
    pub disk_usage_pct: Option<f64>,
    pub temperature_c: Option<f64>,
    pub uptime_secs: Option<i64>,
    /// 本轮流量采集端口名（未配置时为首端口）
    pub monitor_if: Option<String>,
    /// 已配置采集端口但未在探测清单中命中，实际已回落默认端口
    pub monitor_if_fallback: bool,
    /// 采集端口入/出向速率（bit/s），不再全设备求和
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
    /// 端口 up 数：仅本轮采样了全端口状态（Detail 档）时有值；
    /// 基线/列表/仪表盘档不采端口状态，为 None（不可误读为 0）
    pub ports_up: Option<u32>,
    /// 端口总数：来自厂商 profile（与是否采样状态无关）；IPMI/Agent 无端口语义，为 None
    pub ports_total: Option<u32>,
    pub partial: bool,
    /// IPMI 系统电源是否开启（Get Chassis Status；SNMP 行为 None）
    pub power_on: Option<bool>,
    /// 风扇读数列表：SNMP 详情档取自传感器明细，IPMI 取自 BMC
    pub fans: Vec<LiveSensorRow>,
    /// 厂商设计是否必须配备风扇：为 true 且 fans 为空时前端按故障展示
    pub fans_required: bool,
    /// IPMI 电压读数列表（SNMP 行为空）
    pub volts: Vec<LiveSensorRow>,
}

/// 单端口实时状态（SSE `device` 事件明细）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct LivePort {
    pub if_index: u32,
    pub name: String,
    pub speed_bps: Option<u64>,
    pub admin_up: Option<bool>,
    pub oper_up: Option<bool>,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
}

/// 单设备实时明细（摘要 + 端口）。
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct LiveDeviceDetail {
    pub summary: LiveSummaryRow,
    pub ports: Vec<LivePort>,
}

/// 摘要（SNMP + IPMI + Agent）：按设备名/IP 排序，保证 SSE 与列表输出稳定可比。
///
/// `keep = None` 输出全量（仪表盘与列表接口）；`Some(set)` 只保留指定
/// `device_id`（列表页按当前页、详情按单设备），避免 1s 连接反复序列化全量。
/// SNMP 用 devices.id、IPMI 用 devices.id、Agent 用 monitored_hosts.id，
/// 前端登记集合时按来源取对应 id。
fn summary_rows(
    live: &LiveRegistry,
    ipmi: &IpmiLiveRegistry,
    agent: &AgentLiveRegistry,
    keep: Option<&HashSet<Uuid>>,
) -> Vec<LiveSummaryRow> {
    let wanted = |id: Uuid| keep.is_none_or(|set| set.contains(&id));
    let mut rows: Vec<LiveSummaryRow> = live
        .all()
        .iter()
        .filter(|d| wanted(d.device_id))
        .map(|d| summary_row(d))
        .chain(
            ipmi.all()
                .iter()
                .filter(|d| wanted(d.device_id))
                .map(|d| ipmi_summary_row(d)),
        )
        .chain(
            agent
                .all()
                .iter()
                .filter(|d| wanted(d.host_id))
                .map(|d| agent_summary_row(d)),
        )
        .collect();
    rows.sort_by(|a, b| {
        a.device_name
            .cmp(&b.device_name)
            .then_with(|| a.ip.cmp(&b.ip))
    });
    rows
}

/// GET /api/agents/live：全量实时快照（不含端口明细）。
pub async fn list_live<S: LiveProvider>(
    State(state): State<Arc<S>>,
    _user: AdminOrSecAdminUser,
) -> Result<Response, AppError> {
    let live = state.live_registry();
    let ipmi = state.ipmi_live_registry();
    let agent = state.agent_live_registry();
    let cutoff = Utc::now() - chrono::Duration::seconds(LIVE_SNAPSHOT_TTL_SECS);
    live.retain_fresh(cutoff);
    ipmi.retain_fresh(cutoff);
    agent.retain_fresh(cutoff);
    let rows = summary_rows(&live, &ipmi, &agent, None);
    Ok(foims_common::ok_json(
        rows,
        msg("server.agent.list_retrieved"),
    ))
}

/// SSE 流的去重状态：三个注册表代数 + 已推送的设备快照时间 + 观察租约。
struct StreamState {
    revision: u64,
    ipmi_revision: u64,
    agent_revision: u64,
    collected_at: Option<DateTime<Utc>>,
    /// 连接持有的观察租约；每个节拍续期，断连 Drop 后采集自动回落基线。
    lease: InterestLease,
    /// 上次下发摘要的时间，用于仪表盘 5s 节流。
    last_emit: Option<Instant>,
    emit_every: Duration,
    shutdown: tokio::sync::broadcast::Receiver<()>,
}

/// 解析 `device_ids=a,b,c`，忽略非法项并限制数量。
fn parse_device_ids(raw: Option<&str>) -> Vec<Uuid> {
    raw.map(|raw| {
        raw.split(',')
            .filter_map(|part| Uuid::parse_str(part.trim()).ok())
            .take(MAX_WATCH_DEVICES)
            .collect()
    })
    .unwrap_or_default()
}

/// GET /api/agents/live/stream：SSE 变更推送。
///
/// - `summary`：按观察范围节流下发摘要（仪表盘 5s 全量；列表/详情 1s，
///   且只含登记设备，避免 1s 连接反复序列化数百条无关设备）；
/// - `device`：仅当请求带 `device_id` 且该设备快照更新时下发端口明细。
///
/// 同时按 `scope`/`device_ids` 登记观察租约，驱动后端切换采样档位。
/// 设备不可达期间注册表保留最后一份成功快照（不推送空值），消费方按
/// `collected_at` 判断新鲜度。
pub async fn live_stream<S: LiveProvider>(
    State(state): State<Arc<S>>,
    _user: AdminOrSecAdminUser,
    Query(query): Query<LiveStreamQuery>,
) -> Response {
    let registry = state.live_registry();
    let ipmi_registry = state.ipmi_live_registry();
    let agent_registry = state.agent_live_registry();
    let device_id = query.device_id;
    let (scope, emit_every) = match device_id {
        Some(id) => (
            InterestScope::Detail(id),
            Duration::from_secs(SSE_TICK_SECS),
        ),
        None if query.scope.as_deref() == Some("agents") => {
            (InterestScope::Devices, Duration::from_secs(SSE_TICK_SECS))
        }
        None => (
            InterestScope::Dashboard,
            Duration::from_secs(SSE_OVERVIEW_EMIT_SECS),
        ),
    };
    let devices = parse_device_ids(query.device_ids.as_deref());
    // 摘要裁剪范围：仪表盘全量；列表按下发设备集合；详情只该设备。
    // 列表集合同时含 SNMP/IPMI 的 devices.id 与 Agent 的 monitored_hosts.id，
    // 采集侧只会命中 SNMP worker，注册进来不影响档位。
    let summary_keep: Option<HashSet<Uuid>> = match &scope {
        InterestScope::Dashboard => None,
        InterestScope::Devices => Some(devices.iter().copied().collect()),
        InterestScope::Detail(id) => Some(HashSet::from([*id])),
    };
    let lease = state.live_interest().lease(scope, devices);
    let tick = IntervalStream::new(tokio::time::interval(Duration::from_secs(SSE_TICK_SECS)));
    let stream_state = StreamState {
        revision: u64::MAX,
        ipmi_revision: u64::MAX,
        agent_revision: u64::MAX,
        collected_at: None,
        lease,
        last_emit: None,
        emit_every,
        shutdown: state.live_shutdown(),
    };

    let stream = tick
        .scan(stream_state, move |stream_state, _| {
            // 进程关闭：结束流以放行优雅关闭（最长延迟一个节拍）
            match stream_state.shutdown.try_recv() {
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {}
                _ => return std::future::ready(None),
            }
            // 活连接每个节拍续期，保证观察档位不因 TTL 过期而降级；
            // 真正断连时由流对象 Drop 立即注销，TTL 只是兜底
            stream_state.lease.touch();
            let mut events: Vec<Result<Event, Infallible>> = Vec::new();
            let cutoff = Utc::now() - chrono::Duration::seconds(LIVE_SNAPSHOT_TTL_SECS);
            registry.retain_fresh(cutoff);
            ipmi_registry.retain_fresh(cutoff);
            agent_registry.retain_fresh(cutoff);
            let revision = registry.revision();
            let ipmi_revision = ipmi_registry.revision();
            let agent_revision = agent_registry.revision();
            let due = stream_state
                .last_emit
                .is_none_or(|at| at.elapsed() >= stream_state.emit_every);
            if due
                && (revision != stream_state.revision
                    || ipmi_revision != stream_state.ipmi_revision
                    || agent_revision != stream_state.agent_revision)
            {
                stream_state.revision = revision;
                stream_state.ipmi_revision = ipmi_revision;
                stream_state.agent_revision = agent_revision;
                stream_state.last_emit = Some(Instant::now());
                if let Ok(data) = serde_json::to_string(&summary_rows(
                    &registry,
                    &ipmi_registry,
                    &agent_registry,
                    summary_keep.as_ref(),
                )) {
                    events.push(Ok(Event::default().event("summary").data(data)));
                }
            }
            if let Some(device_id) = device_id
                && let Some(device) = registry.get(device_id)
                && stream_state.collected_at != Some(device.snapshot.collected_at)
            {
                stream_state.collected_at = Some(device.snapshot.collected_at);
                if let Ok(data) = serde_json::to_string(&device_detail(&device)) {
                    events.push(Ok(Event::default().event("device").data(data)));
                }
            }
            std::future::ready(Some(events))
        })
        .flat_map(tokio_stream::iter);

    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(SSE_KEEPALIVE_SECS))
            .text("keep-alive"),
    );
    // X-Accel-Buffering: nginx 关闭该响应的缓冲（SSE 必须逐条下发）
    (
        [
            (header::CACHE_CONTROL, "no-cache"),
            (HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        sse,
    )
        .into_response()
}

#[cfg(test)]
mod tests;
