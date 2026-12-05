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
use uuid::Uuid;
use validator::Validate;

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
    // 存在性检查即 FOR UPDATE 锁行，为后续功率上限校验关闭并发写入窗口
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 随存在性检查取回当前组织与房型：换组织/换房型需据此校验房内既有子项
    let current: Option<(Uuid, String)> =
        sqlx::query_as("SELECT org_id, room_type FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((current_org_id, current_room_type)) = current else {
        return Err(AppError::NotFound(msg("server.room.not_found")));
    };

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

    // 换组织：房内工位管理人必须已属于新组织
    //（触发器只守写入侧，换组织会让既有工位瞬间变成跨组织引用）
    if let Some(org_id) = req.org_id
        && org_id != current_org_id
    {
        let cross_org_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM workstations w \
             JOIN employees e ON e.id = w.manager_employee_id \
             WHERE w.room_id = $1 AND e.org_id != $2",
        )
        .bind(id)
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await?;
        if cross_org_count > 0 {
            return Err(AppError::Validation(
                msg("server.room.cross_org_workstations").with("count", cross_org_count),
            ));
        }
    }

    // 换房型：新类型必须容纳房内存量子项（办公类只能有工位、机房类只能有机柜），
    // 与 helpers::room_allows_workstation / room_allows_cabinet 同一判定
    if let Some(new_type) = req.room_type.as_ref().map(|t| t.to_uppercase())
        && new_type != current_room_type
    {
        let (ws_count, cab_count): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM workstations WHERE room_id = $1), \
             (SELECT COUNT(*) FROM cabinets WHERE room_id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if ws_count > 0 && !crate::helpers::room_allows_workstation(&new_type) {
            return Err(AppError::Validation(
                msg("server.room.type_change_has_workstations").with("count", ws_count),
            ));
        }
        if cab_count > 0 && !crate::helpers::room_allows_cabinet(&new_type) {
            return Err(AppError::Validation(
                msg("server.room.type_change_has_cabinets").with("count", cab_count),
            ));
        }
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
