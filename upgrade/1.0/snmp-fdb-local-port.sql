-- SNMP FDB 本机学习口归属（实施方案 §5 / 审计报告 E6/D2/§11）
-- 日期：2026-12-10
-- 背景：snmp_neighbor_entries.interface 仅记录 ARP/NDP 实例的 ifIndex
--       （通常是 Vlanif 等三层接口），无法回答「邻居 MAC 从本机哪个
--       物理口学到」。新增 snmp_fdb_entries 保存 FDB 原始观测
--       （MAC → 桥端口 → ifIndex），邻居表增 local_* 列保存归属结论。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建出新结构，
--       本脚本供存量库执行。应用侧采集/落库/展示已同步。

BEGIN;

-- 1. 邻居表本机学习口归属列
ALTER TABLE snmp_neighbor_entries
    ADD COLUMN IF NOT EXISTS local_if_index INTEGER,
    ADD COLUMN IF NOT EXISTS local_interface_id UUID
        REFERENCES device_interfaces(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS local_source VARCHAR(16) NOT NULL DEFAULT 'arp',
    ADD COLUMN IF NOT EXISTS local_port_count INTEGER NOT NULL DEFAULT 0;

-- 2. FDB 原始观测表
CREATE TABLE IF NOT EXISTS snmp_fdb_entries (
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
);

-- 3. 查询索引（幂等）
CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_local_interface
    ON snmp_neighbor_entries(device_id, local_interface_id);
CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_if
    ON snmp_fdb_entries(device_id, if_index);
CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_mac
    ON snmp_fdb_entries(device_id, mac_address);

COMMIT;
