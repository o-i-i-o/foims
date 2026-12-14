use super::*;

// 节点管理

pub async fn get_topology_nodes(pool: &PgPool) -> Result<Response, VisualizationError> {
    let nodes = sqlx::query_as::<_, TopologyNodeWithDevice>(
        r"SELECT tn.id, tn.device_id, tn.x, tn.y, tn.width, tn.height,
                 d.name AS device_name, d.device_type, d.brand, d.model,
                 d.seller, d.snmp_version, d.snmp_port,
                 w.name AS workstation_name,
                 r.id AS room_id, r.name AS room_name,
                 o.id AS org_id, o.name AS org_name,
                 c.id AS cabinet_id, c.name AS cabinet_name,
                 (SELECT host(dm.ip_address) FROM snmp_neighbor_entries dm
                   WHERE dm.device_id = d.id
                   ORDER BY dm.updated_at DESC, dm.id DESC LIMIT 1) AS ip_address
          FROM topology_nodes tn
          JOIN devices d ON tn.device_id = d.id
          LEFT JOIN workstations w ON d.workstation_id = w.id
          JOIN rooms r ON d.room_id = r.id
          JOIN organizations o ON r.org_id = o.id
          LEFT JOIN positions p ON d.position_id = p.id
          LEFT JOIN cabinets c ON p.cabinet_id = c.id
          ORDER BY tn.created_at",
    )
    .fetch_all(pool)
    .await?;

    Ok(ok_json(
        nodes,
        "server.visualization.topology_nodes_retrieved",
    ))
}

pub async fn save_topology_nodes(
    pool: &PgPool,
    req: TopologyNodesRequest,
) -> Result<Response, VisualizationError> {
    if req.nodes.is_empty() {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.nodes_empty",
        )));
    }

    let mut tx = pool.begin().await?;

    // 去重后再比对存在数：请求携带重复 device_id 时 COUNT≠原始长度
    // 会把合法 id 误报为不存在
    let device_ids: Vec<Uuid> = req
        .nodes
        .iter()
        .map(|n| n.device_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE id = ANY($1)")
        .bind(&device_ids)
        .fetch_one(&mut *tx)
        .await?;

    if existing_count as usize != device_ids.len() {
        return Err(VisualizationError::Validation(msg(
            "server.visualization.device_ids_invalid",
        )));
    }

    for node in &req.nodes {
        sqlx::query(
            r"INSERT INTO topology_nodes (device_id, x, y, width, height)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (device_id)
             DO UPDATE SET
                 x = EXCLUDED.x,
                 y = EXCLUDED.y,
                 width = EXCLUDED.width,
                 height = EXCLUDED.height,
                 updated_at = NOW()",
        )
        .bind(node.device_id)
        .bind(node.x)
        .bind(node.y)
        .bind(node.width)
        .bind(node.height)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    Ok(ok_json((), "server.visualization.topology_nodes_saved"))
}

pub async fn delete_topology_node(
    pool: &PgPool,
    device_id: Path<Uuid>,
) -> Result<Response, VisualizationError> {
    let device_id = device_id.0;

    let result = sqlx::query("DELETE FROM topology_nodes WHERE device_id = $1")
        .bind(device_id)
        .execute(pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(VisualizationError::NotFound(msg(
            "server.visualization.topology_node_not_found",
        )));
    }

    Ok(ok_json((), "server.visualization.topology_node_deleted"))
}
