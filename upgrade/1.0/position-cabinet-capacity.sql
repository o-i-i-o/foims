-- 机位结束 U 不得超过所属机柜容量（最终提交状态）。
-- 执行前先运行以下只读核查；必须由人工迁入更大机柜或调整 U 区间，
-- 本脚本不会自动删除机位、改挂设备或篡改 U 位。查询返回行时脚本主动中止。
-- SELECT c.id AS cabinet_id, c.name AS cabinet_name, c.capacity,
--        p.id AS position_id, p.name AS position_name, p.end_u
-- FROM positions p JOIN cabinets c ON c.id = p.cabinet_id
-- WHERE p.end_u > c.capacity ORDER BY c.id, p.id;

BEGIN;

DO $$
DECLARE
    conflict_count BIGINT;
BEGIN
    SELECT COUNT(*) INTO conflict_count
      FROM positions p JOIN cabinets c ON c.id = p.cabinet_id
     WHERE p.end_u > c.capacity;
    IF conflict_count > 0 THEN
        RAISE EXCEPTION '存在 % 条结束 U 超过机柜容量的机位，请先按脚本注释核查并人工处理',
            conflict_count;
    END IF;
END
$$;

-- 与 trg_check_position_overlap 共用机柜父行锁；重叠检查保持即时失败。
CREATE OR REPLACE FUNCTION check_position_overlap() RETURNS TRIGGER AS $$
BEGIN
    IF NEW.cabinet_id IS NOT NULL THEN
        PERFORM id FROM cabinets WHERE id = NEW.cabinet_id FOR UPDATE;
        IF NOT EXISTS (
            SELECT 1 FROM cabinets
            WHERE id = NEW.cabinet_id AND capacity >= NEW.end_u
        ) THEN
            RAISE EXCEPTION '机位结束U超过机柜容量' USING ERRCODE = 'P0403';
        END IF;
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

-- 缩容检查延迟到 COMMIT，并读取最终容量/机位状态，允许导入批次内
-- 先缩容后调整机位；提交时仍有越界行则整笔事务回滚。
CREATE OR REPLACE FUNCTION check_cabinet_positions_capacity() RETURNS TRIGGER AS $$
DECLARE
    final_capacity INTEGER;
    exceeded_count BIGINT;
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.capacity IS NOT DISTINCT FROM OLD.capacity THEN
        RETURN NULL;
    END IF;
    SELECT capacity INTO final_capacity FROM cabinets WHERE id = NEW.id;
    SELECT COUNT(*) INTO exceeded_count
      FROM positions p
     WHERE p.cabinet_id = NEW.id AND p.end_u > final_capacity;
    IF exceeded_count > 0 THEN
        RAISE EXCEPTION '机柜容量低于既有机位结束 U（% 条）', exceeded_count
            USING ERRCODE = 'P0403';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_cabinets_positions_capacity ON cabinets;
CREATE CONSTRAINT TRIGGER trg_cabinets_positions_capacity
    AFTER UPDATE OF capacity ON cabinets
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION check_cabinet_positions_capacity();

CREATE OR REPLACE FUNCTION check_position_capacity_final() RETURNS TRIGGER AS $$
DECLARE
    final_end_u INTEGER;
    final_cabinet_id UUID;
    cabinet_capacity INTEGER;
BEGIN
    SELECT end_u, cabinet_id INTO final_end_u, final_cabinet_id
      FROM positions WHERE id = NEW.id;
    IF final_cabinet_id IS NULL THEN
        RETURN NULL;
    END IF;
    SELECT capacity INTO cabinet_capacity
      FROM cabinets WHERE id = final_cabinet_id;
    IF final_end_u > cabinet_capacity THEN
        RAISE EXCEPTION '机位结束 U 超过机柜容量' USING ERRCODE = 'P0403';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_positions_capacity_final ON positions;
CREATE CONSTRAINT TRIGGER trg_positions_capacity_final
    AFTER INSERT OR UPDATE OF cabinet_id, end_u ON positions
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION check_position_capacity_final();

COMMIT;
