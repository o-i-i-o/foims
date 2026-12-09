-- LLDP/CDP 拓扑链路候选（实施方案 §8 / 审计报告 E18/D3 闭环）
-- 日期：2026-12-10
-- 背景：LLDP/CDP 已采集但连线仅由 cable_links 派生，发现能力未消费。
--       新增 topology_link_candidates 存储候选（来源/置信度/证据/状态），
--       人工接受后写入 cable_links 进入物理连线派生，不自动写线。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建表，本脚本供存量库执行。

BEGIN;

CREATE TABLE IF NOT EXISTS topology_link_candidates (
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
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 候选幂等键（与生成器 upsert 的 ON CONFLICT 推断一致）
CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_link_candidates_key
    ON topology_link_candidates (
        device_id,
        COALESCE(local_interface_id, '00000000-0000-0000-0000-000000000000'::uuid),
        discovery_source,
        peer_chassis_id,
        COALESCE(peer_port_id, '')
    );

CREATE INDEX IF NOT EXISTS idx_topology_link_candidates_status
    ON topology_link_candidates(status, updated_at DESC);

COMMIT;
