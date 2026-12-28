-- SMTP 布尔 secure 迁移为显式 none/ssl/starttls。
-- 旧 secure=true 无法区分隐式 TLS 与 STARTTLS，按历史实现的 relay() 语义迁移为 ssl；
-- 原 STARTTLS 用户需在升级后按服务商端口重新选择 starttls。
BEGIN;

UPDATE system_configs
SET value = jsonb_set(
    value - 'secure',
    '{servers}',
    COALESCE(
        (
            SELECT jsonb_agg(
                CASE
                    WHEN item ? 'secure' THEN
                        (item - 'secure') || jsonb_build_object(
                            'tls_mode',
                            CASE WHEN item->>'secure' = 'true' THEN 'ssl' ELSE 'none' END
                        )
                    ELSE item || jsonb_build_object('tls_mode', 'none')
                END
            )
            FROM jsonb_array_elements(value->'servers') AS item
        ),
        '[]'::jsonb
    )
)
WHERE config_type = 'smtp'
  AND key = 'servers'
  AND jsonb_typeof(value->'servers') = 'array'
  AND EXISTS (
      SELECT 1
      FROM jsonb_array_elements(value->'servers') AS item
      WHERE item ? 'secure'
  );

COMMIT;
