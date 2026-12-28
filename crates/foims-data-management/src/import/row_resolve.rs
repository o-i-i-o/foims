//! 单个 CSV 单元格到数据库值的转换、枚举校验与凭据加密。

use super::support::*;

/// 枚举列白名单：`(表, 列, 大小写不敏感, 允许值)`。与建表 CHECK 约束及
/// API 白名单同步维护——CHECK 违反整批回滚且只有通用文案，导入在入库前
/// 按列拦截；大小写不敏感列（room_type，约束值为大写）先规范化再入库，
/// 与 API 的 to_uppercase 同口径。
const ENUM_WHITELISTS: &[(&str, &str, bool, &[&str])] = &[
    (
        "devices",
        "device_type",
        false,
        &[
            "desktop",
            "laptop",
            "printer",
            "server",
            "network_device",
            "switch",
            "camera",
            "phone",
            "other",
        ],
    ),
    ("devices", "snmp_version", false, &["v1", "v2c", "v3"]),
    ("devices", "ipmi_auth_algo", false, &["sha1", "sha256"]),
    (
        "device_templates",
        "device_type",
        false,
        &[
            "desktop",
            "laptop",
            "printer",
            "server",
            "network_device",
            "switch",
            "camera",
            "phone",
            "other",
        ],
    ),
    (
        "rooms",
        "room_type",
        true,
        &[
            "OFFICE",
            "LOBBY",
            "RECEPTION",
            "DATA_CENTER",
            "TELECOM_CLOSET",
            "OTHER",
        ],
    ),
    ("employees", "gender", false, &["male", "female", "unknown"]),
    (
        "device_nics",
        "card_type",
        false,
        &["pcie", "onboard", "usb", "virtual", "wwan", "wifi", "other"],
    ),
    (
        "device_interfaces",
        "physical_type",
        false,
        &[
            "rj45",
            "sfp",
            "sfp_plus",
            "sfp28",
            "qsfp_plus",
            "qsfp28",
            "wifi",
            "virtual",
            "other",
        ],
    ),
    (
        "device_interfaces",
        "interface_role",
        false,
        &["management", "business", "loopback", "uplink", "other"],
    ),
    (
        "device_interfaces",
        "port_type",
        false,
        &["access", "trunk", "hybrid", "uplink", "stack", "console"],
    ),
    (
        "device_interfaces",
        "status",
        false,
        &["up", "down", "admin-down"],
    ),
    (
        "cable_links",
        "a_endpoint_type",
        false,
        &["net_outlet", "device_interface", "patch_panel"],
    ),
    (
        "cable_links",
        "b_endpoint_type",
        false,
        &["net_outlet", "device_interface", "patch_panel"],
    ),
    (
        "cable_links",
        "link_type",
        false,
        &["ethernet", "fiber", "console"],
    ),
    ("interface_ips", "status", false, &["active", "inactive"]),
    (
        "topology_connections",
        "connection_type",
        false,
        &["physical", "logical"],
    ),
    (
        "topology_connection_members",
        "side",
        false,
        &["source", "target"],
    ),
];

