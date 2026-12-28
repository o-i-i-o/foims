use super::*;

/// U 位区间重叠预检（与 trg_check_position_overlap 触发器同口径）：
/// 预检返回 400；并发窗口由触发器兜底，触发 P0001 的语句统一在
/// map_err 中映射为校验错误。
pub(crate) async fn ensure_no_u_overlap(
    conn: &mut sqlx::PgConnection,
    cabinet_id: Option<Uuid>,
    start_u: i32,
    end_u: i32,
    exclude_id: Option<Uuid>,
) -> Result<(), AppError> {
    let overlap: i64 = sqlx::query_scalar(
        r"SELECT COUNT(*) FROM positions
           WHERE cabinet_id IS NOT DISTINCT FROM $1
             AND ($4::uuid IS NULL OR id != $4)
             AND start_u <= $3 AND end_u >= $2",
    )
    .bind(cabinet_id)
    .bind(start_u)
    .bind(end_u)
    .bind(exclude_id)
    .fetch_one(conn)
    .await?;
    if overlap > 0 {
        return Err(AppError::Validation(msg("server.position.u_range_overlap")));
    }
    Ok(())
}

/// 校验机位结束 U 不超过所属机柜容量；空调用仅适用于无柜机位。
pub(crate) async fn ensure_position_within_capacity(
    conn: &mut sqlx::PgConnection,
    cabinet_id: Option<Uuid>,
    end_u: i32,
) -> Result<(), AppError> {
    let Some(cabinet_id) = cabinet_id else {
        return Ok(());
    };
    let capacity: Option<i32> = sqlx::query_scalar("SELECT capacity FROM cabinets WHERE id = $1")
        .bind(cabinet_id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(capacity) = capacity else {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    };
    if end_u > capacity {
        return Err(AppError::Validation(
            msg("server.position.u_exceeds_capacity")
                .with("capacity", capacity)
                .with("end_u", end_u),
        ));
    }
    Ok(())
}

/// 按 UUID 顺序锁定房间行，保证所有涉及多房间的父资源迁移使用同一锁序。
pub(crate) async fn lock_rooms_in_order(
    conn: &mut sqlx::PgConnection,
    room_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut room_ids = room_ids.to_vec();
    room_ids.sort_unstable();
    room_ids.dedup();
    for room_id in room_ids {
        sqlx::query("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(room_id)
            .fetch_optional(&mut *conn)
            .await?;
    }
    Ok(())
}

/// 按“房间 → 机柜”顺序锁定机柜及其房间；多个 id 均按 UUID 排序。
///
/// 先快照房间并排序加锁，再锁机柜；若等待机柜期间其房间被其他事务迁走，
/// 返回 409 让调用方重试，避免在持有机柜后反向补锁房间形成死锁。
pub(crate) async fn lock_cabinets_in_order(
    conn: &mut sqlx::PgConnection,
    cabinet_ids: &[Option<Uuid>],
    extra_room_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut cabinet_ids = cabinet_ids.iter().flatten().copied().collect::<Vec<_>>();
    cabinet_ids.sort_unstable();
    cabinet_ids.dedup();

    let snapshots: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, room_id FROM cabinets WHERE id = ANY($1)")
            .bind(&cabinet_ids)
            .fetch_all(&mut *conn)
            .await?;
    if snapshots.len() != cabinet_ids.len() {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }
    let snapshot_rooms = snapshots
        .iter()
        .map(|(_, room_id)| *room_id)
        .chain(extra_room_ids.iter().copied())
        .collect::<Vec<_>>();
    lock_rooms_in_order(conn, &snapshot_rooms).await?;

    for cabinet_id in cabinet_ids {
        let current_room: Option<Uuid> =
            sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1 FOR UPDATE")
                .bind(cabinet_id)
                .fetch_optional(&mut *conn)
                .await?;
        let Some(current_room) = current_room else {
            return Err(AppError::NotFound(msg("server.cabinet.not_found")));
        };
        let snapshot_room = snapshots
            .iter()
            .find(|(id, _)| *id == cabinet_id)
            .map(|(_, room_id)| *room_id);
        if snapshot_room != Some(current_room) {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    Ok(())
}

/// 设备空间父引用的统一加锁入口：全部房间（UUID 排序）→ 机柜（排序）→
/// 机位（排序）→ 工位（排序）。
///
/// 设备更新可能同时涉及旧/新机位、旧/新工位以及旧/新房间，集成方应把
/// 所有相关 id 一次传入，避免逐次加锁形成反向顺序。父级快照在锁后复核，
/// 若已被并发迁移则返回 409，由调用方回滚并重试。
pub async fn lock_device_space_parents(
    conn: &mut sqlx::PgConnection,
    room_ids: &[Uuid],
    position_ids: &[Uuid],
    workstation_ids: &[Uuid],
) -> Result<(), AppError> {
    let mut position_ids = position_ids.to_vec();
    position_ids.sort_unstable();
    position_ids.dedup();
    let mut workstation_ids = workstation_ids.to_vec();
    workstation_ids.sort_unstable();
    workstation_ids.dedup();

    let position_snapshots: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT p.id, p.cabinet_id, c.room_id \
         FROM positions p LEFT JOIN cabinets c ON c.id = p.cabinet_id \
         WHERE p.id = ANY($1)",
    )
    .bind(&position_ids)
    .fetch_all(&mut *conn)
    .await?;
    if position_snapshots.len() != position_ids.len() {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    }
    let workstation_snapshots: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, room_id FROM workstations WHERE id = ANY($1)")
            .bind(&workstation_ids)
            .fetch_all(&mut *conn)
            .await?;
    if workstation_snapshots.len() != workstation_ids.len() {
        return Err(AppError::NotFound(msg("server.workstation.not_found")));
    }

    let mut all_room_ids = room_ids.to_vec();
    all_room_ids.extend(
        position_snapshots
            .iter()
            .filter_map(|(_, _, room_id)| *room_id),
    );
    all_room_ids.extend(workstation_snapshots.iter().map(|(_, room_id)| *room_id));
    lock_rooms_in_order(conn, &all_room_ids).await?;

    let cabinet_ids = position_snapshots
        .iter()
        .map(|(_, cabinet_id, _)| *cabinet_id)
        .collect::<Vec<_>>();
    lock_cabinets_in_order(conn, &cabinet_ids, &[]).await?;

    for position_id in position_ids {
        let locked_parent: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
            "SELECT p.cabinet_id, c.room_id \
             FROM positions p LEFT JOIN cabinets c ON c.id = p.cabinet_id \
             WHERE p.id = $1 FOR UPDATE OF p",
        )
        .bind(position_id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(locked_parent) = locked_parent else {
            return Err(AppError::NotFound(msg("server.position.not_found")));
        };
        let snapshot_parent = position_snapshots
            .iter()
            .find(|(id, _, _)| *id == position_id)
            .map(|(_, cabinet_id, room_id)| (*cabinet_id, *room_id));
        if Some(locked_parent) != snapshot_parent {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    for workstation_id in workstation_ids {
        let locked_room_id: Option<Uuid> =
            sqlx::query_scalar("SELECT room_id FROM workstations WHERE id = $1 FOR UPDATE")
                .bind(workstation_id)
                .fetch_optional(&mut *conn)
                .await?;
        let snapshot_room_id = workstation_snapshots
            .iter()
            .find(|(id, _)| *id == workstation_id)
            .map(|(_, room_id)| *room_id);
        if locked_room_id != snapshot_room_id {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    Ok(())
}

/// 单机位挂靠的便捷入口；设备更新涉及多个父引用时改用
/// [`lock_device_space_parents`] 一次汇总加锁。
pub async fn lock_position_for_device(
    conn: &mut sqlx::PgConnection,
    position_id: Uuid,
) -> Result<(), AppError> {
    lock_device_space_parents(conn, &[], &[position_id], &[]).await
}

/// 删除/同步路径的外键竞争统一映射为 409；23503 表示并发引用仍存在，
/// 不能沿用通用数据库错误的 400/500 语义。
pub(crate) fn map_parent_fk_error(error: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(db_err) = &error
        && db_err.code().as_deref() == Some("23503")
    {
        return AppError::Conflict(msg("server.db.fk_violation"));
    }
    AppError::from(error)
}
