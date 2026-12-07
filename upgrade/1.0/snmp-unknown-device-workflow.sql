-- snmp_unknown_devices 增加人工处置闭环字段
-- 日期：2026-12-08
-- ignored/ignored_at：忽略或已处理，自动清理跳过；last_device_id：最近来源设备。
-- 幂等，可重复执行。

BEGIN;

ALTER TABLE snmp_unknown_devices
    ADD COLUMN IF NOT EXISTS ignored BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE snmp_unknown_devices
    ADD COLUMN IF NOT EXISTS ignored_at TIMESTAMP WITH TIME ZONE;
ALTER TABLE snmp_unknown_devices
    ADD COLUMN IF NOT EXISTS last_device_id UUID REFERENCES devices(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS idx_snmp_unknown_devices_ignored_last_seen
    ON snmp_unknown_devices (ignored, last_seen DESC);

COMMIT;
