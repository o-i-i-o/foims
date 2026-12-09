-- SNMP 台账能力补齐列与 PoE 预算表（实施方案 §10 批次2 / 审计报告 E5/E7/E8/E9/E11/E12/E13）
-- 日期：2026-12-10
-- 背景：VLAN 台账缺成员名与运行态成员（E5/E7）、LLDP 缺管理地址（E8）、
--       CDP 缺 Native VLAN（E9）、PoE 缺优先级/线对/预算（E12）、实体缺
--       接口别名映射与传感器缺单位（E13）。均为可空/带默认值列，仅增量
--       填充，无回填。E11 LACP 状态复用 device_lags.lacp_state 既有列。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建表，本脚本供存量库执行。

BEGIN;

ALTER TABLE device_lldps
    ADD COLUMN IF NOT EXISTS neighbor_mgmt_address VARCHAR(64);

ALTER TABLE device_vlans
    ADD COLUMN IF NOT EXISTS member_names JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD COLUMN IF NOT EXISTS current_member_ports JSONB;

ALTER TABLE device_cdps
    ADD COLUMN IF NOT EXISTS native_vlan INTEGER;

ALTER TABLE device_poe_ports
    ADD COLUMN IF NOT EXISTS power_priority INTEGER,
    ADD COLUMN IF NOT EXISTS power_pairs INTEGER;

CREATE TABLE IF NOT EXISTS device_poe_budget (
    device_id UUID PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    capacity_watts DOUBLE PRECISION,
    consumed_watts DOUBLE PRECISION,
    updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW()
);

ALTER TABLE device_entities
    ADD COLUMN IF NOT EXISTS interface_ifindexes JSONB NOT NULL DEFAULT '[]'::jsonb;

ALTER TABLE device_sensors
    ADD COLUMN IF NOT EXISTS sensor_unit VARCHAR(16);

COMMIT;
