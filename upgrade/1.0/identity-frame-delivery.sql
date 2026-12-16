-- 两轮全局审计修复：OIDC 稳定身份、Agent 帧幂等与恢复通知补偿。
-- 基于 1.0.0 基准库；可重复执行。

-- 会话安全版本：角色/密码/启用状态等安全变更时递增，JWT sv 必须与当前值一致。
ALTER TABLE users ADD COLUMN IF NOT EXISTS security_version BIGINT NOT NULL DEFAULT 0;

ALTER TABLE users ADD COLUMN IF NOT EXISTS oidc_issuer TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS oidc_subject TEXT;

-- 仅已绑定身份参与唯一约束，本地/LDAP 账户的双 NULL 不互相冲突。
CREATE UNIQUE INDEX IF NOT EXISTS uq_users_oidc_identity
    ON users (oidc_issuer, oidc_subject) NULLS NOT DISTINCT
    WHERE oidc_issuer IS NOT NULL AND oidc_subject IS NOT NULL;

ALTER TABLE host_alert_episodes
    ADD COLUMN IF NOT EXISTS resolved_notify_pending BOOLEAN NOT NULL DEFAULT FALSE;

-- 该表由本次修复首次引入，尚无已发布旧结构；开发库若建过中间版本，
-- 需先 DROP TABLE agent_report_frames 再执行本脚本（仅去重/补偿数据）。
CREATE TABLE IF NOT EXISTS agent_report_frames (
    host_id UUID NOT NULL REFERENCES monitored_hosts(id) ON DELETE CASCADE,
    frame_hash BYTEA NOT NULL,
    report JSONB NOT NULL,
    collected_at TIMESTAMP WITH TIME ZONE NOT NULL,
    aggregated BOOLEAN NOT NULL DEFAULT FALSE,
    received_at TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT NOW(),
    PRIMARY KEY (host_id, frame_hash)
);

-- pending 扫描只取未聚合行；部分索引同时控制恢复与状态查询的扫描成本。
CREATE INDEX IF NOT EXISTS idx_agent_report_frames_pending
    ON agent_report_frames (received_at)
    WHERE NOT aggregated;
