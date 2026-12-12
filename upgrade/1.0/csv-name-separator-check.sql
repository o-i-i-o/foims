-- CSV 复合路径名称分隔符存量预检。
--
-- 本脚本不修改数据。执行后若有记录，必须先在业务页面改名，再导出/导入：
--   房间、工位、机柜、设备、组织名中的 "/" 会破坏路径段；
--   设备接口名中的 ":" 会破坏 "房间/设备:接口" 编码。
-- 机位、配线架和接口位于末段，允许 "/"；信息点名称不参与 "/" 路径。

SELECT 'rooms' AS table_name, id::text AS row_id, name
FROM rooms WHERE name LIKE '%/%'
UNION ALL
SELECT 'workstations', id::text, name
FROM workstations WHERE name LIKE '%/%'
UNION ALL
SELECT 'cabinets', id::text, name
FROM cabinets WHERE name LIKE '%/%'
UNION ALL
SELECT 'devices', id::text, name
FROM devices WHERE name LIKE '%/%'
UNION ALL
SELECT 'organizations', id::text, name
FROM organizations WHERE name LIKE '%/%'
UNION ALL
SELECT 'device_interfaces', id::text, name
FROM device_interfaces WHERE name LIKE '%:%'
ORDER BY table_name, row_id;

-- 若上述查询返回 0 行，则无需处理。不要通过批量 REPLACE 自动改名：
-- 组织全路径、拓扑引用和外部监控命名可能依赖原名称，应由责任人逐条确认。
