//! 可视化布局管理：错误类型与布局业务函数。
//!
//! 布局模型（Position/LayoutItem/LayoutSaveRequest）唯一副本位于
//! `foims-models`，本 crate 直接复用；SVG 渲染所需的 i32 取整访问器
//! 亦随类型定义在 models 中。

use axum::response::Response;
use foims_common::{AppError, msg};
use foims_models::LayoutSaveRequest;
use serde_json;
use sqlx::PgPool;
use uuid::Uuid;

/// 可视化错误直接复用统一应用错误，HTTP 响应只由 `AppError` 提供。
pub type VisualizationError = AppError;

pub(crate) use foims_common::ok_json;

/// 同一资源在一次全量布局保存中只能出现一次，避免 UPSERT 顺序决定最终坐标。
fn ensure_unique_layout_ids(ids: &[Uuid], param: &str) -> Result<(), VisualizationError> {
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    for id in ids {
        if !seen.insert(*id) {
            return Err(VisualizationError::Validation(
                msg("server.common.invalid_param").with("param", param),
            ));
        }
    }
    Ok(())
}

// 布局管理函数

/// 保存前锁定房间父行，并确认房间存在。
///
/// 工位/机柜换房与房间删除均按“房间 → 子项”的顺序加锁；此处沿用同一
/// 锁序，避免归属校验通过后子项被并发迁走或房间被删除。
async fn lock_room_for_layout(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    room_id: Uuid,
) -> Result<(), VisualizationError> {
    let locked_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
            .bind(room_id)
            .fetch_optional(&mut **tx)
            .await?;
    if locked_id.is_none() {
        return Err(VisualizationError::NotFound(msg("server.room.not_found")));
    }
    Ok(())
}

