//! Agent 上报入库。
//!
//! 本模块面向 agent 的机器接口（QUIC/HTTP3，无 ApiResponse 信封），错误
//! 以 `{"error": "..."}` 简单格式返回；`ingest` 产生 401 令牌无效、403 已禁用、
//! 400 请求非法、429 上报过于频繁、500 入库失败，体积超限的 413 由传输层
//! [`crate::report_server`] 产生。
//!
//! 上报语义：agent 逐帧实时上报（采集即发，脉宽内单帧为主），断网缓冲
//! 以 [`AgentReportBatch`] 批次补报，`frames` 多帧时仍整批复用本入口。
//! 入库成功后同步覆盖 [`crate::live_poll::AgentLiveRegistry`]（内存实时
//! 快照，不落库），供主机监控页秒级展示；429 频控/禁用/失败路径不覆盖。
//! 注册表按 collected_at 单调合并，旧帧不回退快照。趋势存储不逐帧落库：
//! 每帧同步喂入降采样聚合器（5min 桶），由 flush 循环统一落库。
//!
//! 认证模型（共享注册令牌）：所有 agent 使用配置文件中的同一注册令牌
//! （`agent.enrollment_token`，经配置包分发）作 Bearer 凭据，服务端比对
//! SHA-256 哈希。注册模型：首报自动注册（按 machine_id upsert，行初始
//! active、label 取 hostname），删除页面记录后同机可再次注册，无「激活」
//! 流程；IP 仅作展示字段。

use axum::Json;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use foims_common::net::{generate_token_hash, normalize_ipv4_address, valid_enrollment_token};
use foims_common::report::AgentReport;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::report_server::ReportContext;

mod report;
use report::{
    TrimmedReport, agent_live_snapshot, disk_usage_pct, max_temp, mem_usage_pct, sum_net_bps,
    validate_report,
};

/// 最小上报间隔（秒，频控闸门）：实时逐帧节奏的一半，正常 agent 的
/// 1s 节拍不会命中，仅在恶意高频写库时拒绝
const MIN_REPORT_GAP_SECS: f64 = 0.5;

/// ingest 单条上报的处理结果（状态码 + JSON 响应体）。
type IngestResult = (StatusCode, Json<Value>);

/// 机器接口错误响应（简单 JSON 格式，见模块注释）。
fn error_json(status: StatusCode, message: &str) -> IngestResult {
    (status, Json(json!({ "error": message })))
}

/// 校验 Bearer 令牌格式：`Bearer <64 位十六进制>`，其余形式视为无效。
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let token = raw.strip_prefix("Bearer ")?.trim();
    (token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| token.to_ascii_lowercase())
}

/// 解析请求体为帧序列：含 `frames` 字段视为批量（AgentReportBatch），否则按
/// 单帧解析（agent `--once` 与冒烟客户端为单帧单报）。空批量返回空序列，
/// 由调用方拒绝。
fn parse_frames(body: &[u8]) -> Result<(Vec<AgentReport>, u64), String> {
    match serde_json::from_slice::<foims_common::report::AgentReportBatch>(body) {
        Ok(batch) => Ok((batch.frames, batch.dropped)),
        Err(_) => {
            let report: AgentReport =
                serde_json::from_slice(body).map_err(|e| format!("上报 JSON 解析失败: {e}"))?;
            Ok((vec![report], 0))
        }
    }
}

