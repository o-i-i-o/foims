-- 邻居表命名迁移：snmp_arp_entries → snmp_neighbor_entries
-- 日期：2026-12-06
-- 背景：该表同时承载 IPv4 ARP 与 IPv6 NDP（ipNetToPhysical）学到的 IP↔MAC，
--       旧名只描述 IPv4 ARP，故表名、索引、约束、触发器与事件值统一改为邻居语义。
-- 说明：脚本幂等，可在新库（已直接建新表）上安全执行（旧对象不存在时跳过）。

BEGIN;

-- 1. 表重命名（新库已建 snmp_neighbor_entries 时旧表不存在，自动跳过）
ALTER TABLE IF EXISTS snmp_arp_entries RENAME TO snmp_neighbor_entries;

-- 2. 普通索引重命名（约束自带索引由第 3 步随约束一起改名）
ALTER INDEX IF EXISTS idx_snmp_arp_entries_device_id RENAME TO idx_snmp_neighbor_entries_device_id;
ALTER INDEX IF EXISTS idx_snmp_arp_entries_device_time RENAME TO idx_snmp_neighbor_entries_device_time;
ALTER INDEX IF EXISTS idx_snmp_arp_entries_ip_address RENAME TO idx_snmp_neighbor_entries_ip_address;
ALTER INDEX IF EXISTS idx_snmp_arp_entries_mac_address RENAME TO idx_snmp_neighbor_entries_mac_address;

-- 3. 约束与 updated_at 触发器重命名（RENAME 不支持 IF EXISTS，用目录判断）。
--    约束改名会同步改名其底层索引（主键/唯一约束）。
DO $$
DECLARE
    r record;
BEGIN
    IF to_regclass('public.snmp_neighbor_entries') IS NOT NULL THEN
        FOR r IN
            SELECT conname FROM pg_constraint
            WHERE conrelid = 'public.snmp_neighbor_entries'::regclass
              AND conname LIKE 'snmp_arp_entries\_%'
        LOOP
            EXECUTE format(
                'ALTER TABLE snmp_neighbor_entries RENAME CONSTRAINT %I TO %I',
                r.conname,
                'snmp_neighbor_entries_' || substr(r.conname, length('snmp_arp_entries_') + 1)
            );
        END LOOP;

        IF EXISTS (
            SELECT 1 FROM pg_trigger
            WHERE tgname = 'trg_snmp_arp_entries_updated_at'
              AND tgrelid = 'public.snmp_neighbor_entries'::regclass
        ) THEN
            ALTER TRIGGER trg_snmp_arp_entries_updated_at ON snmp_neighbor_entries
                RENAME TO trg_snmp_neighbor_entries_updated_at;
        END IF;
    END IF;
END
$$;

-- 4. 存量观测事件类型值迁移
UPDATE snmp_events SET event_type = 'neighbor_added'    WHERE event_type = 'arp_added';
UPDATE snmp_events SET event_type = 'neighbor_removed'  WHERE event_type = 'arp_removed';
UPDATE snmp_events SET event_type = 'neighbor_conflict' WHERE event_type = 'arp_conflict';

COMMIT;
