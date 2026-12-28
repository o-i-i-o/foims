//! UPSERT 后的逐行最终状态校验与设备空间位置校验。

use super::support::*;

/// 专项校验：IP 地址必须属于设备所在房间绑定的网段
/// （房间未绑定任何网段时不做归属限制；snmp_neighbor_entries 为 SNMP 发现数据，
/// 可能含外来地址，不做此校验）。
/// UPSERT 后的逐行业务校验入口。数据库中的最终行已经包含未在 CSV 中
/// 提供的旧列，因此范围、SNMP 等规则不能只看本次 `values`。
pub(super) async fn validate_import_business_row(
    conn: &mut PgConnection,
    spec: &crate::spec::TableSpec,
    values: &ResolvedValues,
    row_id: &str,
    row: &CsvRow,
) -> DataResult<()> {
    let context = |error: foims_common::AppMessage| {
        DataError::Validation(error.with("table", spec.table).with("row", row.row_no))
    };
    let uuid = uuid::Uuid::parse_str(row_id).map_err(|_| {
        DataError::Internal(msg("server.import_export.spec_missing").with("column", "id"))
    })?;
    let required_i32 = |column: &str| -> Option<i32> {
        values
            .get(column)
            .and_then(|value| value.as_deref())
            .and_then(|value| value.parse::<i32>().ok())
    };
    // 布局坐标在数据库中为 NOT NULL；空 CSV 值表示沿用默认值或旧行。
    // 校验必须读取最终行，否则只更新 x 的行会把未提供的 width/height
    // 错当成 0 而拒绝。
    let final_layout: Option<(i32, i32, i32, i32, i32)> = if matches!(
        spec.table,
        "workstation_layouts" | "cabinet_layouts" | "element_layouts"
    ) {
        Some(
            sqlx::query_as(
                "SELECT x, y, width, height, rotation FROM (
                        SELECT id, x, y, width, height, rotation FROM workstation_layouts
                        UNION ALL SELECT id, x, y, width, height, rotation FROM cabinet_layouts
                        UNION ALL SELECT id, x, y, width, height, rotation FROM element_layouts
                    ) layout WHERE id = $1",
            )
            .bind(uuid)
            .fetch_one(&mut *conn)
            .await
            .map_err(DataError::from)?,
        )
    } else {
        None
    };
    let check_i32 = |column: &str,
                     value: i32,
                     validator: fn(i32) -> Result<(), validator::ValidationError>|
     -> DataResult<()> {
        validator(value).map_err(|_| {
            context(
                msg("server.common.invalid_param")
                    .with("param", column)
                    .with("value", value),
            )
        })
    };

    match spec.table {
        "cabinets" => {
            if let Some(capacity) = required_i32("capacity") {
                check_i32("capacity", capacity, |value| {
                    if (1..=48).contains(&value) {
                        Ok(())
                    } else {
                        Err(validator::ValidationError::new("capacity"))
                    }
                })?;
            }
            if let Some(power) = required_i32("total_power_watts") {
                check_i32(
                    "total_power_watts",
                    power,
                    foims_models::validate_power_watts,
                )?;
            }
        }
        "rooms" => {
            if let Some(power) = required_i32("total_power_watts") {
                check_i32(
                    "total_power_watts",
                    power,
                    foims_models::validate_power_watts,
                )?;
            }
            // 组织/房型与现存子项的兼容在全部工位、机柜行写入后统一复核，
            // 允许同一批 CSV 先换组织、再修正管理人或调整子项。
        }
        "positions" => {
            let current: Option<(i32, i32)> =
                sqlx::query_as("SELECT start_u, end_u FROM positions WHERE id = $1")
                    .bind(uuid)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(DataError::from)?;
            if let Some((start_u, end_u)) = current {
                // 范围只检查本次显式提供的列，避免历史旧值阻断无关字段更新。
                for (column, value) in [("start_u", start_u), ("end_u", end_u)] {
                    if required_i32(column).is_some() {
                        check_i32(column, value, |range| {
                            if (1..=48).contains(&range) {
                                Ok(())
                            } else {
                                Err(validator::ValidationError::new("u_range"))
                            }
                        })?;
                    }
                }
                if start_u > end_u {
                    return Err(context(msg("server.position.validation.u_order_invalid")));
                }
            }
        }
        "devices" => {
            for (column, port) in [
                ("snmp_port", required_i32("snmp_port")),
                ("ipmi_port", required_i32("ipmi_port")),
            ] {
                if let Some(port) = port
                    && !(1..=65535).contains(&port)
                {
                    return Err(context(
                        msg("server.common.invalid_param")
                            .with("param", column)
                            .with("value", port),
                    ));
                }
            }
            if let Some(power) = required_i32("power_watts") {
                check_i32("power_watts", power, foims_models::validate_power_watts)?;
            }
            validate_imported_device_snmp(conn, uuid, values, row).await?;
        }
        "device_interfaces" => {
            for column in ["vlan_id", "native_vlan_id"] {
                if let Some(vlan) = required_i32(column) {
                    check_i32(column, vlan, foims_models::validate_vlan_id_option)?;
                }
            }
        }
        "employees" => {
            if let Some(Some(email)) = values.get("email")
                && !email.is_empty()
                && !email.contains('@')
            {
                return Err(context(msg("server.common.validation.email_format")));
            }
            if let Some(Some(phone)) = values.get("phone")
                && !phone.is_empty()
                && !foims_models::is_valid_phone(phone)
            {
                return Err(context(msg("server.employee.validation.phone_invalid")));
            }
        }
        "network_cidrs" => {
            // 原始文本必须先满足严格 CIDR 规则；PostgreSQL 会规范化主机位，
            // 仅读回最终行无法发现 "10.0.0.1/24" 这类非法请求。
            foims_models::validate_cidr_fields(
                values.get("ipv4_cidr").and_then(|v| v.as_deref()),
                values.get("ipv6_cidr").and_then(|v| v.as_deref()),
                values.get("ipv4_gateway").and_then(|v| v.as_deref()),
                values.get("ipv6_gateway").and_then(|v| v.as_deref()),
            )
            .map_err(|error| {
                let key = match error.code.as_ref() {
                    "server.network.validation.gateway_format" => {
                        "server.network.validation.gateway_format"
                    }
                    _ => "server.network.validation.cidr_format",
                };
                context(msg(key))
            })?;
            // 重叠、区域包含和存量 IP 越界在所有网段/IP 行写入后按最终状态复核。
        }
        "network_regions" => {
            // 区域包含校验延后到 network_cidrs 全部写入后执行，避免同批
            // 先收缩区域、后修正下辖网段时被中间状态误拒。
        }
        "workstation_layouts" | "cabinet_layouts" | "element_layouts" => {
            let Some((x, y, width, height, rotation)) = final_layout else {
                return Err(DataError::Internal(
                    msg("server.import_export.spec_missing").with("column", "layout"),
                ));
            };
            let position = foims_models::Position {
                x: f64::from(x),
                y: f64::from(y),
                width: f64::from(width),
                height: f64::from(height),
                rotation: f64::from(rotation),
            };
            foims_models::validate_position_coords(&position)
                .map_err(|_| context(msg("server.visualization.position_invalid")))?;
            if spec.table == "workstation_layouts" {
                let layout: Option<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as(
                    "SELECT workstation_id, room_id FROM workstation_layouts WHERE id = $1",
                )
                .bind(uuid)
                .fetch_optional(&mut *conn)
                .await
                .map_err(DataError::from)?;
                if let Some((workstation_id, room_id)) = layout {
                    foims_resource::room::validate_workstation_layout_room(
                        conn,
                        workstation_id,
                        room_id,
                    )
                    .await
                    .map_err(|error| contextual_data_error(error, spec.table, row.row_no))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct CurrentSnmpConfig {
    snmp_version: Option<String>,
    snmp_username: Option<String>,
    snmp_auth_protocol: Option<String>,
    snmp_auth_password: Option<String>,
    snmp_priv_protocol: Option<String>,
    snmp_priv_password: Option<String>,
}

/// 读取设备最终 SNMP 行并复用资源 API 的 USM 校验。
pub(super) async fn validate_imported_device_snmp(
    conn: &mut PgConnection,
    device_id: uuid::Uuid,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let current: Option<CurrentSnmpConfig> = sqlx::query_as(
        "SELECT snmp_version, snmp_username, snmp_auth_protocol, \
                snmp_auth_password, snmp_priv_protocol, snmp_priv_password \
         FROM devices WHERE id = $1",
    )
    .bind(device_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let Some(current) = current else {
        return Ok(());
    };
    let new_auth = values
        .get("snmp_auth_password")
        .and_then(|value| value.as_deref());
    let new_priv = values
        .get("snmp_priv_password")
        .and_then(|value| value.as_deref());
    foims_resource::device::validate_imported_snmp_config(
        current.snmp_version.as_deref(),
        current.snmp_username.as_deref(),
        current.snmp_auth_protocol.as_deref(),
        current.snmp_priv_protocol.as_deref(),
        foims_resource::device::ImportedSnmpSecrets {
            auth_password: new_auth,
            priv_password: new_priv,
            existing_auth_password: current.snmp_auth_password.as_deref(),
            existing_priv_password: current.snmp_priv_password.as_deref(),
        },
    )
    .await
    .map_err(|error| contextual_data_error(error, "devices", row.row_no))
}

/// 专项校验：IP 必须属于设备房间已绑定的所选子网，且地址落在该子网 CIDR 内。
pub(super) async fn validate_ip_in_room(
    conn: &mut PgConnection,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let read_uuid = |column: &str| -> DataResult<uuid::Uuid> {
        let text = values.get(column).cloned().flatten().unwrap_or_default();
        uuid::Uuid::parse_str(&text).map_err(|_| {
            DataError::Validation(
                msg("server.import_export.required_field_missing")
                    .with("table", "interface_ips")
                    .with("row", row.row_no)
                    .with("column", column),
            )
        })
    };
    let interface_id = read_uuid("device_interface_id")?;
    let subnet_id = read_uuid("subnet_id")?;
    let ip_address = values
        .get("ip_address")
        .cloned()
        .flatten()
        .unwrap_or_default();
    foims_resource::room::validate_ip_room_binding(conn, interface_id, subnet_id, &ip_address)
        .await
        .map_err(
            |error| match contextual_data_error(error, "interface_ips", row.row_no) {
                DataError::Validation(message) => {
                    DataError::Validation(message.with("ip", &ip_address))
                }
                other => other,
            },
        )
}

/// 专项校验：设备的空间挂载点（不变量 I1/I5）。
///
/// - `workstation_id` 与 `position_id` 互斥（同时设置则 room_id 无法
///   同时满足两个父级房间，入库必因触发器失败）；
/// - 工位/机位所属房间必须等于 `room_id`，避免导入绕过应用层联动
///   写出不一致的去规范化副本。
///
/// 缺省列（CSV 未提供）不做约束，由库侧触发器/CHECK 兜底。
pub(super) async fn validate_device_location(
    conn: &mut PgConnection,
    cache: &mut HashMap<String, Option<bool>>,
    values: &ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let read = |key: &str| values.get(key).cloned().flatten().unwrap_or_default();
    let workstation_id = read("workstation_id");
    let position_id = read("position_id");
    let room_id = read("room_id");

    if !workstation_id.is_empty() && !position_id.is_empty() {
        return Err(DataError::Validation(
            msg("server.import_export.workstation_position_conflict")
                .with("table", "devices")
                .with("row", row.row_no)
                .with("column", "position"),
        ));
    }

    if room_id.is_empty() {
        return Ok(());
    }

    // 父级房间与 room_id 不一致视为病态数据；同一挂载点跨行复用结果。
    let location_id = if !workstation_id.is_empty() {
        format!("workstation:{workstation_id}:{room_id}")
    } else if !position_id.is_empty() {
        format!("position:{position_id}:{room_id}")
    } else {
        return Ok(());
    };
    let mismatch = if let Some(hit) = cache.get(&location_id) {
        *hit
    } else {
        let queried = if !workstation_id.is_empty() {
            sqlx::query_scalar::<_, bool>(
                "SELECT room_id IS DISTINCT FROM $2::uuid FROM workstations WHERE id = $1::uuid",
            )
            .bind(&workstation_id)
            .bind(&room_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?
        } else {
            sqlx::query_scalar::<_, bool>(
                r"SELECT c.room_id IS DISTINCT FROM $2::uuid
                   FROM positions p JOIN cabinets c ON p.cabinet_id = c.id
                   WHERE p.id = $1::uuid",
            )
            .bind(&position_id)
            .bind(&room_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?
        };
        cache.insert(location_id, queried);
        queried
    };

    match mismatch {
        // 引用不存在时留给外键报错（与其它 Ref 列的语义一致）
        None => Ok(()),
        Some(true) => Err(DataError::Validation(
            msg("server.import_export.room_mismatch")
                .with("table", "devices")
                .with("row", row.row_no)
                .with("column", "room_name"),
        )),
        Some(false) => Ok(()),
    }
}