/// 处理指标上报（批量或单帧）：鉴权（共享注册令牌，一次）→ 解析 → 逐帧
/// 校验 → 帧间机器标识一致性 → 单事务 upsert 入库。
///
/// 入库（单事务）：
/// - monitored_hosts 主行：首报自动注册（INSERT，status='active'、label 取 hostname），
///   已注册行刷新快照列（取最后一帧；offline 首报即翻转 active；disabled
///   行前置拒收不写库）；删除记录后同机可再次注册；
/// - 指标趋势不逐帧落库：逐帧喂入降采样聚合器（内存分桶，flush 循环统一
///   写 host_metrics_history 5min 桶层）。
pub async fn ingest(
    ctx: &ReportContext,
    headers: &HeaderMap,
    body: &[u8],
    peer_ip: &str,
) -> IngestResult {
    // Bearer 令牌 → SHA-256 → 与共享注册令牌哈希比对（每请求读共享配置
    // 槽，令牌重新生成后即时生效，无需重启）
    let Some(token) = bearer_token(headers) else {
        return error_json(StatusCode::UNAUTHORIZED, "认证失败：缺少合法的 Bearer 令牌");
    };
    let config = ctx.config.load();
    let enrollment = config.agent.enrollment_token.trim();
    if !valid_enrollment_token(enrollment) {
        return error_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "服务端注册令牌未配置，请在系统配置中生成后再上报",
        );
    }
    if generate_token_hash(&token) != generate_token_hash(enrollment) {
        return error_json(StatusCode::UNAUTHORIZED, "认证失败：令牌无效");
    }

    // 上报频控：last_seen 距今小于最小上报间隔时拒绝（429），防止恶意
    // agent 高频写库。闸门内联在入库 upsert 的 WHERE 中原子判定，消除
    // 「查上次时间 → 判断 → 写」非原子形态的并发绕过窗口；正常 agent
    // 逐帧 1s 节拍（含抖动）不会命中闸门
    let min_gap_secs = MIN_REPORT_GAP_SECS;
    drop(config);

    let (frames, dropped) = match parse_frames(body) {
        Ok(parsed) => parsed,
        Err(e) => return error_json(StatusCode::BAD_REQUEST, &e),
    };
    if frames.is_empty() {
        return error_json(StatusCode::BAD_REQUEST, "上报批次为空");
    }

    // 逐帧校验：非法帧丢弃计数，整批全非法才拒绝（合法帧继续入库）
    let now = Utc::now();
    let mut valid: Vec<(AgentReport, DateTime<Utc>, TrimmedReport)> =
        Vec::with_capacity(frames.len());
    let mut invalid_count = 0usize;
    let mut first_error: Option<String> = None;
    for report in frames {
        match validate_report(&report, now) {
            Ok((collected_at, trimmed)) => valid.push((report, collected_at, trimmed)),
            Err(e) => {
                invalid_count += 1;
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    if valid.is_empty() {
        let Some(e) = first_error else {
            return error_json(StatusCode::BAD_REQUEST, "上报内容非法");
        };
        return error_json(StatusCode::BAD_REQUEST, &e);
    }
    if invalid_count > 0 {
        foims_common::log_warn!(
            "log.agent.ingest_invalid_frames",
            invalid = invalid_count,
            total = valid.len() + invalid_count
        );
    }

    // 帧间机器标识一致性：正常批量各帧 machine_id 相同，不一致说明请求体
    // 被拼装篡改，整批拒绝
    let Some(machine_id) = valid.first().map(|(_, _, t)| t.machine_id.clone()) else {
        return error_json(StatusCode::BAD_REQUEST, "上报批次为空");
    };
    if valid.iter().any(|(_, _, t)| t.machine_id != machine_id) {
        return error_json(StatusCode::BAD_REQUEST, "批量帧 machine_id 不一致");
    }
    // 补报批次通常按采集时间升序，但不能依赖发送端顺序：稳定排序后最后一帧
    // 才是事件时间最新的快照，趋势喂料也按时间顺序进入聚合器。
    valid.sort_by_key(|(_, collected_at, _)| *collected_at);
    let Some((last_report, last_collected_at, last_trimmed)) = valid.last() else {
        return error_json(StatusCode::BAD_REQUEST, "上报批次为空");
    };

    // 快照列以最新采集帧刷新 monitored_hosts 主行，告警评估同帧
    let mem_pct = mem_usage_pct(last_report.memory.total, last_report.memory.used);
    let disk_pct = disk_usage_pct(&last_report.disks);
    let temp = max_temp(&last_report.sensors);
    let uptime_secs = i64::try_from(last_report.system.uptime_secs).unwrap_or(i64::MAX);
    let raw_metrics = serde_json::to_value(last_report).unwrap_or(Value::Null);
    let ip = normalize_ipv4_address(peer_ip);

    let mut tx = match ctx.pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            foims_common::log_error!("log.agent.ingest_db_error", error = e);
            return error_json(StatusCode::INTERNAL_SERVER_ERROR, "数据库事务开启失败");
        }
    };
    // 禁用行前置拒收：不刷新快照、不写历史（禁用即完全断供）
    let existing = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, status FROM monitored_hosts WHERE machine_id = $1",
    )
    .bind(&machine_id)
    .fetch_optional(&mut *tx)
    .await;
    let existing = match existing {
        Ok(row) => row,
        Err(e) => {
            foims_common::log_error!("log.agent.ingest_db_error", error = e);
            return error_json(StatusCode::INTERNAL_SERVER_ERROR, "数据库查询失败");
        }
    };
    if existing
        .as_ref()
        .is_some_and(|(_, status)| status == "disabled")
    {
        return error_json(StatusCode::FORBIDDEN, "Agent 已被禁用，禁止上报");
    }

    // INSERT 新机 + ON CONFLICT 刷新既有行：label 不覆盖（保留用户备注），
    // 频控闸门内联在 WHERE 原子判定（0 行即 429）；冲突目标须带 partial
    // index 谓词（machine_id 仅对非空行唯一）
    let upsert = sqlx::query_as::<_, (Uuid, String)>(
        r"INSERT INTO monitored_hosts (machine_id, source, status, label, hostname, ip, os, kernel,
                              arch, agent_version, cpu_usage, mem_usage_pct, disk_usage_pct,
                              max_temp, uptime_secs, raw_metrics, first_seen, last_seen)
          VALUES ($1, 'agent', 'active', $2, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, NOW(), NOW())
          ON CONFLICT (machine_id) WHERE machine_id IS NOT NULL DO UPDATE SET
              status = CASE WHEN monitored_hosts.status = 'offline' THEN 'active' ELSE monitored_hosts.status END,
              hostname = EXCLUDED.hostname,
              ip = EXCLUDED.ip,
              os = EXCLUDED.os,
              kernel = EXCLUDED.kernel,
              arch = EXCLUDED.arch,
              agent_version = EXCLUDED.agent_version,
              cpu_usage = EXCLUDED.cpu_usage,
              mem_usage_pct = EXCLUDED.mem_usage_pct,
              disk_usage_pct = EXCLUDED.disk_usage_pct,
              max_temp = EXCLUDED.max_temp,
              uptime_secs = EXCLUDED.uptime_secs,
              raw_metrics = EXCLUDED.raw_metrics,
              last_seen = NOW(),
              first_seen = COALESCE(monitored_hosts.first_seen, NOW())
          WHERE (monitored_hosts.last_seen IS NULL OR monitored_hosts.last_seen < NOW() - make_interval(secs => $14))
            -- raw_metrics 内的 collected_at 是现有上报协议已持久化的事件时间，
            -- 无需新增 DB 列。NULL/缺失按未知事件时间处理（允许首帧覆盖）；
            -- 仅当库内事件时间不晚于本帧时才刷新热列，防止乱序补报回退。
            AND $15 >= COALESCE(
                  NULLIF(monitored_hosts.raw_metrics->>'collected_at', '')::timestamptz,
                  '-infinity'::timestamptz
                )
          RETURNING id, status",
    )
    .bind(&machine_id)
    .bind(&last_trimmed.hostname)
    .bind(&ip)
    .bind(&last_trimmed.os)
    .bind(&last_trimmed.kernel)
    .bind(&last_trimmed.arch)
    .bind(&last_trimmed.agent_version)
    .bind(last_report.cpu.usage_pct)
    .bind(mem_pct)
    .bind(disk_pct)
    .bind(temp)
    .bind(uptime_secs)
    .bind(&raw_metrics)
    .bind(min_gap_secs)
    .bind(*last_collected_at)
    .fetch_optional(&mut *tx)
    .await;
    let (agent_id, status, snapshot_applied) = match upsert {
        Ok(Some((id, status))) => (id, status, true),
        Ok(None) => {
            // 0 行有两种原因：频控闸门未放行，或本帧 collected_at 早于库内
            // 最新事件时间。后者不回退热列，但单独续 last_seen 以维持在线；
            // 前者仍返回 429，不借旧帧绕过最小上报间隔。
            let stale_touch = sqlx::query_as::<_, (Uuid, String)>(
                r"UPDATE monitored_hosts
                     SET last_seen = NOW(),
                         status = CASE WHEN status = 'offline' THEN 'active' ELSE status END
                   WHERE machine_id = $1
                     AND (last_seen IS NULL
                          OR last_seen < NOW() - make_interval(secs => $3))
                     AND COALESCE(
                           NULLIF(raw_metrics->>'collected_at', '')::timestamptz,
                           '-infinity'::timestamptz
                         ) > $2
               RETURNING id, status",
            )
            .bind(&machine_id)
            .bind(*last_collected_at)
            .bind(min_gap_secs)
            .fetch_optional(&mut *tx)
            .await;
            match stale_touch {
                Ok(Some((id, status))) => (id, status, false),
                Ok(None) => {
                    return error_json(StatusCode::TOO_MANY_REQUESTS, "上报过于频繁，请稍后再试");
                }
                Err(e) => {
                    foims_common::log_error!("log.agent.ingest_db_error", error = e);
                    return error_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "入库失败：monitored_hosts 写入出错",
                    );
                }
            }
        }
        Err(e) => {
            foims_common::log_error!("log.agent.ingest_db_error", error = e);
            return error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "入库失败：monitored_hosts 写入出错",
            );
        }
    };
    // 注册竞态窗口内被禁用（前置拒收检查之后、upsert 之前置 disabled）：同样拒收
    if status == "disabled" {
        return error_json(StatusCode::FORBIDDEN, "Agent 已被禁用，禁止上报");
    }
    if let Err(e) = tx.commit().await {
        foims_common::log_error!("log.agent.ingest_db_error", error = e);
        return error_json(StatusCode::INTERNAL_SERVER_ERROR, "入库失败：事务提交出错");
    }

    // 事务提交成功后才喂入聚合器：新主机回滚时不会留下指向不存在 host 的桶，
    // 也不会把未确认入库的帧计入趋势。
    for (report, collected_at, _) in &valid {
        let mem = mem_usage_pct(report.memory.total, report.memory.used);
        let disk = disk_usage_pct(&report.disks);
        let frame_temp = max_temp(&report.sensors);
        // 流量合计（bit/s）：各网卡求和，无网卡为 null；键名与 SNMP 轮询快照一致
        let snapshot = json!({
            "cpu": report.cpu.usage_pct,
            "mem": mem,
            "disk": disk,
            "temp": frame_temp,
            "rx_bps": sum_net_bps(&report.nets, |n| n.rx_bps),
            "tx_bps": sum_net_bps(&report.nets, |n| n.tx_bps),
        });
        ctx.metrics.ingest(agent_id, *collected_at, &snapshot);
    }

    // 实时快照（不落库）：仅本帧确实推进 DB 热列时覆盖内存注册表；旧补报
    // 只续 last_seen，不能在进程重启后用旧时刻回填一个比 DB 更旧的快照。
    // machine_id 为键使删除主机后重注册（新 host_id）自动覆盖旧条目。
    if snapshot_applied {
        ctx.agent_live.upsert(agent_live_snapshot(
            agent_id,
            machine_id.clone(),
            last_trimmed.hostname.clone(),
            ip.clone(),
            last_trimmed.os.clone(),
            last_report,
            *last_collected_at,
        ));
    }

    // 批量观测日志：单帧上报不产生噪音，仅多帧或有丢弃时记录
    if valid.len() > 1 || dropped > 0 {
        foims_common::log_info!(
            "log.agent.ingest_batch",
            agent_id = agent_id,
            frames = valid.len(),
            dropped = dropped
        );
    }

    // 告警评估：只有热列实际应用的新帧才能驱动状态机；旧补报不得制造
    // 新告警或把仍在持续的告警误判恢复。其内部失败自行记日志，不影响响应。
    if snapshot_applied {
        let values = crate::alerts::MetricValues {
            cpu_pct: Some(last_report.cpu.usage_pct),
            mem_pct,
            disk_pct,
            temp_c: temp,
        };
        let host = crate::alert_episode::HostRef {
            id: agent_id,
            hostname: last_trimmed.hostname.clone(),
            ip,
        };
        ctx.alerts.evaluate_host(&host, values).await;
    }

    // 响应体：上报链路无控制面语义（上报节奏由 agent 采集节拍驱动、无远程
    // 开关、client 版本独立自管理），回空 JSON 对象即可；agent 端不解析
    // 响应体，成功以 HTTP 200 判定
    (StatusCode::OK, Json(json!({})))
}

#[cfg(test)]
mod tests;
