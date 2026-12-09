-- MAC 优先认领绑定台账（实施方案 §6 / 审计报告 D3 闭环）
-- 日期：2026-12-10
-- 背景：mac_sync 以 IP 为锚（snmp_neighbor_entries INNER JOIN interface_ips ON ip），
--       已知 MAC 换 IP 只能告警、不能自动归位。新增 mac_ip_bindings 记录
--       MAC 优先认领决策（bound/conflict + 证据 JSON），IP 锚逻辑与人工 IP
--       优先级不变，本表为纯增量派生数据。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建表，本脚本供存量库执行。

BEGIN;

CREATE TABLE IF NOT EXISTS mac_ip_bindings (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    device_interface_id UUID REFERENCES device_interfaces(id) ON DELETE CASCADE,
    ip_address INET NOT NULL,
    mac_address VARCHAR(20) NOT NULL,
    state VARCHAR(16) NOT NULL DEFAULT 'bound' CHECK (state IN ('bound','conflict')),
    evidence JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_mac_ip_bindings_device_ip UNIQUE(device_id, ip_address)
);

-- 绑定按网口反查（接口删除级联清绑定）
CREATE INDEX IF NOT EXISTS idx_mac_ip_bindings_interface
    ON mac_ip_bindings(device_interface_id);

COMMIT;
