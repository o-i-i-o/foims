//! 统一端口/网口表（device_interfaces）结构创建。
//!
//! 设备端口（原 device_ports）与设备网口已合并：`port_type`/`status`/
//! `speed` 为网络设备端口的二层属性（SNMP 维护），`device_managed`
//! 标记网口是否在设备编辑模态框中展示维护。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_interfaces (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            nic_id UUID REFERENCES device_nics(id) ON DELETE SET NULL,
            name VARCHAR(50) NOT NULL,
            -- IF-MIB 稳定标识与扩展列（SNMP 同步维护）：if_index 为幂等键，
            -- if_name/if_alias 为设备真实名称与描述，if_type 为 IANA ifType
            if_index INTEGER,
            if_name VARCHAR(64),
            if_alias VARCHAR(255),
            if_type INTEGER,
            physical_type VARCHAR(20) NOT NULL DEFAULT 'rj45' CHECK (physical_type IN (
                'rj45', 'sfp', 'sfp_plus', 'sfp28', 'qsfp_plus', 'qsfp28', 'wifi', 'virtual', 'other'
            )),
            interface_role VARCHAR(20) NOT NULL DEFAULT 'business' CHECK (interface_role IN (
                'management', 'business', 'loopback', 'uplink', 'other'
            )),
            mac_address VARCHAR(20),
            vlan_id INTEGER,
            description TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            port_type VARCHAR(20) NOT NULL DEFAULT 'access' CHECK (port_type IN (
                'access', 'trunk', 'hybrid', 'uplink', 'stack', 'console'
            )),
            status VARCHAR(20) NOT NULL DEFAULT 'up'
                CONSTRAINT chk_device_interfaces_status CHECK (status IN ('up', 'down', 'admin-down')),
            speed VARCHAR(20),
            native_vlan_id INTEGER,
            device_managed BOOLEAN NOT NULL DEFAULT FALSE,
            -- SNMP 实时采集端口：每设备最多一个（部分唯一索引见 indexes.rs），
            -- 流量只采该端口；未指定时采集探测到的第一个端口
            monitored BOOLEAN NOT NULL DEFAULT FALSE,
            -- 最近一次链路状态变化时刻（ifLastChange + sysUpTime 换算，F6）
            last_change_at TIMESTAMP WITH TIME ZONE,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            UNIQUE(device_id, name)
        )",
    )
    .execute(pool)
    .await?;

    Ok(())
}
