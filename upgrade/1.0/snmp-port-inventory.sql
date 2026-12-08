-- SNMP 端口台账与自身接口 IP 同步（PostgreSQL）
-- 日期：2026-12-09
-- 内容：
--   1. device_interfaces 增加 IF-MIB 稳定标识与扩展列；
--   2. interface_ips 增加来源列（manual/snmp），仅 snmp 行随同步清理；
--   3. 端口以 (device_id, if_index) 幂等，历史/手工行为 NULL 不参与唯一性。
-- 说明：脚本幂等，可重复执行；新库由 foims-init 直接建表，无需执行本脚本。

BEGIN;

ALTER TABLE device_interfaces
    ADD COLUMN IF NOT EXISTS if_index INTEGER,
    ADD COLUMN IF NOT EXISTS if_name VARCHAR(64),
    ADD COLUMN IF NOT EXISTS if_alias VARCHAR(255),
    ADD COLUMN IF NOT EXISTS if_type INTEGER;

CREATE UNIQUE INDEX IF NOT EXISTS uq_device_interfaces_if_index
    ON device_interfaces(device_id, if_index)
    WHERE if_index IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_device_interfaces_name
    ON device_interfaces(device_id, name);

ALTER TABLE interface_ips
    ADD COLUMN IF NOT EXISTS source VARCHAR(16) NOT NULL DEFAULT 'manual';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'chk_interface_ips_source'
          AND conrelid = 'interface_ips'::regclass
    ) THEN
        ALTER TABLE interface_ips
            ADD CONSTRAINT chk_interface_ips_source
            CHECK (source IN ('manual', 'snmp'));
    END IF;
END
$$;

CREATE INDEX IF NOT EXISTS idx_interface_ips_interface_source
    ON interface_ips(device_interface_id, source);

COMMIT;
