//! 设备 SNMP 配置与 IP 的只读查询（仅读 devices/interface_ips 表，
//! 不依赖资源域代码，供 SNMP 域内采集与 handler 使用）。

use uuid::Uuid;

use foims_common::{AppError, msg};

use super::DeviceForSnmp;

/// 读设备 SNMP 配置行与探测用 IP（IP 口径见 [`foims_common::db::device_probe_ip`]）。
pub async fn get_device_snmp_config(
    pool: &sqlx::PgPool,
    device_id: &Uuid,
) -> Result<(DeviceForSnmp, Option<String>), AppError> {
    let switch = sqlx::query_as::<_, DeviceForSnmp>(
        r"SELECT
            id, name, snmp_version, snmp_community,
            snmp_username, snmp_auth_protocol,
            snmp_auth_password, snmp_priv_protocol,
            snmp_priv_password, snmp_port
        FROM devices WHERE id = $1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AppError::Database(msg("server.error.database").with("error", e)))?
    .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;

    let ip_address = foims_common::db::device_probe_ip(pool, device_id)
        .await
        .map_err(|e| AppError::Database(msg("server.error.database").with("error", e)))?;

    Ok((switch, ip_address))
}
