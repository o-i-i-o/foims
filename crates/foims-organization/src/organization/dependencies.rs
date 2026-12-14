use super::*;

/// GET /api/resources/organizations/{id}/dependencies：删除组织节点前的
/// 关联资源预检（节点不存在 404；返回空数组表示无关联资源，可直接删除）。
/// 拦截口径与 delete_organization 一致：子组织、挂靠房间与员工。
pub async fn get_organization_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let org_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    if !org_exists {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }

    // 子组织：总数 + 名称抽样
    let child_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM organizations WHERE parent_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let children: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM organizations WHERE parent_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    // 挂靠房间：总数 + 名称抽样
    let room_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rooms WHERE org_id = $1")
        .bind(id)
        .fetch_one(&conn)
        .await?;
    let rooms: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM rooms WHERE org_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    // 挂靠员工：总数 + 姓名抽样（delete_organization 拦截 ON DELETE CASCADE 静默销毁）
    let employee_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM employees WHERE org_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let employees: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM employees WHERE org_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    let nodes: Vec<DependencyNode> = [
        DependencyNode {
            kind: "organization".to_string(),
            count: child_count,
            items: children,
        },
        DependencyNode {
            kind: "room".to_string(),
            count: room_count,
            items: rooms,
        },
        DependencyNode {
            kind: "employee".to_string(),
            count: employee_count,
            items: employees,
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

/// GET /api/resources/organizations/{id}/rooms：获取组织节点下（含全部下级组织）
/// 的房间摘要列表，节点不存在 404。
///
/// 房间是「组织 → 房间 → 工位/机柜/设备」链上的空间归属点，组织页看的是
/// 该节点整个子树的房间，故与 resources/rooms 的 org_id 过滤同取子树口径；
/// 摘要带直属组织名与子项计数，便于在同一列表里区分下级组织的房间。
pub async fn get_org_rooms<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM organizations WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }
    // 工位/机柜计数用 COUNT(DISTINCT ...) 防止两路 LEFT JOIN 互相放大
    let rooms = sqlx::query_as::<_, RoomSummary>(
        r"WITH RECURSIVE org_tree AS (
             SELECT id FROM organizations WHERE id = $1
             UNION ALL
             SELECT o.id FROM organizations o JOIN org_tree t ON o.parent_id = t.id
         )
         SELECT r.id, r.name, r.room_type,
                o.name AS org_name,
                COUNT(DISTINCT w.id) AS workstation_count,
                COUNT(DISTINCT c.id) AS cabinet_count
         FROM rooms r
         JOIN organizations o ON r.org_id = o.id
         LEFT JOIN workstations w ON w.room_id = r.id
         LEFT JOIN cabinets c ON c.room_id = r.id
         WHERE r.org_id IN (SELECT id FROM org_tree)
         GROUP BY r.id, r.name, r.room_type, o.id, o.name
         ORDER BY o.name, r.name",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    Ok(foims_common::ok_json(
        rooms,
        "server.organization.rooms_fetched",
    ))
}
