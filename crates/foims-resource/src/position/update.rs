use super::*;

/// PUT /api/resources/positions/{id}：更新机位（字段缺失经 COALESCE 保留旧值；
/// 换柜时按目标房间与机柜的功率上限复核在柜设备，重名与 U 位重叠沿用创建口径：
/// 机位或机柜不存在 404、功率超限或区间重叠 400、重名 409）。
pub async fn update_cabinet_position<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<CabinetPositionUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    let mut tx = state.pool()?.get_conn().begin().await?;

    // 现值一次取回：存在性校验 + 重名/U位/功率预检共用的
    // cabinet_id 与 U 区间（避免同一行反复查询）
    let existing: Option<(Option<Uuid>, i32, i32)> =
        sqlx::query_as("SELECT cabinet_id, start_u, end_u FROM positions WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((snapshot_cabinet_id, _, _)) = existing else {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    };

    let target_cabinet_id = req.cabinet_id.flatten();
    // 先锁房间/机柜，再锁机位行；换柜按 id 固定顺序锁源/目标两个父行，
    // 避免两个反向迁移互相等待。
    lock_cabinets_in_order(&mut tx, &[snapshot_cabinet_id, target_cabinet_id], &[]).await?;
    let Some((cur_cabinet_id, cur_start_u, cur_end_u)) =
        sqlx::query_as::<_, (Option<Uuid>, i32, i32)>(
            "SELECT cabinet_id, start_u, end_u FROM positions WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Err(AppError::NotFound(msg("server.position.not_found")));
    };

    // 重名预检：以最终生效机柜为口径（UNIQUE(cabinet_id, name)，
    // NULL 与任意值互不相同，用 IS NOT DISTINCT FROM 覆盖清空后的比对）
    if let Some(name) = &req.name {
        let effective_cabinet_id: Option<Uuid> = match req.cabinet_id {
            Some(cabinet_id) => cabinet_id,
            None => cur_cabinet_id,
        };
        crate::helpers::ensure_unique_name(
            &mut *tx,
            "positions",
            Some("cabinet_id"),
            effective_cabinet_id,
            name,
            Some(id),
            "server.position.name_exists",
        )
        .await?;
    }

    // U 位重叠预检：以最终生效的机柜与区间为口径
    {
        let final_cabinet_id = if req.cabinet_id.is_some() {
            req.cabinet_id.flatten()
        } else {
            cur_cabinet_id
        };
        let final_start_u = req.start_u.unwrap_or(cur_start_u);
        let final_end_u = req.end_u.unwrap_or(cur_end_u);
        ensure_position_within_capacity(&mut tx, final_cabinet_id, final_end_u).await?;
        ensure_no_u_overlap(
            &mut tx,
            final_cabinet_id,
            final_start_u,
            final_end_u,
            Some(id),
        )
        .await?;
    }

    // 功率容量校验：机位变更归属机柜时，挂载设备随位迁移计入目标
    // 机柜/房间功耗合计，不得超过其总功率上限。锁序与设备写入路径
    // 一致（房间行 → 机柜行 FOR UPDATE），防止校验-写入竞态；
    // 清空归属（Some(None)）或机柜未变化时分配只减不增，无需校验。
    // 房间口径先排除本机位全部设备再计入其功耗合计，兼容设备
    // room_id 尚未随位更新的存量数据（避免同房间内双算）。
    if let Some(target_cabinet_id) = req.cabinet_id.flatten()
        && cur_cabinet_id != Some(target_cabinet_id)
    {
        let moving_watts: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(power_watts), 0) FROM devices WHERE position_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if moving_watts > 0 {
            // 锁序 1：目标机柜所在房间行
            let (target_room_id, room_limit): (Uuid, Option<i32>) = sqlx::query_as(
                "SELECT r.id, r.total_power_watts \
                 FROM rooms r JOIN cabinets c ON c.room_id = r.id \
                 WHERE c.id = $1 FOR UPDATE OF r",
            )
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;
            // 锁序 2：目标机柜行
            let cabinet_limit: Option<i32> = sqlx::query_scalar(
                "SELECT total_power_watts FROM cabinets WHERE id = $1 FOR UPDATE",
            )
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;

            if let Some(total) = room_limit {
                let allocated: i64 = sqlx::query_scalar(
                    "SELECT COALESCE(SUM(power_watts), 0) FROM devices \
                     WHERE room_id = $1 AND position_id IS DISTINCT FROM $2",
                )
                .bind(target_room_id)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
                if allocated + moving_watts > i64::from(total) {
                    return Err(AppError::Validation(
                        msg("server.device.room_power_exceeded")
                            .with("allocated", allocated)
                            .with("power", moving_watts)
                            .with("total", total),
                    ));
                }
            }

            // 机柜口径：移动设备挂在源机柜（或未归属），目标机柜
            // 合计天然不含它们，直接累加移动功耗
            if let Some(total) = cabinet_limit {
                let allocated = PowerScope::Cabinet(target_cabinet_id)
                    .allocated_power_excluding(&mut tx, None)
                    .await?;
                if allocated + moving_watts > i64::from(total) {
                    return Err(AppError::Validation(
                        msg("server.device.cabinet_power_exceeded")
                            .with("allocated", allocated)
                            .with("power", moving_watts)
                            .with("total", total),
                    ));
                }
            }
        }
    }

    sqlx::query(
        "UPDATE positions SET
         name = COALESCE($1, name),
         cabinet_id = CASE WHEN $2::boolean THEN $3::uuid ELSE cabinet_id END,
         start_u = COALESCE($4, start_u),
         end_u = COALESCE($5, end_u),
         description = CASE WHEN $6::boolean THEN $7::text ELSE description END,
         updated_at = $8
         WHERE id = $9",
    )
    .bind(&req.name)
    .bind(req.cabinet_id.is_some())
    .bind(req.cabinet_id.flatten())
    .bind(req.start_u)
    .bind(req.end_u)
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(Utc::now())
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_positions_cabinet_name 冲突映射为 409；
        // 重叠预检的并发窗口由 trg_check_position_overlap 兜底
        // （自定义 SQLSTATE P0401 → 400，按错误码匹配不依赖消息文本）
        if let sqlx::Error::Database(ref db_err) = e {
            if db_err.is_unique_violation() {
                return AppError::Conflict(msg("server.position.name_exists"));
            }
            if db_err.code().as_deref() == Some("P0401") {
                return AppError::Validation(msg("server.position.u_range_overlap"));
            }
        }
        AppError::from(e)
    })?;

    // 换柜后机位上的设备跟随新机柜房间（设备位置不变量 I1）：positions 已
    // 落库，设备行的 BEFORE 触发器回查的就是新房间；未归属机柜时无房间
    // 约束，不做联动
    let final_cabinet_id: Option<Uuid> = if req.cabinet_id.is_some() {
        req.cabinet_id.flatten()
    } else {
        cur_cabinet_id
    };
    if let Some(target_cabinet_id) = final_cabinet_id
        && cur_cabinet_id != final_cabinet_id
    {
        let target_room_id: Uuid = sqlx::query_scalar("SELECT room_id FROM cabinets WHERE id = $1")
            .bind(target_cabinet_id)
            .fetch_one(&mut *tx)
            .await?;
        crate::helpers::sync_devices_room(
            &mut tx,
            crate::helpers::DeviceScope::Position(id),
            target_room_id,
        )
        .await?;
    }

    let mut result = fetch_position_base(&mut *tx, id)
        .await?
        .ok_or_else(|| AppError::Internal(msg("server.position.detail_query_failed")))?;
    result.ips = fetch_position_ips(&mut *tx, id).await?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": result.name,
        "cabinet_id": result.cabinet_id,
        "start_u": result.start_u,
        "end_u": result.end_u,
        "description": result.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "cabinet_position",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(result, "server.position.updated"))
}