pub async fn save_layout(
    pool: &PgPool,
    req: LayoutSaveRequest,
) -> Result<Response, VisualizationError> {
    if req.r#type == "workstation" {
        // room_id 与 layout 非空已由 LayoutSaveRequest 校验保证
        let room_id = req.room_id;
        let mut tx = pool.begin().await?;

        // element_type 白名单：仅 door（房间元素）与 workstation（工位），
        // 未知类型一律拒绝而非静默按工位处理
        if req
            .layout
            .iter()
            .any(|item| item.element_type != "door" && item.element_type != "workstation")
        {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.type_unsupported",
            )));
        }

        let workstation_items: Vec<_> = req
            .layout
            .iter()
            .filter(|item| item.element_type == "workstation")
            .collect();
        let workstation_ids = workstation_items
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>();
        ensure_unique_layout_ids(&workstation_ids, "layout.workstation_id")?;
        let element_items: Vec<_> = req
            .layout
            .iter()
            .filter(|item| item.element_type == "door")
            .collect();

        // element_layouts 每房间每类型仅一行（UNIQUE(room_id, element_type)）：
        // 同一请求携带多个同类型元素会被 ON CONFLICT 静默折叠为最后一个，
        // 显式拒绝而非丢数据
        if element_items.len() > 1 {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.duplicate_element_type",
            )));
        }

        lock_room_for_layout(&mut tx, room_id).await?;

        // 归属校验（与 cabinet 分支同型）：全部工位必须实际属于该房间，
        // 防止跨房间工位被 UPSERT 进当前房间布局。
        if !workstation_ids.is_empty() {
            let existing_ids: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM workstations
                 WHERE id = ANY($1) AND room_id = $2 FOR UPDATE",
            )
            .bind(&workstation_ids)
            .bind(room_id)
            .fetch_all(&mut *tx)
            .await?;

            if existing_ids.len() != workstation_ids.len() {
                return Err(VisualizationError::Validation(msg(
                    "server.visualization.workstation_ids_invalid",
                )));
            }
        }

        // 全量覆盖语义：保存请求即该房间布局的完整期望状态，
        // 未出现在请求中的既有布局行删除（否则画布上已移除的元素
        // 保存后仍会在下次读取时复活为幽灵元素）。请求整体非空不代表
        // 工位列表非空（例如仅保存门），NOT ANY 在空数组时同样清空工位。
        sqlx::query(
            "DELETE FROM workstation_layouts
             WHERE room_id = $1 AND NOT (workstation_id = ANY($2))",
        )
        .bind(room_id)
        .bind(&workstation_ids)
        .execute(&mut *tx)
        .await?;

        for item in &workstation_items {
            sqlx::query(
                "INSERT INTO workstation_layouts (workstation_id, room_id, x, y, width, height, rotation)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (workstation_id)
                 DO UPDATE SET
                     room_id = EXCLUDED.room_id,
                     x = EXCLUDED.x,
                     y = EXCLUDED.y,
                     width = EXCLUDED.width,
                     height = EXCLUDED.height,
                     rotation = EXCLUDED.rotation,
                     updated_at = NOW()",
            )
            .bind(item.id)
            .bind(room_id)
            .bind(item.position.x_i32())
            .bind(item.position.y_i32())
            .bind(item.position.width_i32())
            .bind(item.position.height_i32())
            .bind(item.position.rotation_i32())
            .execute(&mut *tx)
            .await?;
        }

        // 全量覆盖：未随请求提交的门元素布局一并移除（同上）
        if element_items.is_empty() {
            sqlx::query("DELETE FROM element_layouts WHERE room_id = $1 AND element_type = 'door'")
                .bind(room_id)
                .execute(&mut *tx)
                .await?;
        }

        for item in &element_items {
            sqlx::query(
                "INSERT INTO element_layouts (room_id, element_type, x, y, width, height, rotation)
                 VALUES ($1, $2, $3, $4, $5, $6, $7)
                 ON CONFLICT (room_id, element_type)
                 DO UPDATE SET
                     x = EXCLUDED.x,
                     y = EXCLUDED.y,
                     width = EXCLUDED.width,
                     height = EXCLUDED.height,
                     rotation = EXCLUDED.rotation,
                     updated_at = NOW()",
            )
            .bind(room_id)
            .bind(&item.element_type)
            .bind(item.position.x_i32())
            .bind(item.position.y_i32())
            .bind(item.position.width_i32())
            .bind(item.position.height_i32())
            .bind(item.position.rotation_i32())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        Ok(ok_json((), "server.visualization.workstation_layout_saved"))
    } else if req.r#type == "cabinet" {
        let room_id = req.room_id;
        let mut tx = pool.begin().await?;
        lock_room_for_layout(&mut tx, room_id).await?;

        let cabinet_ids: Vec<Uuid> = req.layout.iter().map(|item| item.id).collect();
        ensure_unique_layout_ids(&cabinet_ids, "layout.cabinet_ids")?;
        let existing_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM cabinets
             WHERE id = ANY($1) AND room_id = $2 FOR UPDATE",
        )
        .bind(&cabinet_ids)
        .bind(room_id)
        .fetch_all(&mut *tx)
        .await?;

        if existing_ids.len() != cabinet_ids.len() {
            return Err(VisualizationError::Validation(msg(
                "server.visualization.cabinet_ids_invalid",
            )));
        }

        // 全量覆盖语义：本房间未随请求提交的机柜布局行删除
        //（cabinet_layouts 无 room_id，经 cabinets 归属限定作用域）。
        // 保留空数组分支的等价行为，避免改变“列表非空但移除部分机柜”的语义。
        sqlx::query(
            "DELETE FROM cabinet_layouts cl USING cabinets c
             WHERE cl.cabinet_id = c.id AND c.room_id = $1
               AND NOT (cl.cabinet_id = ANY($2))",
        )
        .bind(room_id)
        .bind(&cabinet_ids)
        .execute(&mut *tx)
        .await?;

        for item in &req.layout {
            sqlx::query(
                "INSERT INTO cabinet_layouts (cabinet_id, x, y, width, height, rotation)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (cabinet_id)
                 DO UPDATE SET
                     x = EXCLUDED.x,
                     y = EXCLUDED.y,
                     width = EXCLUDED.width,
                     height = EXCLUDED.height,
                     rotation = EXCLUDED.rotation,
                     updated_at = NOW()",
            )
            .bind(item.id)
            .bind(item.position.x_i32())
            .bind(item.position.y_i32())
            .bind(item.position.width_i32())
            .bind(item.position.height_i32())
            .bind(item.position.rotation_i32())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;

        Ok(ok_json((), "server.visualization.cabinet_layout_saved"))
    } else {
        Err(VisualizationError::Validation(msg(
            "server.visualization.type_unsupported",
        )))
    }
}

