-- LLDP 同端口多邻居（实施方案 §7 / 审计报告 E10）
-- 日期：2026-12-10
-- 背景：device_lldps 旧唯一键 (device_id, local_port) 会在同一本地端口
--       挂多个 LLDP 邻居（共享介质/级联）时静默覆盖，仅保留最后一条；
--       新键 (device_id, local_port, rem_index) 按邻居索引逐条保留。
-- 说明：脚本幂等；先按旧键保留每端口最新一行（updated_at 最大，并列取
--       id 最大）去重，再重建唯一约束。全新部署由 foims-init 直接建新结构，
--       本脚本供存量库执行。应用侧 upsert/清理 SQL 已同步。

BEGIN;

-- 1. 新增 rem_index 列
ALTER TABLE device_lldps
    ADD COLUMN IF NOT EXISTS rem_index INTEGER NOT NULL DEFAULT 0;

-- 2-3. 仅在新唯一键尚未建立时执行首次迁移：按旧键每 (device_id, local_port)
--      保留最新一行，删除其余行，再重建唯一约束。
--      整个块可重复执行；新键已存在时跳过 DELETE，避免把同端口多邻居
--      （rem_index 不同）误判为旧键重复数据。
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conrelid = 'device_lldps'::regclass
           AND conname = 'uq_device_lldps_port_rem'
    ) THEN
        DELETE FROM device_lldps a
         USING device_lldps b
         WHERE a.device_id = b.device_id
           AND a.local_port = b.local_port
           AND (b.updated_at, b.id) > (a.updated_at, a.id);

        ALTER TABLE device_lldps
            DROP CONSTRAINT IF EXISTS device_lldps_device_id_local_port_key;
        ALTER TABLE device_lldps
            DROP CONSTRAINT IF EXISTS uq_device_lldps_port;

        ALTER TABLE device_lldps
            ADD CONSTRAINT uq_device_lldps_port_rem
            UNIQUE (device_id, local_port, rem_index);
    END IF;
END $$;

COMMIT;