/// 单行解析：普通列清洗校验、引用列解析为 UUID、设备凭据加密。
/// 返回 数据库列 → 值（None 显式 NULL；缺省列不在映射中）。
pub(super) async fn resolve_row<P: DataProvider>(
    conn: &mut PgConnection,
    resolver: &mut Resolver,
    provider: &P,
    spec: &TableSpec,
    meta: &TableMeta,
    row: &CsvRow,
) -> DataResult<ResolvedValues> {
    let mut values: ResolvedValues = ResolvedValues::new();

    for col in spec.columns {
        match col {
            Col::Plain(db_col) => {
                let raw = row.cells.get(*db_col).cloned().unwrap_or_default();
                let column_meta = meta.columns.get(*db_col).ok_or_else(|| {
                    DataError::Internal(
                        msg("server.import_export.spec_missing")
                            .with("table", spec.table)
                            .with("column", db_col),
                    )
                })?;
                if raw.is_empty() {
                    if column_meta.nullable {
                        values.insert(db_col.to_string(), None);
                    } else if !column_meta.has_default {
                        return Err(DataError::Validation(
                            msg("server.import_export.required_field_missing")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", db_col),
                        ));
                    }
                    // 有默认值的列缺省，交给数据库填充
                    continue;
                }
                if let Err(reason) = validate_value(column_meta, &raw) {
                    return Err(DataError::Validation(
                        reason
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", db_col)
                            .with("value", &raw),
                    ));
                }
                // 枚举白名单：按列拦截非法取值（大小写不敏感列先规范化）
                if let Some((_, _, case_insensitive, allowed)) = ENUM_WHITELISTS
                    .iter()
                    .find(|(t, c, _, _)| *t == spec.table && *c == *db_col)
                {
                    let normalized = if *case_insensitive {
                        raw.to_uppercase()
                    } else {
                        raw.clone()
                    };
                    if !allowed.contains(&normalized.as_str()) {
                        return Err(DataError::Validation(
                            msg("server.import_export.field_not_allowed")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", db_col)
                                .with("value", &raw)
                                .with("allowed", allowed.join("/")),
                        ));
                    }
                    values.insert(db_col.to_string(), Some(normalized));
                } else {
                    values.insert(db_col.to_string(), Some(raw));
                }
            }
            Col::Ref { csv, db, target } => {
                let raw = row.cells.get(*csv).cloned().unwrap_or_default();
                let nullable = meta.columns.get(*db).is_some_and(|m| m.nullable);
                if raw.is_empty() {
                    if nullable {
                        values.insert(db.to_string(), None);
                    } else {
                        return Err(DataError::Validation(
                            msg("server.import_export.required_field_missing")
                                .with("table", spec.table)
                                .with("row", row.row_no)
                                .with("column", csv),
                        ));
                    }
                    continue;
                }
                let id = resolver
                    .resolve(conn, target, &row.cells, csv, spec.table, row.row_no)
                    .await?;
                values.insert(db.to_string(), Some(id));
            }
        }
    }

    // ip_version 由地址自动推导（与 API 的 detect_ip_version 同一实现）：
    // CSV 提供的手工值可能与地址族不一致，落库后破坏按版本过滤的查询
    if spec.table == "interface_ips"
        && let Some(Some(addr)) = values.get("ip_address")
    {
        let version: i16 = foims_common::net::detect_ip_version(addr)
            .map_err(|e| DataError::Validation(e.message().clone()))?;
        values.insert("ip_version".to_string(), Some(version.to_string()));
    }

    // MAC 归一：CSV 里的 MAC 与 API/SNMP 同口径落规范形态，并做全局
    // 唯一预检（导入键为 device_id+name，同行自更新不算冲突）
    if spec.table == "device_interfaces"
        && let Some(Some(mac)) = values.get("mac_address").cloned()
    {
        let trimmed = mac.trim();
        if trimmed.is_empty() {
            values.insert("mac_address".to_string(), None);
        } else {
            if !foims_common::net::valid_mac(trimmed) {
                return Err(DataError::Validation(
                    msg("server.device.validation.mac_format")
                        .with("table", spec.table)
                        .with("row", row.row_no),
                ));
            }
            let canonical = foims_common::net::canonical_mac(trimmed);
            let conflict: Option<String> = sqlx::query_scalar(
                r"SELECT di.id::text FROM device_interfaces di
                   WHERE di.mac_address IS NOT NULL
                     AND translate(upper(di.mac_address), ':-. ', '') = $1
                     AND NOT (di.device_id = $2::uuid AND di.name = $3)
                   LIMIT 1",
            )
            .bind(foims_common::net::normalize_mac(&canonical))
            .bind(
                values
                    .get("device_id")
                    .cloned()
                    .flatten()
                    .unwrap_or_default(),
            )
            .bind(values.get("name").cloned().flatten().unwrap_or_default())
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            if conflict.is_some() {
                return Err(DataError::Validation(
                    msg("server.device.interface.mac_exists")
                        .with("table", spec.table)
                        .with("row", row.row_no)
                        .with("mac", &canonical),
                ));
            }
            values.insert("mac_address".to_string(), Some(canonical));
        }
    }

    // 设备凭据列明文 → 本实例密文
    if spec.table == "devices" {
        for col in DEVICE_SECRET_COLUMNS {
            if let Some(Some(plain)) = values.get(*col) {
                if plain.is_empty() {
                    continue;
                }
                if *col == "ipmi_password" && plain.chars().count() > 20 {
                    return Err(DataError::Validation(
                        msg("server.device.validation.ipmi_password_length")
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", *col),
                    ));
                }
                let encrypted = provider.encrypt_password(plain).await?;
                // CSV 按“明文长度 ≤ 列宽”校验，而凭据以密文落库（+28 字节
                // 再 base64 膨胀），明文贴着列宽上限时密文可能溢出；
                // 提前给出明确的校验错误，而非等到写入期 value too long
                if let Some(len) = meta.columns.get(*col).and_then(|m| m.char_len)
                    && encrypted.chars().count() > len as usize
                {
                    return Err(DataError::Validation(
                        msg("server.import_export.credential_too_long")
                            .with("table", spec.table)
                            .with("row", row.row_no)
                            .with("column", *col)
                            .with("max_len", len),
                    ));
                }
                values.insert(col.to_string(), Some(encrypted));
            }
        }
    }

    // 网卡必须属于同一设备（旧名称解析路径隐含的同设备约束）。
    if spec.table == "device_interfaces"
        && let Some(Some(nic_id)) = values.get("nic_id")
    {
        let device_id = values.get("device_id").cloned().flatten();
        let nic_device: Option<String> =
            sqlx::query_scalar("SELECT device_id::text FROM device_nics WHERE id = $1::uuid")
                .bind(nic_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(DataError::from)?;
        if nic_device.is_none() || nic_device != device_id {
            let raw = row.cells.get("nic_uuid").cloned().unwrap_or_default();
            return Err(DataError::Validation(
                msg("server.import_export.ref_not_found")
                    .with("table", spec.table)
                    .with("row", row.row_no)
                    .with("column", "nic_uuid")
                    .with("value", &raw),
            ));
        }
    }

    // 拓扑端口归属与成员一致性（依赖其余列已解析）。
    validate_topology_row(conn, spec, &values, row).await?;

    Ok(values)
}
