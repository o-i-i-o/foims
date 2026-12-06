-- snmp_neighbor_entries 唯一键加入 mac_address
-- 日期：2026-12-07
-- 背景：旧键 (device_id, ip_address) 会在同一 IP 对应多个 MAC 时（负载均衡
--       VIP、多宿主机、IP 复用/迁移窗口）静默覆盖先写入的 MAC，邻居表只剩
--       最后一条；改为 (device_id, ip_address, mac_address) 后逐对保留。
-- 说明：脚本幂等；DROP IF EXISTS 后重建，新库（已直接建新约束）可安全执行。
--       应用侧 upsert/清理 SQL 已同步改为按 (IP, MAC) 对匹配。

BEGIN;

ALTER TABLE snmp_neighbor_entries
    DROP CONSTRAINT IF EXISTS snmp_arp_entries_device_id_ip_address_key;
ALTER TABLE snmp_neighbor_entries
    DROP CONSTRAINT IF EXISTS snmp_neighbor_entries_device_id_ip_address_key;
ALTER TABLE snmp_neighbor_entries
    DROP CONSTRAINT IF EXISTS uq_snmp_neighbor_entries_ip_mac;

ALTER TABLE snmp_neighbor_entries
    ADD CONSTRAINT uq_snmp_neighbor_entries_ip_mac
    UNIQUE (device_id, ip_address, mac_address);

COMMIT;
