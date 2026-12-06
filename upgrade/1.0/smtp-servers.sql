-- SMTP 多服务器配置迁移：旧的 smtp key-value 行 → smtp.servers JSON 数组
-- 日期：2026-12-06
-- 背景：SMTP 配置由「单服务器逐项 key-value」改为「servers JSON 数组」，
--       列表第一台为默认服务器；邮件通知渠道的服务器选择存于
--       notification.smtp_server_id（初始为空，即使用默认服务器）。
-- 说明：脚本幂等——已存在 servers 键或没有旧配置时跳过转换；转换成功后删除旧键。

BEGIN;

INSERT INTO system_configs (config_type, key, value)
SELECT
    'smtp',
    'servers',
    jsonb_build_array(
        jsonb_build_object(
            'id', 'default',
            'name', '默认服务器',
            'host', COALESCE((SELECT value FROM system_configs WHERE config_type = 'smtp' AND key = 'host'), ''),
            'port', COALESCE((SELECT value::int FROM system_configs WHERE config_type = 'smtp' AND key = 'port' AND value ~ '^[0-9]+$'), 0),
            'username', COALESCE((SELECT value FROM system_configs WHERE config_type = 'smtp' AND key = 'username'), ''),
            'password', COALESCE((SELECT value FROM system_configs WHERE config_type = 'smtp' AND key = 'password'), ''),
            'from', COALESCE((SELECT value FROM system_configs WHERE config_type = 'smtp' AND key = 'from'), ''),
            'secure', COALESCE((SELECT value = 'true' FROM system_configs WHERE config_type = 'smtp' AND key = 'secure'), false)
        )
    )::text
WHERE EXISTS (SELECT 1 FROM system_configs WHERE config_type = 'smtp' AND key = 'host')
  AND NOT EXISTS (SELECT 1 FROM system_configs WHERE config_type = 'smtp' AND key = 'servers');

DELETE FROM system_configs
WHERE config_type = 'smtp'
  AND key IN ('host', 'port', 'username', 'password', 'from', 'secure')
  AND EXISTS (SELECT 1 FROM system_configs WHERE config_type = 'smtp' AND key = 'servers');

COMMIT;
