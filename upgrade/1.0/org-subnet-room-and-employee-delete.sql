-- 组织/房间/设备模型整改：
-- 1. 员工删除时自动解除工位管理人；
-- 2. 每个房间在事务提交时至少保留一个子网绑定。
--
-- 执行方式：psql -v ON_ERROR_STOP=1 ... -f 本文件。
-- 存量无子网房间不会被自动分配网段；脚本会先列出并中止，管理员补绑后重跑。

BEGIN;

DROP TABLE IF EXISTS tmp_rooms_without_network;
CREATE TEMP TABLE tmp_rooms_without_network ON COMMIT DROP AS
SELECT r.id, r.name
FROM rooms r
WHERE NOT EXISTS (
    SELECT 1 FROM room_networks rn WHERE rn.room_id = r.id
)
ORDER BY r.name;

-- 新写入的网口名禁止冒号（复合引用 "房间/设备:接口" 的分隔符）。
-- 存量 SNMP 名称可能天然含冒号，先列出供人工评估；此检查不自动改名。
SELECT id, device_id, name
FROM device_interfaces
WHERE position(':' IN name) > 0
ORDER BY device_id, name;

DO $$
DECLARE
    missing_count BIGINT;
    missing_names TEXT;
BEGIN
    SELECT COUNT(*), LEFT(STRING_AGG(name, '、' ORDER BY name), 500)
      INTO missing_count, missing_names
      FROM tmp_rooms_without_network;
    IF missing_count > 0 THEN
        RAISE EXCEPTION
            '存在 % 个未绑定子网的房间，请先补绑后重跑本脚本：%',
            missing_count, COALESCE(missing_names, '')
            USING ERRCODE = 'P0402';
    END IF;
END
$$;

-- 已存在唯一且定义正确的目标外键时跳过；否则清理历史自动约束/错误动作后重建。
DO $$
DECLARE
    constraint_name TEXT;
BEGIN
    IF (
        SELECT COUNT(*) = 1
           AND BOOL_AND(conname = 'fk_workstations_manager_employee' AND confdeltype = 'n')
        FROM pg_constraint
        WHERE conrelid = 'workstations'::regclass
          AND contype = 'f'
          AND confrelid = 'employees'::regclass
    ) THEN
        RETURN;
    END IF;

    FOR constraint_name IN
        SELECT c.conname
        FROM pg_constraint c
        WHERE c.conrelid = 'workstations'::regclass
          AND c.contype = 'f'
          AND c.confrelid = 'employees'::regclass
    LOOP
        EXECUTE format('ALTER TABLE workstations DROP CONSTRAINT %I', constraint_name);
    END LOOP;

    ALTER TABLE workstations
        ADD CONSTRAINT fk_workstations_manager_employee
        FOREIGN KEY (manager_employee_id) REFERENCES employees(id) ON DELETE SET NULL;
END
$$;

CREATE OR REPLACE FUNCTION validate_room_has_network() RETURNS TRIGGER AS $$
DECLARE
  target_room_ids UUID[];
  target_room_id UUID;
  network_count BIGINT;
BEGIN
  IF TG_TABLE_NAME = 'rooms' THEN
    target_room_ids := ARRAY[NEW.id];
  ELSIF TG_OP = 'DELETE' THEN
    target_room_ids := ARRAY[OLD.room_id];
  ELSIF TG_OP = 'UPDATE' AND OLD.room_id IS DISTINCT FROM NEW.room_id THEN
    target_room_ids := ARRAY[OLD.room_id, NEW.room_id];
  ELSE
    target_room_ids := ARRAY[NEW.room_id];
  END IF;

  FOREACH target_room_id IN ARRAY target_room_ids LOOP
    IF target_room_id IS NULL OR NOT EXISTS (SELECT 1 FROM rooms WHERE id = target_room_id) THEN
      CONTINUE;
    END IF;
    SELECT COUNT(*) INTO network_count FROM room_networks WHERE room_id = target_room_id;
    IF network_count = 0 THEN
      RAISE EXCEPTION '房间 % 至少需要绑定一个子网', target_room_id USING ERRCODE = 'P0402';
    END IF;
  END LOOP;
  RETURN NULL;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_rooms_require_network ON rooms;
CREATE CONSTRAINT TRIGGER trg_rooms_require_network
    AFTER INSERT OR UPDATE ON rooms
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION validate_room_has_network();

DROP TRIGGER IF EXISTS trg_room_networks_require_room_network ON room_networks;
CREATE CONSTRAINT TRIGGER trg_room_networks_require_room_network
    AFTER INSERT OR UPDATE OF room_id OR DELETE ON room_networks
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION validate_room_has_network();

COMMIT;
