//! 房间、机柜与设备功率的最终集合复核。

use super::support::*;

/// 房间功率上限批量复核：一次 SUM 取出本批涉及房间的最终分配值。
pub(super) async fn validate_room_power_batch(
    conn: &mut PgConnection,
    limits: &[(String, i32)],
) -> DataResult<()> {
    if limits.is_empty() {
        return Ok(());
    }
    let ids = limits
        .iter()
        .filter_map(|(id, _)| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT room_id::text, COALESCE(SUM(power_watts), 0) \
         FROM devices WHERE room_id = ANY($1::uuid[]) GROUP BY room_id",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let allocated = rows.into_iter().collect::<HashMap<_, _>>();
    for (room_id, total) in limits {
        let used = allocated.get(room_id).copied().unwrap_or_default();
        if used > i64::from(*total) {
            return Err(DataError::Validation(
                msg("server.room.power_exceeded")
                    .with("allocated", used)
                    .with("total", total),
            ));
        }
    }
    Ok(())
}

/// 机柜功率上限批量复核：一次 SUM 取出本批涉及机柜的最终分配值。
pub(super) async fn validate_cabinet_power_batch(
    conn: &mut PgConnection,
    limits: &[(String, i32)],
) -> DataResult<()> {
    if limits.is_empty() {
        return Ok(());
    }
    let ids = limits
        .iter()
        .filter_map(|(id, _)| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id::text, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1::uuid[]) GROUP BY p.cabinet_id",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let allocated = rows.into_iter().collect::<HashMap<_, _>>();
    for (cabinet_id, total) in limits {
        let used = allocated.get(cabinet_id).copied().unwrap_or_default();
        if used > i64::from(*total) {
            return Err(DataError::Validation(
                msg("server.cabinet.power_exceeded")
                    .with("allocated", used)
                    .with("total", total),
            ));
        }
    }
    Ok(())
}

/// 本批设备功率的集合校验。所有 upsert 已落库，SUM 包含最终状态；
/// 房间→机柜的锁序与 API 一致，避免与并发设备写入交错。
pub(super) async fn validate_devices_power(
    conn: &mut PgConnection,
    device_ids: &[String],
) -> DataResult<()> {
    let ids = device_ids
        .iter()
        .map(|id| {
            uuid::Uuid::parse_str(id).map_err(|e| {
                DataError::Internal(msg("server.import_export.spec_missing").with("error", e))
            })
        })
        .collect::<DataResult<Vec<_>>>()?;
    let devices: Vec<(String, Option<String>, Option<i32>)> = sqlx::query_as(
        "SELECT room_id::text, position_id::text, power_watts \
         FROM devices WHERE id = ANY($1::uuid[])",
    )
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;

    let mut room_ids: HashSet<String> = HashSet::new();
    let mut position_ids: HashSet<String> = HashSet::new();
    let mut room_max_power: HashMap<String, i32> = HashMap::new();
    let mut position_power: HashMap<String, i32> = HashMap::new();
    for (room_id, position_id, power) in devices {
        let power = power.unwrap_or(0).max(0);
        room_ids.insert(room_id.clone());
        *room_max_power.entry(room_id).or_default() = room_max_power
            .get(&room_id)
            .copied()
            .unwrap_or_default()
            .max(power);
        if let Some(position_id) = position_id {
            position_ids.insert(position_id.clone());
            position_power.insert(position_id, power);
        }
    }

    let mut room_ids = room_ids.into_iter().collect::<Vec<_>>();
    room_ids.sort();
    let room_uuids = room_ids
        .iter()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let room_limits: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT id::text, total_power_watts FROM rooms \
         WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
    )
    .bind(&room_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let room_allocated: Vec<(String, i64)> = sqlx::query_as(
        "SELECT room_id::text, COALESCE(SUM(power_watts), 0) \
         FROM devices WHERE room_id = ANY($1::uuid[]) GROUP BY room_id",
    )
    .bind(&room_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let room_allocated = room_allocated.into_iter().collect::<HashMap<_, _>>();
    for (room_id, total) in room_limits {
        let Some(total) = total else {
            continue;
        };
        let allocated = room_allocated.get(&room_id).copied().unwrap_or_default();
        if allocated > i64::from(total) {
            return Err(DataError::Validation(
                msg("server.device.room_power_exceeded")
                    .with("allocated", allocated)
                    .with(
                        "power",
                        room_max_power.get(&room_id).copied().unwrap_or_default(),
                    )
                    .with("total", total),
            ));
        }
    }

    if position_ids.is_empty() {
        return Ok(());
    }
    let position_ids = position_ids.into_iter().collect::<Vec<_>>();
    let positions: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT id::text, cabinet_id::text FROM positions WHERE id = ANY($1::uuid[])",
    )
    .bind(
        position_ids
            .iter()
            .filter_map(|id| uuid::Uuid::parse_str(id).ok())
            .collect::<Vec<_>>(),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let positions_map = positions.into_iter().collect::<HashMap<_, _>>();
    let cabinet_ids = positions_map
        .values()
        .flatten()
        .cloned()
        .collect::<HashSet<_>>();
    let cabinet_ids = cabinet_ids.into_iter().collect::<Vec<_>>();
    let cabinet_uuids = cabinet_ids
        .iter()
        .filter_map(|id| uuid::Uuid::parse_str(id).ok())
        .collect::<Vec<_>>();
    let cabinet_limits: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT id::text, total_power_watts FROM cabinets \
         WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
    )
    .bind(&cabinet_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let cabinet_allocated: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.cabinet_id::text, COALESCE(SUM(d.power_watts), 0) \
         FROM devices d JOIN positions p ON d.position_id = p.id \
         WHERE p.cabinet_id = ANY($1::uuid[]) GROUP BY p.cabinet_id",
    )
    .bind(&cabinet_uuids)
    .fetch_all(&mut *conn)
    .await
    .map_err(DataError::from)?;
    let cabinet_allocated = cabinet_allocated.into_iter().collect::<HashMap<_, _>>();
    let mut cabinet_max_power: HashMap<String, i32> = HashMap::new();
    for (position_id, power) in position_power {
        if let Some(Some(cabinet_id)) = positions_map.get(&position_id) {
            let current = cabinet_max_power.entry(cabinet_id.clone()).or_default();
            *current = (*current).max(power);
        }
    }
    for (cabinet_id, total) in cabinet_limits {
        let Some(total) = total else {
            continue;
        };
        let allocated = cabinet_allocated
            .get(&cabinet_id)
            .copied()
            .unwrap_or_default();
        if allocated > i64::from(total) {
            return Err(DataError::Validation(
                msg("server.device.cabinet_power_exceeded")
                    .with("allocated", allocated)
                    .with(
                        "power",
                        cabinet_max_power
                            .get(&cabinet_id)
                            .copied()
                            .unwrap_or_default(),
                    )
                    .with("total", total),
            ));
        }
    }
    Ok(())
}
