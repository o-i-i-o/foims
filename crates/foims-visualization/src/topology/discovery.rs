use super::connections::derive_physical_connections;
use super::*;

// 自动发现（基于线路数据确保节点）

#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct AutoDiscoverResult {
    pub added_nodes: usize,
    pub discovered_connections: usize,
}

/// 自动发现：为设备模块中存在而布局中缺失的设备补齐拓扑节点，
/// 并基于线路数据派生物理连线。
///
/// 物理连线自 SQL 派生后无需落库，自动发现仅负责补节点。
///
/// 无来源列可区分本轮自动连线与 CSV 导入的 `auto_discovered` 行，因此
/// 保守地完全不删除旧存储连线，避免误删导入数据。
pub async fn auto_discover_all_topology(
    pool: &PgPool,
) -> Result<AutoDiscoverResult, VisualizationError> {
    let derived = derive_physical_connections(pool).await?;
    let mut tx = pool.begin().await?;

    // 坐标分配单语句完成：候选设备按名称排序，以现有节点总数为基偏移
    // 计算网格坐标；ON CONFLICT 容忍并发自动发现已补建同一设备节点。
    let added_nodes = sqlx::query_scalar::<_, Uuid>(
        r"WITH candidates AS (
            SELECT d.id, d.name
            FROM devices d
            WHERE NOT EXISTS (
                SELECT 1 FROM topology_nodes tn WHERE tn.device_id = d.id
            )
        ),
        ranked AS (
            SELECT c.id AS device_id,
                   ROW_NUMBER() OVER (ORDER BY c.name, c.id)
                       + (SELECT COUNT(*) FROM topology_nodes) AS ordinal
            FROM candidates c
        )
        INSERT INTO topology_nodes (device_id, x, y, width, height)
        SELECT device_id,
               (100 + ((ordinal - 1) % 8) * 250)::int,
               (100 + ((ordinal - 1) / 8) * 150)::int,
               200,
               100
        FROM ranked
        ON CONFLICT (device_id) DO NOTHING
        RETURNING device_id",
    )
    .fetch_all(&mut *tx)
    .await?
    .len();

    // 本轮没有新创建的存储连线可清理；节点补建与（未来若恢复的）本轮
    // 连线清理保持在同一事务内。当前不执行任何旧连线删除。
    tx.commit().await?;

    Ok(AutoDiscoverResult {
        added_nodes,
        discovered_connections: derived.len(),
    })
}

/// 批量自动发现：按线路数据补建缺失节点，返回新增节点数与派生连线数；
/// 不删除来源不可辨的历史存储连线。
pub async fn trigger_auto_discover(pool: &PgPool) -> Result<Response, VisualizationError> {
    let result = auto_discover_all_topology(pool).await?;
    Ok(ok_json(
        result,
        "server.visualization.auto_discover_completed",
    ))
}
