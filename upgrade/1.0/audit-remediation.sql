-- FOIMS 两份审计报告整改：数据库结构变更（PostgreSQL）
-- 日期：2026-12-05
-- 说明：本脚本按当前库结构幂等执行；加唯一索引前必须先处理存量重复。
-- 当前环境未提供可连接的开发库，脚本尚未实际执行验证。

BEGIN;

-- 0. 用户名/邮箱大小写不敏感唯一。先检测仅大小写不同的存量重复：
-- SELECT lower(username), array_agg(username) FROM users GROUP BY lower(username) HAVING count(*)>1;
-- SELECT lower(email), array_agg(email) FROM users GROUP BY lower(email) HAVING count(*)>1;
-- 冲突账户需先人工合并/改名，并确认下列归一化不会产生重复，再执行。
-- 归一化存量登录标识，避免旧账户带首尾空格时无法用 trim 后的输入登录。
UPDATE users SET username = lower(btrim(username)), email = lower(btrim(email));
CREATE UNIQUE INDEX IF NOT EXISTS uq_users_lower_username ON users(lower(username));
CREATE UNIQUE INDEX IF NOT EXISTS uq_users_lower_email ON users(lower(email));

-- 1. 一位一机：先检测重复。以下查询必须返回 0 行；若有行，先人工决定
--    保留哪台设备并将其余设备的 position_id 置 NULL，再创建唯一索引。
-- SELECT position_id, array_agg(id ORDER BY created_at) AS device_ids, count(*)
-- FROM devices
-- WHERE position_id IS NOT NULL
-- GROUP BY position_id
-- HAVING count(*) > 1;

CREATE UNIQUE INDEX IF NOT EXISTS uq_devices_position_id
    ON devices(position_id)
    WHERE position_id IS NOT NULL;

-- 2. 任务日志保留查询：按任务名+时间与全局时间排序。
CREATE INDEX IF NOT EXISTS idx_task_logs_start_time
    ON task_logs(start_time DESC);
CREATE INDEX IF NOT EXISTS idx_task_logs_name_start_time
    ON task_logs(task_name, start_time DESC);

-- 3. 拓扑节点最新 ARP 子查询：device_id + updated_at + id 确定性排序。
--    使用新索引名；IF NOT EXISTS 不会修改已存在的旧同名索引。
--    本脚本属于旧表历史整改链；已执行 neighbor-rename 或新基线没有旧表时
--    跳过本索引，避免乱序重跑因关系不存在而中止。
DO $$
BEGIN
    IF to_regclass('public.snmp_arp_entries') IS NOT NULL THEN
        CREATE INDEX IF NOT EXISTS idx_snmp_arp_entries_device_time
            ON snmp_arp_entries(device_id, updated_at DESC, id DESC);
    END IF;
END
$$;

-- 4. U 位重叠触发器：锁父机柜行，关闭 READ COMMITTED 下并发检查窗口。
CREATE OR REPLACE FUNCTION check_position_overlap() RETURNS TRIGGER AS $$
BEGIN
    IF NEW.cabinet_id IS NOT NULL THEN
        PERFORM id FROM cabinets WHERE id = NEW.cabinet_id FOR UPDATE;
    END IF;
    IF EXISTS (
        SELECT 1 FROM positions
        WHERE cabinet_id = NEW.cabinet_id
          AND id != NEW.id
          AND (
              (NEW.start_u BETWEEN start_u AND end_u)
              OR (NEW.end_u BETWEEN start_u AND end_u)
              OR (start_u BETWEEN NEW.start_u AND NEW.end_u)
              OR (end_u BETWEEN NEW.start_u AND NEW.end_u)
          )
    ) THEN
        RAISE EXCEPTION '机位U位范围重叠' USING ERRCODE = 'P0401';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_check_position_overlap ON positions;
CREATE TRIGGER trg_check_position_overlap
    BEFORE INSERT OR UPDATE ON positions
    FOR EACH ROW EXECUTE FUNCTION check_position_overlap();

-- 5. 物理拓扑唯一索引：端口必须随设备大小端整体交换。
--    旧索引定义不同，先 DROP 再重建；重建前以下查询应返回 0 行，
--    否则先合并反向重复连接及其成员端口：
-- SELECT LEAST(source_device_id,target_device_id), GREATEST(source_device_id,target_device_id),
--        CASE WHEN source_device_id <= target_device_id THEN source_device_port_id ELSE target_device_port_id END,
--        CASE WHEN source_device_id <= target_device_id THEN target_device_port_id ELSE source_device_port_id END,
--        count(*)
-- FROM topology_connections WHERE connection_type='physical'
-- GROUP BY 1,2,3,4 HAVING count(*) > 1;
-- 旧版本可能已创建同名但缺少 NULLS NOT DISTINCT 的索引；IF NOT EXISTS
-- 无法修正定义，因此本整改脚本始终重建为当前表达式（上方重复核查必须先通过）。
DROP INDEX IF EXISTS uq_topology_connections_physical;
CREATE UNIQUE INDEX uq_topology_connections_physical
    ON topology_connections (
        LEAST(source_device_id, target_device_id),
        GREATEST(source_device_id, target_device_id),
        (CASE WHEN source_device_id <= target_device_id
              THEN source_device_port_id ELSE target_device_port_id END),
        (CASE WHEN source_device_id <= target_device_id
              THEN target_device_port_id ELSE source_device_port_id END)
    )
    NULLS NOT DISTINCT
    WHERE connection_type = 'physical';

COMMIT;
