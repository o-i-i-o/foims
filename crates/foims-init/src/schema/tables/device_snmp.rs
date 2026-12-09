//! 设备 SNMP 采集域（snmp_neighbor_entries、snmp_fdb_entries、device_lldps、
//! mac_ip_bindings、STP/链路质量/轮询健康运行态）表结构创建。
//!
//! snmp_neighbor_entries 存储设备 SNMP 观测到的邻居条目（IPv4 ARP /
//! IPv6 NDP，IP ↔ MAC ↔ 学习端口 ↔ VLAN）及本机学习口归属（local_*），
//! snmp_fdb_entries 存储交换机 FDB 原始观测（MAC → 桥端口 → ifIndex，
//! 作为学习口归属证据），device_lldps 存储设备 LLDP 邻居发现条目；
//! mac_ip_bindings 存储 MAC 优先认领决策台账（邻居 MAC 唯一命中网口时
//! 将观测 IP 绑定到该网口，冲突记冲突态，D3 闭环）；
//! device_stp_bridge/device_stp_ports 存储桥级与端口级 STP 运行态快照，
//! device_interface_quality 存储 EtherLike-MIB 链路质量快照，
//! device_snmp_status/device_snmp_poll_daily 存储轮询健康状态与按日
//! 可用率计数；各表同源于设备 SNMP 采集，与端口台账表 device_interfaces
//! 的 mac_address/vlan_id 配置语义无重复。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS snmp_neighbor_entries (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            ip_address INET NOT NULL,
            mac_address VARCHAR(20) NOT NULL,
            interface VARCHAR(50),
            vlan_id INTEGER,
            local_if_index INTEGER,
            local_interface_id UUID REFERENCES device_interfaces(id) ON DELETE SET NULL,
            local_source VARCHAR(16) NOT NULL DEFAULT 'arp',
            local_port_count INTEGER NOT NULL DEFAULT 0,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_snmp_neighbor_entries_ip_mac
                UNIQUE(device_id, ip_address, mac_address)
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS snmp_fdb_entries (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            mac_address VARCHAR(20) NOT NULL,
            vlan_id INTEGER NOT NULL DEFAULT 0,
            bridge_port INTEGER,
            if_index INTEGER NOT NULL DEFAULT 0,
            fdb_status VARCHAR(16) NOT NULL DEFAULT 'learned',
            first_seen TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            last_seen TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_snmp_fdb_entries_key
                UNIQUE(device_id, mac_address, vlan_id, if_index)
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_lldps (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            local_port VARCHAR(50) NOT NULL,
            rem_index INTEGER NOT NULL DEFAULT 0,
            neighbor_chassis_id VARCHAR(100),
            neighbor_port_id VARCHAR(100),
            neighbor_port_desc VARCHAR(255),
            neighbor_sys_name VARCHAR(255),
            neighbor_sys_desc TEXT,
            -- 邻居管理地址（E8，lldpRemManAddr，优先 IPv4）
            neighbor_mgmt_address VARCHAR(64),
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            UNIQUE(device_id, local_port, rem_index)
        )",
    )
    .execute(pool)
    .await?;

    // MAC 优先认领决策台账（D3）：邻居 MAC 唯一命中 device_interfaces 网口时
    // 将观测 IP 绑定到该网口（同 MAC 换 IP 自动归位）；MAC 命中多网口或与
    // interface_ips 登记网口不一致时记 conflict 态，不抢占人工 IP。
    // device_id 为观测来源交换机；唯一键 (device_id, ip_address) 与
    // snmp_neighbor_entries 的设备维度一致
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS mac_ip_bindings (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            device_interface_id UUID REFERENCES device_interfaces(id) ON DELETE CASCADE,
            ip_address INET NOT NULL,
            mac_address VARCHAR(20) NOT NULL,
            state VARCHAR(16) NOT NULL DEFAULT 'bound' CHECK (state IN ('bound','conflict')),
            evidence JSONB NOT NULL DEFAULT '{}',
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_mac_ip_bindings_device_ip UNIQUE(device_id, ip_address)
        )",
    )
    .execute(pool)
    .await?;

    // STP 桥级运行态快照（BRIDGE-MIB dot1dStp 标量，每设备一行覆盖式更新）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_stp_bridge (
            device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
            bridge_priority BIGINT,
            designated_root VARCHAR(64),
            root_cost BIGINT,
            root_port BIGINT,
            top_changes BIGINT,
            time_since_top_change_secs BIGINT,
            collected_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await?;

    // STP 端口运行态快照（dot1dStpPortTable，唯一键 device_id + if_index）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_stp_ports (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            if_index INTEGER NOT NULL,
            bridge_port INTEGER,
            state VARCHAR(16),
            enable VARCHAR(16),
            path_cost BIGINT,
            designated_root VARCHAR(64),
            designated_bridge VARCHAR(64),
            designated_port VARCHAR(32),
            forward_transitions BIGINT,
            collected_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_device_stp_ports_key UNIQUE(device_id, if_index)
        )",
    )
    .execute(pool)
    .await?;

    // 以太网链路质量快照（EtherLike-MIB dot3StatsTable 计数器 + 双工，
    // 唯一键 device_id + if_index；errors_delta/collisions_delta 为本轮增量）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_interface_quality (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            if_index INTEGER NOT NULL,
            duplex_status VARCHAR(8),
            alignment_errors BIGINT NOT NULL DEFAULT 0,
            fcs_errors BIGINT NOT NULL DEFAULT 0,
            single_collisions BIGINT NOT NULL DEFAULT 0,
            multiple_collisions BIGINT NOT NULL DEFAULT 0,
            late_collisions BIGINT NOT NULL DEFAULT 0,
            excessive_collisions BIGINT NOT NULL DEFAULT 0,
            carrier_sense_errors BIGINT NOT NULL DEFAULT 0,
            frame_too_longs BIGINT NOT NULL DEFAULT 0,
            internal_mac_rx_errors BIGINT NOT NULL DEFAULT 0,
            symbol_errors BIGINT NOT NULL DEFAULT 0,
            errors_delta BIGINT,
            collisions_delta BIGINT,
            prev_collected_at TIMESTAMP WITH TIME ZONE,
            collected_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_device_interface_quality_key UNIQUE(device_id, if_index)
        )",
    )
    .execute(pool)
    .await?;

    // 设备 SNMP 轮询健康状态（趋势轮询路径维护，每设备一行）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_snmp_status (
            device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
            last_poll_at TIMESTAMP WITH TIME ZONE,
            last_success_at TIMESTAMP WITH TIME ZONE,
            last_error TEXT,
            consecutive_failures INTEGER NOT NULL DEFAULT 0,
            rtt_ms INTEGER,
            -- 设备时间偏差秒（hrSystemDate − 服务器时间，F5；不可解析为 NULL）
            time_offset_secs INTEGER,
            poll_enabled BOOLEAN NOT NULL DEFAULT TRUE,
            collect_flags JSONB,
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
        )",
    )
    .execute(pool)
    .await?;

    // 轮询可用率按日计数（计划轮询次数/成功次数，24h/7d 聚合分母分子）
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS device_snmp_poll_daily (
            device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            day DATE NOT NULL,
            planned INTEGER NOT NULL DEFAULT 0,
            success INTEGER NOT NULL DEFAULT 0,
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            PRIMARY KEY(device_id, day)
        )",
    )
    .execute(pool)
    .await?;

    Ok(())
}
