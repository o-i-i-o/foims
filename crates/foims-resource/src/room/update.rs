//! 房间更新：行锁内复核重名与组织/房型变更约束，网段整体替换。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::msg;
use foims_models::{Room, RoomUpdate};
use sqlx::PgConnection;
use uuid::Uuid;
use validator::Validate;

/// 按房间最终落库状态复核组织与房型不变量。
///
/// 调用方必须处于同一事务，并在房间及子项写入完成后调用；本函数不依据
/// “本次是否换组织/换房型”跳过检查，因此也适用于 CSV 按业务键 upsert 后
/// 的最终状态校验。工位管理人允许为 NULL；员工缺失与跨组织引用都按
/// 既有 `cross_org_workstations` 拒绝，避免触发器把异常变成 500。
pub async fn validate_room_final_state(
    conn: &mut PgConnection,
    room_id: Uuid,
) -> Result<(), AppError> {
    let room: Option<(Uuid, String)> =
        sqlx::query_as("SELECT org_id, room_type FROM rooms WHERE id = $1")
            .bind(room_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((org_id, room_type)) = room else {
        return Err(AppError::Validation(msg("server.room.not_found")));
    };

    let subnet_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM room_networks WHERE room_id = $1")
            .bind(room_id)
            .fetch_one(&mut *conn)
            .await?;
    if subnet_count == 0 {
        return Err(AppError::Validation(msg("server.room.network_required")));
    }

    let cross_org_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM workstations w \
         LEFT JOIN employees e ON e.id = w.manager_employee_id \
         WHERE w.room_id = $1 \
           AND w.manager_employee_id IS NOT NULL \
           AND (e.id IS NULL OR e.org_id != $2)",
    )
    .bind(room_id)
    .bind(org_id)
    .fetch_one(&mut *conn)
    .await?;
    if cross_org_count > 0 {
        return Err(AppError::Validation(
            msg("server.room.cross_org_workstations").with("count", cross_org_count),
        ));
    }

    let (ws_count, cab_count): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM workstations WHERE room_id = $1), \
         (SELECT COUNT(*) FROM cabinets WHERE room_id = $1)",
    )
    .bind(room_id)
    .fetch_one(&mut *conn)
    .await?;
    validate_room_type_contents(&room_type, ws_count, cab_count)
}

/// 按最终房型判断存量工位/机柜是否可保留；数量来自同一事务内的实时查询。
fn validate_room_type_contents(
    room_type: &str,
    ws_count: i64,
    cab_count: i64,
) -> Result<(), AppError> {
    if ws_count > 0 && !crate::helpers::room_allows_workstation(room_type) {
        return Err(AppError::Validation(
            msg("server.room.type_change_has_workstations").with("count", ws_count),
        ));
    }
    if cab_count > 0 && !crate::helpers::room_allows_cabinet(room_type) {
        return Err(AppError::Validation(
            msg("server.room.type_change_has_cabinets").with("count", cab_count),
        ));
    }
    Ok(())
}

