-- SNMP 运行态能力（实施方案 §9 / 审计报告 F1/F2/F3）
-- 日期：2026-12-10
-- 背景：新增 STP 运行态（device_stp_bridge/device_stp_ports）、EtherLike
--       链路质量快照（device_interface_quality）与轮询健康状态
--       （device_snmp_status + device_snmp_poll_daily 按日可用率计数）。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建表，本脚本供存量库执行。

BEGIN;

CREATE TABLE IF NOT EXISTS device_stp_bridge (
    device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    bridge_priority BIGINT,
    designated_root VARCHAR(64),
    root_cost BIGINT,
    root_port BIGINT,
    top_changes BIGINT,
    time_since_top_change_secs BIGINT,
    collected_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS device_stp_ports (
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
    collected_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_device_stp_ports_key UNIQUE(device_id, if_index)
);

CREATE TABLE IF NOT EXISTS device_interface_quality (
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
    prev_collected_at TIMESTAMPTZ,
    collected_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_device_interface_quality_key UNIQUE(device_id, if_index)
);

CREATE TABLE IF NOT EXISTS device_snmp_status (
    device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    last_poll_at TIMESTAMPTZ,
    last_success_at TIMESTAMPTZ,
    last_error TEXT,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    rtt_ms INTEGER,
    poll_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    collect_flags JSONB,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS device_snmp_poll_daily (
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    day DATE NOT NULL,
    planned INTEGER NOT NULL DEFAULT 0,
    success INTEGER NOT NULL DEFAULT 0,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY(device_id, day)
);

CREATE INDEX IF NOT EXISTS idx_device_stp_ports_device_id
    ON device_stp_ports(device_id);
CREATE INDEX IF NOT EXISTS idx_device_interface_quality_device_id
    ON device_interface_quality(device_id);
CREATE INDEX IF NOT EXISTS idx_device_snmp_poll_daily_day
    ON device_snmp_poll_daily(day);

COMMIT;
