use super::*;

/// GET /api/resources/cabinets/{id}/dependencies：删除机柜前的关联资源预检
/// （机柜不存在 404；返回空数组表示无关联资源，可直接删除）。
/// 拦截口径与 delete_cabinet 一致：机位（明细附占用设备数）与被线路引用的配线架。
pub async fn get_cabinet_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let cabinet_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM cabinets WHERE id = $1)")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    if !cabinet_exists {
        return Err(AppError::NotFound(msg("server.cabinet.not_found")));
    }

    // 机位：总数 + 名称抽样，明细附占用设备数（与 delete_cabinet 双保险口径一致）
    let position_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM positions WHERE cabinet_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let positions: Vec<DependencyItem> = sqlx::query(
        "SELECT p.name, \
         (SELECT COUNT(*) FROM devices d WHERE d.position_id = p.id) AS device_count \
         FROM positions p WHERE p.cabinet_id = $1 ORDER BY p.start_u LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![DependencyNode {
            kind: "device".to_string(),
            count: row.get("device_count"),
            items: Vec::new(),
        }],
    })
    .collect();

    // 被线路引用的配线架（未引用的配线架随外键级联删除，不拦截）
    let patch_panel_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM patch_panels pp \
         WHERE pp.cabinet_id = $1 \
         AND EXISTS ( \
             SELECT 1 FROM cable_links cl \
             WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
         )",
    )
    .bind(id)
    .fetch_one(&conn)
    .await?;
    let patch_panels: Vec<DependencyItem> = sqlx::query(
        "SELECT pp.name, \
         (SELECT COUNT(*) FROM cable_links cl \
          WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
             OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id)) AS link_count \
         FROM patch_panels pp \
         WHERE pp.cabinet_id = $1 \
         AND EXISTS ( \
             SELECT 1 FROM cable_links cl \
             WHERE (cl.a_endpoint_type = 'patch_panel' AND cl.a_endpoint_id = pp.id) \
                OR (cl.b_endpoint_type = 'patch_panel' AND cl.b_endpoint_id = pp.id) \
         ) ORDER BY pp.name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: vec![DependencyNode {
            kind: "cable_link".to_string(),
            count: row.get("link_count"),
            items: Vec::new(),
        }],
    })
    .collect();

    let nodes: Vec<DependencyNode> = [
        DependencyNode {
            kind: "cabinet_position".to_string(),
            count: position_count,
            items: positions,
        },
        DependencyNode {
            kind: "patch_panel".to_string(),
            count: patch_panel_count,
            items: patch_panels,
        },
    ]
    .into_iter()
    .filter(|node| node.count > 0)
    .collect();

    Ok(foims_common::ok_json(
        nodes,
        "server.dependencies.retrieved",
    ))
}