/// PUT /api/resources/rooms/{id}：更新房间（缺省字段保留旧值、null 清空总功率
/// 上限；行锁内复核重名与组织/房型变更的存量子项约束，subnet_ids 整体替换：
/// 子项冲突或新上限低于房内功耗 400、重名 409、房间不存在 404）。
pub async fn update_room<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<RoomUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 预检（存在性/重名/引用）与写入放同一事务，避免 TOCTOU；
    // 存在性检查即 FOR UPDATE 锁行，为后续功率上限校验关闭并发写入窗口。
    // 组织归属更新先取组织路径锁，保持“组织路径→房间→组织行”的顺序。
    let mut tx = state.pool()?.get_conn().begin().await?;
    // 下方即使未修改 org_id 也会锁定当前组织行，因此必须始终先取
    // 组织路径锁，与 CSV/组织写入保持相同的全局顺序。
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    // 随存在性检查取回当前组织与房型：仅实际变更这两项时复核存量子项，
    // 与原更新接口的触发条件保持一致，避免无关编辑重复扫描房间子项。
    let current: Option<(Uuid, String)> =
        sqlx::query_as("SELECT org_id, room_type FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((current_org_id, current_room_type)) = current else {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    };
    let org_changed = req.org_id.is_some_and(|org_id| org_id != current_org_id);
    let room_type_changed = req
        .room_type
        .as_ref()
        .map(|room_type| room_type.to_uppercase())
        .is_some_and(|room_type| room_type != current_room_type);

    // 重名预检：房间名全局唯一（uq_rooms_name）
    if let Some(name) = &req.name {
        let duplicate: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM rooms WHERE name = $1 AND id != $2")
                .bind(name)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        if duplicate.is_some() {
            return Err(AppError::Conflict(msg("server.room.name_exists")));
        }
    }

    if let Some(Some(limit)) = req.total_power_watts {
        crate::helpers::ensure_power_limit_covers_allocated(
            &mut tx,
            crate::helpers::PowerScope::Room(id),
            limit,
            "server.room.power_exceeded",
        )
        .await?;
    }

    // 无论是否换组织都锁定最终引用的组织行，与组织删除互斥；目标不存在
    // 统一返回校验错误，而不是让 FK 异常落为 500。
    let effective_org_id = req.org_id.unwrap_or(current_org_id);
    let org_locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM organizations WHERE id = $1 FOR UPDATE")
            .bind(effective_org_id)
            .fetch_optional(&mut *tx)
            .await?;
    if org_locked.is_none() {
        return Err(AppError::Validation(msg("server.organization.not_found")));
    }

    if let Some(subnet_ids) = &req.subnet_ids {
        let unique_subnets: std::collections::HashSet<_> = subnet_ids.iter().collect();
        if unique_subnets.len() != subnet_ids.len() {
            return Err(AppError::Validation(
                msg("server.common.invalid_param").with("param", "subnet_ids"),
            ));
        }
        for subnet_id in subnet_ids {
            let network_exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1)")
                    .bind(subnet_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if !network_exists {
                return Err(AppError::Validation(msg("server.network.not_found")));
            }
        }
    }

    let now = Utc::now();

    sqlx::query(
        "UPDATE rooms SET
         name = COALESCE($1, name),
         room_type = COALESCE($2, room_type),
         org_id = COALESCE($3, org_id),
         total_power_watts = CASE WHEN $4::boolean THEN $5 ELSE total_power_watts END,
         description = CASE WHEN $6::boolean THEN $7::text ELSE description END,
         updated_at = $8
         WHERE id = $9",
    )
    .bind(&req.name)
    .bind(req.room_type.as_ref().map(|t| t.to_uppercase()))
    .bind(req.org_id)
    .bind(req.total_power_watts.is_some())
    .bind(req.total_power_watts.flatten())
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发写入竞态兜底：uq_rooms_name 冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.room.name_exists"));
        }
        AppError::from(e)
    })?;

    if let Some(subnet_ids) = &req.subnet_ids {
        // 解绑子网前校验：本房间存量设备的 IP 若仍落在将被移除的子网上，
        // 拒绝变更（不变量：设备 IP 必须归属其所在房间绑定的子网）。
        // 注意用 `!= ALL`（subnet_id 不在保留列表内）而非 `!= ANY`——
        // PG 的 `!= ANY` 语义是「存在任一元素不等」，保留列表含多个网段时
        // 会被误判为全部越界，导致已用网段的房间无法再新增网段
        let stale_ip_count: i64 = sqlx::query_scalar(
            r"SELECT COUNT(*)
               FROM interface_ips i
               JOIN device_interfaces di ON di.id = i.device_interface_id
               JOIN devices d ON d.id = di.device_id
               WHERE d.room_id = $1
                 AND i.subnet_id != ALL($2)",
        )
        .bind(id)
        .bind(subnet_ids)
        .fetch_one(&mut *tx)
        .await?;
        if stale_ip_count > 0 {
            return Err(AppError::Validation(
                msg("server.room.subnet_in_use_by_device_ip").with("count", stale_ip_count),
            ));
        }

        sqlx::query("DELETE FROM room_networks WHERE room_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;

        for subnet_id in subnet_ids {
            sqlx::query(
                "INSERT INTO room_networks (id, room_id, subnet_id, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(subnet_id)
            .bind(now)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
    }

    // 子网集合可能先删后插，必须等替换完成后再按最终状态复核。
    if org_changed || room_type_changed || req.subnet_ids.is_some() {
        validate_room_final_state(&mut tx, id).await?;
    }

    tx.commit().await?;

    let room = sqlx::query_as::<_, Room>(
        "SELECT id, name, room_type, org_id, total_power_watts, \
         description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM rooms WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let details = serde_json::json!({
        "name": room.name,
        "room_type": room.room_type,
        "org_id": room.org_id.to_string(),
        "total_power_watts": room.total_power_watts,
        "description": room.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "room",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(room, "server.room.updated"))
}

#[cfg(test)]
mod tests {
    use super::validate_room_type_contents;

    #[test]
    fn 房型与存量工位机柜兼容矩阵() {
        for room_type in ["OFFICE", "LOBBY", "RECEPTION"] {
            assert!(validate_room_type_contents(room_type, 2, 0).is_ok());
            assert!(validate_room_type_contents(room_type, 0, 1).is_err());
            assert!(validate_room_type_contents(room_type, 0, 0).is_ok());
        }
        for room_type in ["DATA_CENTER", "TELECOM_CLOSET"] {
            assert!(validate_room_type_contents(room_type, 0, 2).is_ok());
            assert!(validate_room_type_contents(room_type, 1, 0).is_err());
            assert!(validate_room_type_contents(room_type, 0, 0).is_ok());
        }
        assert!(validate_room_type_contents("OTHER", 1, 1).is_ok());
        assert!(validate_room_type_contents("UNKNOWN", 0, 0).is_ok());
        assert!(validate_room_type_contents("UNKNOWN", 1, 0).is_err());
        assert!(validate_room_type_contents("UNKNOWN", 0, 1).is_err());
    }
}
