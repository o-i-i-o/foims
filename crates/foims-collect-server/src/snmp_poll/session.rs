//! SNMP 会话建立与 MIB-II 系统组读取。
//!
//! 全部为单次采集的只读辅助操作；识别错误向上传播，缺失的可选 OID
//! 仍按原语义容忍，避免影响其余资源指标。

use async_snmp::transport::UdpHandle;
use async_snmp::{Client, Oid};
use chrono::Utc;
use serde_json::Value as JsonValue;
use sqlx::PgPool;

use foims_snmp::collect::metrics as snmp_metrics;
use foims_snmp::core::format_snmp_error;
use foims_snmp::vendor;

/// 单台设备本轮 SNMP 采集结果（MIB-II 系统组）。
pub(super) struct SnmpSysInfo {
    /// sysObjectID（识别入口）
    pub(super) object_id: Option<Oid>,
    /// sysName（trim 后为空时回落设备名，由调用方处理）
    pub(super) hostname: Option<String>,
    /// sysDescr（设备描述串）
    pub(super) os: Option<String>,
    /// 主机开机时长换算秒（hrSystemUptime 优先，回落 sysUpTime）
    pub(super) uptime_secs: Option<i64>,
    /// uptime 来源（"hr"/"sys"）：来源切换时数值不可比，跳过重启判定
    pub(super) uptime_source: Option<&'static str>,
    /// 设备时间偏差秒（hrSystemDate − 服务器时间；不可解析为 None）
    pub(super) time_offset_secs: Option<i32>,
}

/// 读取上一轮差值状态（raw_metrics 私有键 `_snmp_state`）；行不存在/
/// 键缺失/结构不合法时返回 None（首轮不出差值指标，状态本轮重建）。
pub(super) async fn load_snmp_state(
    pool: &PgPool,
    machine_id: &str,
) -> Option<snmp_metrics::SnmpState> {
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
pub(super) async fn connect_snmp(
    params: &foims_snmp::SnmpParams,
) -> Result<Client<UdpHandle>, String> {
    foims_snmp::core::open_session(params)
        .await
        .map_err(|e| format!("创建SNMP会话失败: {}", e.message().log_string()))
}

/// 读取系统组（sysObjectID/sysName/sysDescr + 开机时长，同一会话顺序
/// 请求，缺失容忍）。
pub(super) async fn read_system_info(client: &Client<UdpHandle>) -> SnmpSysInfo {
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

    // 设备时间偏差：hrSystemDate 可解析时算与服务器时间的偏移秒，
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

/// 设备识别：静态双通道（前缀/描述词/正则）优先；全未命中且注册表
/// 存在探测规则时预取探测 OID 值走探测通道（与实时探测 live::probe 同语义）。
/// 未命中具体 profile 时回落 generic；注册表加载或计划缺失返回失败。
pub(super) async fn identify_device(
    client: &Client<UdpHandle>,
    object_id: Option<&Oid>,
    descr: Option<&str>,
) -> Result<vendor::Identity, String> {
    let identity = foims_snmp::live::identify_with_probe(client, object_id, descr)
        .await
        .map_err(|error| format!("SNMP profile 注册表不可用: {error}"))?;
    tracing::debug!(
        "SNMP 趋势识别: profile={}, brand={}, platform={}",
        identity.profile.id,
        identity.brand,
        identity.platform.unwrap_or("unknown")
    );
    Ok(identity)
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
