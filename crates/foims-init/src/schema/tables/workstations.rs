//! 工位（workstations）表结构创建。
//!
//! 工位是「组织 → 房间 → 工位 → 设备」链上的责任人载体：管理人可空（新建工位
//! 时未必已指定），一旦指定则必须与房间同属一个组织（触发器
//! `trg_validate_workstation_manager_org`）；员工删除时自动解除管理人引用。

pub async fn create(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS workstations (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            name VARCHAR(50) NOT NULL,
            room_id UUID NOT NULL REFERENCES rooms(id) ON DELETE RESTRICT,
            manager_employee_id UUID CONSTRAINT fk_workstations_manager_employee
                REFERENCES employees(id) ON DELETE SET NULL,
            description TEXT,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            CONSTRAINT uq_workstations_room_name UNIQUE (room_id, name)
        )",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"CREATE TABLE IF NOT EXISTS workstation_layouts (
            id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
            workstation_id UUID NOT NULL REFERENCES workstations(id) ON DELETE CASCADE,
            room_id UUID NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
            x INTEGER NOT NULL DEFAULT 0,
            y INTEGER NOT NULL DEFAULT 0,
            width INTEGER NOT NULL DEFAULT 160,
            height INTEGER NOT NULL DEFAULT 160,
            rotation INTEGER NOT NULL DEFAULT 0,
            created_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            updated_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
            UNIQUE(workstation_id)
        )",
    )
    .execute(pool)
    .await?;

    // CREATE TABLE IF NOT EXISTS 不会更新旧库外键；仅当员工外键已经唯一且
    // 为 SET NULL 时跳过，否则删除历史自动约束并按当前口径重建。
    sqlx::query(
        r"DO $$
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
                SELECT conname FROM pg_constraint
                WHERE conrelid = 'workstations'::regclass
                  AND contype = 'f'
                  AND confrelid = 'employees'::regclass
            LOOP
                EXECUTE format('ALTER TABLE workstations DROP CONSTRAINT %I', constraint_name);
            END LOOP;

            ALTER TABLE workstations
                ADD CONSTRAINT fk_workstations_manager_employee
                FOREIGN KEY (manager_employee_id) REFERENCES employees(id) ON DELETE SET NULL;
        END
        $$;",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_workstation_layouts_workstation_id ON workstation_layouts(workstation_id)",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_workstation_layouts_room_id ON workstation_layouts(room_id)",
    )
    .execute(pool)
    .await?;

    Ok(())
}
