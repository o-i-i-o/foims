//! 未知设备登记（docs/SNMP模块重构方案.md §6.5「未知设备发现」）：
//! 识别未命中（generic 兜底）时把 sysObjectID + sysDescr upsert 到
//! `snmp_unknown_devices` 表（首见/末见/次数），替代「跟随上游自动获得
//! 覆盖」的旧模式——运维定期看这张表决定补哪些品牌 profile。
//!
//! 登记点收敛在趋势轮询（snmp_poll）：趋势路径 5 分钟覆盖全部已配置
//! SNMP 设备，实时路径设备集为其子集，重复登记无增益。记录走后台旁路
//! （best-effort）：spawn 独立任务入库，失败仅记日志，不阻塞识别与采集。

use async_snmp::Oid;
use sqlx::PgPool;

use crate::vendor::Identity;

/// 识别未命中时登记未知设备（后台旁路，best-effort）。
///
/// `identity` 为本轮识别结果；`sys_object_id`/`sys_descr` 为系统组原始
/// 证据（两者全空时不登记——无识别价值）。profile 非 generic（已识别）
/// 时不登记。
pub fn record_if_unknown(
    pool: &PgPool,
    identity: &Identity,
    sys_object_id: Option<&Oid>,
    sys_descr: Option<&str>,
) {
    if identity.profile.id != crate::vendor::registry::GENERIC_ID {
        return;
    }
    let object_id = sys_object_id.map_or(String::new(), |o| o.to_string());
    let descr = sys_descr.map(normalize_descr).unwrap_or_default();
    if object_id.is_empty() && descr.is_empty() {
        return;
    }
    // 证据键：优先 sysObjectID（稳定标识）；无 objectID 时退化为归一化
    // sysDescr 前缀。避免完整 sysDescr（含版本号/uptime 等易变字段）进入
    // 唯一键导致持续新增行（§P3-5）。
    let evidence_key = if object_id.is_empty() {
        descr.chars().take(EVIDENCE_KEY_MAX).collect::<String>()
    } else {
        object_id.chars().take(EVIDENCE_KEY_MAX).collect::<String>()
    };
    let pool = pool.clone();
    tokio::spawn(async move {
        let result = sqlx::query(
            r"INSERT INTO snmp_unknown_devices (evidence_key, sys_object_id, sys_descr, first_seen, last_seen, hit_count)
              VALUES ($1, $2, $3, NOW(), NOW(), 1)
              ON CONFLICT (evidence_key) DO UPDATE SET
                  sys_object_id = EXCLUDED.sys_object_id,
                  sys_descr = EXCLUDED.sys_descr,
                  last_seen = EXCLUDED.last_seen,
                  hit_count = snmp_unknown_devices.hit_count + 1",
        )
        .bind(&evidence_key)
        .bind(&object_id)
        .bind(&descr)
        .execute(&pool)
        .await;
        if let Err(e) = result {
            tracing::warn!("SNMP 未知设备登记失败（旁路忽略）: object_id={object_id}: {e}");
        }
    });
}

/// 未知设备证据键最大长度（与库表 VARCHAR(255) 对齐）。
const EVIDENCE_KEY_MAX: usize = 255;

/// sysDescr 归一：折叠空白并截断，降低易变/超长描述造成的键膨胀。
fn normalize_descr(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}