pub async fn delete_layout(pool: &PgPool, room_id: Uuid) -> Result<Response, VisualizationError> {
    // 两表删除包进同一事务：部分删除不可回滚（与 save_layout 的事务口径一致）
    let mut tx = pool.begin().await?;

    sqlx::query(
        r"DELETE FROM workstation_layouts
         WHERE workstation_id IN (SELECT id FROM workstations WHERE room_id = $1)",
    )
    .bind(room_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM element_layouts WHERE room_id = $1")
        .bind(room_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    Ok(ok_json((), "server.visualization.layout_deleted"))
}

pub async fn delete_positions_layout(
    pool: &PgPool,
    room_id: Uuid,
) -> Result<Response, VisualizationError> {
    sqlx::query(
        "DELETE FROM cabinet_layouts WHERE cabinet_id IN (SELECT id FROM cabinets WHERE room_id = $1)"
    )
    .bind(room_id)
    .execute(pool)
    .await?;

    Ok(ok_json((), "server.visualization.cabinet_layout_deleted"))
}

pub async fn get_layout(pool: &PgPool, room_id: Uuid) -> Result<Response, VisualizationError> {
    let workstation_layouts = sqlx::query_as::<_, (Uuid, serde_json::Value)>(
        r"SELECT workstation_id,
                  json_build_object(
                      'x', x,
                      'y', y,
                      'width', width,
                      'height', height,
                      'rotation', rotation
                  ) as position
           FROM workstation_layouts
           WHERE room_id = $1",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;

    let element_layouts = sqlx::query_as::<_, (Uuid, String, serde_json::Value)>(
        r"SELECT id,
                  element_type,
                  json_build_object(
                      'x', x,
                      'y', y,
                      'width', width,
                      'height', height,
                      'rotation', rotation
                  ) as position
           FROM element_layouts
           WHERE room_id = $1",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;

    let mut layout_data: Vec<serde_json::Value> = workstation_layouts
        .into_iter()
        .map(|(id, position)| {
            serde_json::json!({
                "id": id,
                "element_type": "workstation",
                "position": position
            })
        })
        .collect();

    layout_data.extend(
        element_layouts
            .into_iter()
            .map(|(id, element_type, position)| {
                serde_json::json!({
                    "id": id,
                    "element_type": element_type,
                    "position": position
                })
            }),
    );

    Ok(ok_json(
        layout_data,
        "server.visualization.layout_retrieved",
    ))
}

pub async fn get_positions_layout(
    pool: &PgPool,
    room_id: Uuid,
) -> Result<Response, VisualizationError> {
    let rows = sqlx::query_as::<_, (Uuid, i32, i32, i32, i32, i32)>(
        r"SELECT cl.cabinet_id, cl.x, cl.y, cl.width, cl.height, cl.rotation
          FROM cabinet_layouts cl
          JOIN cabinets c ON cl.cabinet_id = c.id
          WHERE c.room_id = $1",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;

    let items: Vec<serde_json::Value> = rows
        .iter()
        .map(|(cabinet_id, x, y, width, height, rotation)| {
            serde_json::json!({
                "id": cabinet_id,
                "position": {
                    "x": x,
                    "y": y,
                    "width": width,
                    "height": height,
                    "rotation": rotation
                },
                "element_type": "cabinet"
            })
        })
        .collect();

    Ok(ok_json(
        items,
        "server.visualization.cabinet_layout_retrieved",
    ))
}

pub async fn get_room_cabinets_with_positions(
    pool: &PgPool,
    room_id: Uuid,
) -> Result<Response, VisualizationError> {
    let cabinets = sqlx::query_as::<_, (Uuid, String, Uuid, i32, Option<String>)>(
        "SELECT id, name, room_id, capacity, description FROM cabinets WHERE room_id = $1 ORDER BY name",
    )
    .bind(room_id)
    .fetch_all(pool)
    .await?;

    // 机位与布局批量查询（ANY($1)）后内存分组，替代每机柜 2 次查询的 N+1
    let cabinet_ids: Vec<Uuid> = cabinets.iter().map(|(id, _, _, _, _)| *id).collect();
    let all_positions =
        sqlx::query_as::<_, (Uuid, String, Option<Uuid>, i32, i32, Option<String>)>(
            "SELECT id, name, cabinet_id, start_u, end_u, description FROM positions WHERE cabinet_id = ANY($1) ORDER BY start_u",
        )
        .bind(&cabinet_ids)
        .fetch_all(pool)
        .await?;
    let mut positions_by_cabinet: std::collections::HashMap<Uuid, Vec<_>> =
        std::collections::HashMap::new();
    for row in all_positions {
        positions_by_cabinet
            .entry(row.2.unwrap_or(row.0))
            .or_default()
            .push(row);
    }

    let all_layouts = sqlx::query_as::<_, (Uuid, i32, i32, i32, i32, i32)>(
        "SELECT cabinet_id, x, y, width, height, rotation FROM cabinet_layouts WHERE cabinet_id = ANY($1)",
    )
    .bind(&cabinet_ids)
    .fetch_all(pool)
    .await?;
    let layout_by_cabinet: std::collections::HashMap<Uuid, (i32, i32, i32, i32, i32)> = all_layouts
        .into_iter()
        .map(|(id, x, y, w, h, r)| (id, (x, y, w, h, r)))
        .collect();

    let mut result = Vec::new();
    for (cab_id, cab_name, cab_room_id, capacity, cab_desc) in &cabinets {
        let positions = positions_by_cabinet
            .get(cab_id)
            .cloned()
            .unwrap_or_default();

        let pos_items: Vec<serde_json::Value> = positions
            .iter()
            .map(|(id, name, pos_cab_id, start_u, end_u, desc)| {
                serde_json::json!({
                    "id": id,
                    "name": name,
                    "cabinet_id": pos_cab_id,
                    "start_u": start_u,
                    "end_u": end_u,
                    "description": desc
                })
            })
            .collect();

        let layout = layout_by_cabinet.get(cab_id).copied();

        let layout_json = layout.map(|(x, y, w, h, r)| serde_json::json!({"x": x, "y": y, "width": w, "height": h, "rotation": r}));

        result.push(serde_json::json!({
            "id": cab_id,
            "name": cab_name,
            "room_id": cab_room_id,
            "capacity": capacity,
            "description": cab_desc,
            "positions": pos_items,
            "layout": layout_json
        }));
    }

    Ok(ok_json(
        result,
        "server.visualization.room_cabinets_retrieved",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use foims_models::{LayoutItem, Position};

    /// 构造指定字段的坐标
    fn pos(x: f64, y: f64, width: f64, height: f64, rotation: f64) -> Position {
        Position {
            x,
            y,
            width,
            height,
            rotation,
        }
    }

    #[test]
    fn 坐标取整_四舍五入() {
        let p = pos(1.4, 2.6, 100.5, 0.5, 10.0);
        assert_eq!(p.x_i32(), 1, "1.4 舍去");
        assert_eq!(p.y_i32(), 3, "2.6 进位");
        assert_eq!(p.width_i32(), 101, "100.5 进位（远离零取整）");
        assert_eq!(p.height_i32(), 1, "0.5 进位");
        assert_eq!(p.rotation_i32(), 10);
    }

    #[test]
    fn 坐标取整_负数远离零() {
        let p = pos(-1.5, -2.4, 3.0, 4.0, 0.0);
        assert_eq!(p.x_i32(), -2, "-1.5 远离零取整为 -2");
        assert_eq!(p.y_i32(), -2, "-2.4 取整为 -2");
    }

    #[test]
    fn 坐标钳制_超出i32范围饱和() {
        let p = pos(1e12, -1e12, 9e18, 9e18, 0.0);
        assert_eq!(p.x_i32(), i32::MAX, "超大 x 饱和为 i32::MAX");
        assert_eq!(p.y_i32(), i32::MIN, "超小 y 饱和为 i32::MIN");
        assert_eq!(p.width_i32(), i32::MAX);
        assert_eq!(p.height_i32(), i32::MAX);
    }

    #[test]
    fn 尺寸规范化_负值钳为零() {
        let p = pos(0.0, 0.0, -10.6, -0.4, 0.0);
        assert_eq!(p.width_i32(), 0, "负宽度钳为 0");
        assert_eq!(p.height_i32(), 0, "负高度钳为 0");
    }

    #[test]
    fn 旋转规范化_钳到0至360() {
        assert_eq!(pos(0.0, 0.0, 1.0, 1.0, 359.6).rotation_i32(), 360);
        assert_eq!(
            pos(0.0, 0.0, 1.0, 1.0, 400.0).rotation_i32(),
            360,
            "超上限钳为 360"
        );
        assert_eq!(
            pos(0.0, 0.0, 1.0, 1.0, -5.0).rotation_i32(),
            0,
            "负旋转钳为 0"
        );
        assert_eq!(pos(0.0, 0.0, 1.0, 1.0, 0.4).rotation_i32(), 0);
    }

    #[test]
    fn 坐标取整_nan饱和为零() {
        // f64 饱和转换：NaN as i32 == 0
        assert_eq!(pos(f64::NAN, 0.0, 1.0, 1.0, 0.0).x_i32(), 0);
    }

    #[test]
    fn position序列化_键名与往返() {
        let p = pos(1.5, 2.5, 30.0, 40.0, 90.0);
        let json = serde_json::to_string(&p).unwrap_or_else(|e| panic!("序列化失败: {e}"));
        assert_eq!(
            json,
            r#"{"x":1.5,"y":2.5,"width":30.0,"height":40.0,"rotation":90.0}"#
        );
        let back: Position =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(
            (back.x, back.y, back.width, back.height, back.rotation),
            (1.5, 2.5, 30.0, 40.0, 90.0)
        );
    }

    #[test]
    fn 布局保存请求_反序列化与字段判别() {
        let json = r#"{
            "type": "workstation",
            "room_id": "550e8400-e29b-41d4-a716-446655440000",
            "layout": []
        }"#;
        let req: LayoutSaveRequest =
            serde_json::from_str(json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(req.r#type, "workstation");
        assert_eq!(
            req.room_id.to_string(),
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert!(req.layout.is_empty());
    }

    #[test]
    fn 布局重复资源id显式拒绝() {
        let id = Uuid::new_v4();
        assert!(ensure_unique_layout_ids(&[id, id], "device_id").is_err());
        assert!(ensure_unique_layout_ids(&[id, Uuid::new_v4()], "device_id").is_ok());
    }

    #[test]
    fn 布局条目_反序列化() {
        let json = r#"{
            "id": "550e8400-e29b-41d4-a716-446655440001",
            "position": {"x": 1, "y": 2, "width": 3, "height": 4, "rotation": 5},
            "element_type": "door"
        }"#;
        let item: LayoutItem =
            serde_json::from_str(json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert_eq!(item.element_type, "door");
        assert_eq!(item.position.x_i32(), 1);
        assert_eq!(item.position.height_i32(), 4);
        assert_eq!(item.position.rotation_i32(), 5);
    }
}
