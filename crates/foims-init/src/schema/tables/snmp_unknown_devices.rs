//! SNMP 未知设备登记表（snmp_unknown_devices）结构创建。
//!
//! 识别未命中（generic 兜底）时把 sysObjectID + sysDescr upsert 入表
//! （首见/末见/次数）：运维定期查看决定补哪些品牌 profile，
//! 替代「跟随上游自动获得覆盖」的旧模式。登记走后台旁路（best-effort）。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS snmp_unknown_devices (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            evidence_key VARCHAR(255) NOT NULL DEFAULT '',
            sys_object_id VARCHAR(255) NOT NULL DEFAULT '',
            sys_descr TEXT NOT NULL DEFAULT '',
            first_seen TIMESTAMP WITH TIME ZONE NOT NULL,
            last_seen TIMESTAMP WITH TIME ZONE NOT NULL,
            hit_count BIGINT NOT NULL DEFAULT 1,
            CONSTRAINT uq_snmp_unknown_devices_evidence UNIQUE (evidence_key)
        )",
    )
    .execute(pool)
    .await?;

    // 运维视角主查询路径：最近仍出现的未知设备优先
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_snmp_unknown_devices_last_seen \
         ON snmp_unknown_devices (last_seen DESC)",
    )
    .execute(pool)
    .await?;

    Ok(())
}
