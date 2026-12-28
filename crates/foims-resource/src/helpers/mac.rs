use super::*;

// MAC 唯一性

/// 归一 MAC 的 SQL 表达式（与 [`foims_common::net::normalize_mac`] 同口径）。
///
/// 库中存量 MAC 大小写与分隔符不统一，比对必须两侧同经归一，
/// 否则同一物理网卡可被写成两个“不同”值绕过唯一性。
const MAC_KEY_SQL: &str = "translate(upper(mac_address), ':-. ', '')";

/// `device_interfaces` 的 MAC 表达式唯一索引名（与 [`MAC_KEY_SQL`] 同表达式，
/// 定义见 foims-init 的表索引清单），用于把并发撞约束映射为精确错误。
pub(crate) const MAC_UNIQUE_INDEX: &str = "uq_device_interfaces_mac_key";

/// 校验并归一 MAC 录入值：空白视同未填写；格式非法拒绝；合法转规范形态。
///
/// 所有人工录入入口（设备保存、网口新建/修改）都经此函数，
/// 保证落库形态唯一、可比对。
pub(crate) fn normalize_mac_input(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(raw) = raw.map(str::trim).filter(|m| !m.is_empty()) else {
        return Ok(None);
    };
    if !foims_common::net::valid_mac(raw) {
        return Err(AppError::Validation(msg(
            "server.device.validation.mac_format",
        )));
    }
    Ok(Some(foims_common::net::canonical_mac(raw)))
}

/// MAC 全局唯一预检：一物理网卡只允许出现一个网口。
///
/// `exclude_port_id` 供更新路径排除网口自身。调用方负责把 MAC 归一为
/// 规范形态再落库（见 [`foims_common::net::canonical_mac`]），
/// 本函数只做冲突判定。
///
/// 注：表达式内插的是 crate 内静态字面量，无拼接注入面。
pub(crate) async fn ensure_mac_available<'e, E>(
    executor: E,
    mac: &str,
    exclude_port_id: Option<Uuid>,
) -> Result<(), AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let mut builder = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        "SELECT id FROM device_interfaces WHERE mac_address IS NOT NULL AND ",
    );
    builder.push(MAC_KEY_SQL);
    builder.push(" = ");
    builder.push_bind(foims_common::net::normalize_mac(mac));
    builder.push(" AND (");
    builder.push_bind(exclude_port_id);
    builder.push("::uuid IS NULL OR id != ");
    builder.push_bind(exclude_port_id);
    builder.push(") LIMIT 1");

    let occupied: Option<Uuid> = builder
        .build_query_scalar()
        .persistent(false)
        .fetch_optional(executor)
        .await?;
    if occupied.is_some() {
        return Err(AppError::Conflict(
            msg("server.device.interface.mac_exists")
                .with("mac", foims_common::net::canonical_mac(mac)),
        ));
    }
    Ok(())
}
