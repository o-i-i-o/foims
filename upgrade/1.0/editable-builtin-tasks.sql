-- 内置任务统一参与数据库到期派发后的扫描索引。
-- 旧 idx_scheduled_tasks_enabled 保留不删：它仍可用于按启用状态筛选列表。
CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_due
    ON scheduled_tasks(next_run_at)
    WHERE enabled = true;
