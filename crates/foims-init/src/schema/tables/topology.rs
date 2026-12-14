//! 拓扑节点与连线表结构创建（设备可视化）。
//!
//! topology_connections 仅存储手动连线（物理示意）与逻辑连线（链路聚合）；
//! 设备间的真实物理连线由 cable_links 实时派生，不再落库。
//! topology_link_candidates 存储 LLDP/CDP 自动发现的链路候选：
//! 仅产候选不自动写线，人工接受后写入 cable_links 进入物理连线派生。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS topology_link_candidates (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            discovery_source VARCHAR(8) NOT NULL CHECK (discovery_source IN ('lldp','cdp')),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            local_port VARCHAR(50) NOT NULL,
            local_interface_id UUID REFERENCES device_interfaces(id) ON DELETE SET NULL,
            peer_device_id UUID REFERENCES devices(id) ON DELETE SET NULL,
            peer_chassis_id VARCHAR(100) NOT NULL,
            peer_port_id VARCHAR(100),
            confidence VARCHAR(8) NOT NULL CHECK (confidence IN ('high','medium','low')),
            status VARCHAR(8) NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','accepted','rejected')),
            evidence JSONB NOT NULL DEFAULT '{}',
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await?;

    // 候选幂等键：接口未解析/对端端口为空时以哨兵值参与唯一索引，
    // 生成器 upsert 的 ON CONFLICT 推断与该表达式完全一致
    sqlx::query(
        r"CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_link_candidates_key
           ON topology_link_candidates (
             device_id,
             COALESCE(local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid),
             discovery_source,
             peer_chassis_id,
             COALESCE(peer_port_id, '')
           )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_topology_link_candidates_status ON topology_link_candidates(status, updated_at DESC)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS topology_nodes (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            x INTEGER NOT NULL DEFAULT 100,
            y INTEGER NOT NULL DEFAULT 100,
            width INTEGER NOT NULL DEFAULT 200,
            height INTEGER NOT NULL DEFAULT 100,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            UNIQUE(device_id)
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS topology_connections (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            source_device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            target_device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            source_device_port_id UUID REFERENCES device_interfaces(id) ON DELETE SET NULL,
            target_device_port_id UUID REFERENCES device_interfaces(id) ON DELETE SET NULL,
            label VARCHAR(100),
            auto_discovered BOOLEAN NOT NULL DEFAULT FALSE,
            connection_type VARCHAR(20) NOT NULL DEFAULT 'physical',
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT chk_no_self_connection CHECK (source_device_id != target_device_id),
            CONSTRAINT chk_topology_connections_type CHECK (connection_type IN ('physical', 'logical'))
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS topology_connection_members (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            connection_id UUID NOT NULL REFERENCES topology_connections(id) ON DELETE CASCADE,
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            device_port_id UUID NOT NULL REFERENCES device_interfaces(id) ON DELETE CASCADE,
            side VARCHAR(10) NOT NULL CHECK (side IN ('source', 'target')),
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_topology_connection_member_port UNIQUE (connection_id, device_port_id)
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_topology_nodes_device_id ON topology_nodes(device_id)",
    )
    .execute(pool)
    .await?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_topology_connections_source ON topology_connections(source_device_id)")
        .execute(pool)
        .await?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_topology_connections_target ON topology_connections(target_device_id)")
        .execute(pool)
        .await?;

    // 同一对设备之间只允许一条逻辑连接（链路聚合）：以表达式部分索引
    // 兜底并发下的 check-then-insert（清单见 check.rs 必需索引）。
    // 物理连线同一对设备允许多条，但同一端口组合（含 NULL 端口，
    // NULLS NOT DISTINCT）只允许一条
    sqlx::query(
        r"CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_connections_logical
           ON topology_connections (
             LEAST(source_device_id, target_device_id),
             GREATEST(source_device_id, target_device_id)
           )
           WHERE connection_type = 'logical'",
    )
    .execute(pool)
    .await?;

    // IF NOT EXISTS 不会修正同名旧索引。仅当关键表达式或
    // NULLS NOT DISTINCT 缺失时删除重建；正常启动不做 DROP/REINDEX。
    let physical_definition: Option<String> = sqlx::query_scalar(
        "SELECT pg_get_indexdef(x.indexrelid) \
           FROM pg_class c JOIN pg_index x ON x.indexrelid = c.oid \
           JOIN pg_namespace n ON n.oid = c.relnamespace \
          WHERE n.nspname = 'public' AND c.relname = 'uq_topology_connections_physical'",
    )
    .fetch_optional(pool)
    .await?;
    if physical_definition.is_some_and(|definition| {
        !crate::check::topology_physical_index_definition_current(&definition)
    }) {
        sqlx::query("DROP INDEX uq_topology_connections_physical")
            .execute(pool)
            .await?;
    }

    // 物理连线去重兜底：设备与端口作为整体换向，反向提交视为同一连接。
    // 端口表达式必须随设备大小端交换，不能只排序设备 ID。
    sqlx::query(
        r"CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_connections_physical
           ON topology_connections (
             LEAST(source_device_id, target_device_id),
             GREATEST(source_device_id, target_device_id),
             (CASE WHEN source_device_id <= target_device_id
                   THEN source_device_port_id ELSE target_device_port_id END),
             (CASE WHEN source_device_id <= target_device_id
                   THEN target_device_port_id ELSE source_device_port_id END)
           )
           NULLS NOT DISTINCT
           WHERE connection_type = 'physical'",
    )
    .execute(pool)
    .await?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_tcm_connection ON topology_connection_members(connection_id)")
        .execute(pool)
        .await?;

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_tcm_device_port ON topology_connection_members(device_port_id)")
        .execute(pool)
        .await?;

    // 成员表仅承载逻辑连线（链路聚合）的成员端口，端口全域唯一：
    // 同一端口不得同时参与两条逻辑连线，约束兜底并发下的 check-then-insert
    //（预检见 foims-visualization/topology.rs，冲突映射见必需索引清单）
    sqlx::query(
        r"CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_connection_member_port_global
           ON topology_connection_members (device_port_id)",
    )
    .execute(pool)
    .await?;

    Ok(())
}
