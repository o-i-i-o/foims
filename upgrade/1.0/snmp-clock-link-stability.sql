-- 设备时间偏差与链路稳定性观测列（实施方案 §10 批次1 / 审计报告 F5/F6）
-- 日期：2026-12-10
-- 背景：F5 设备时钟不可信（无 hrSystemDate 采集），device_snmp_status 增
--       time_offset_secs 记录设备时间与服务器时间的偏差秒；F6 无链路稳定
--       性观测，device_interfaces 增 last_change_at（ifLastChange + sysUpTime
--       换算的最近链路变化时刻）。均为可空列，仅增量填充，无回填。
-- 说明：脚本幂等；全新部署由 foims-init 建表代码直接建表，本脚本供存量库执行。

BEGIN;

ALTER TABLE device_snmp_status
    ADD COLUMN IF NOT EXISTS time_offset_secs INTEGER;

ALTER TABLE device_interfaces
    ADD COLUMN IF NOT EXISTS last_change_at TIMESTAMPTZ;

COMMIT;
