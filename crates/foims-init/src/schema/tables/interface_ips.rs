//! 接口 IP（interface_ips）表结构创建。
//!
//! MAC 地址归属于 device_interfaces（网口），主机名归属于 devices，
//! 本表仅存储 IP 本身及其网段归属，设备经 device_interface_id 关联。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS interface_ips (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_interface_id UUID NOT NULL REFERENCES device_interfaces(id) ON DELETE CASCADE,
            subnet_id UUID NOT NULL REFERENCES network_cidrs(id),
            ip_address INET NOT NULL,
            ip_version SMALLINT NOT NULL DEFAULT 4,
            status VARCHAR(20) NOT NULL DEFAULT 'active'
                CONSTRAINT chk_interface_ips_status CHECK (status IN ('active', 'inactive')),
            -- 地址来源：manual=人工录入，snmp=IP-MIB 自动同步（仅 snmp 行随同步清理）
            source VARCHAR(16) NOT NULL DEFAULT 'manual'
                CONSTRAINT chk_interface_ips_source CHECK (source IN ('manual', 'snmp')),
            last_seen TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_interface_ips_ip_address UNIQUE (ip_address)
        )",
    )
    .execute(pool)
    .await?;

    Ok(())
}
