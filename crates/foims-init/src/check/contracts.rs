//! 视图、列宽与非空约束等补充结构契约。

/// 必需视图清单（与 `schema/tables/views.rs` 一致）。
/// 视图缺失时列表接口直接 42P01 报错，必须纳入自检（K-5）。
#[must_use]
pub fn get_required_views() -> Vec<&'static str> {
    vec![
        "ip_with_details",
        "devices_with_details",
        "net_outlets_with_details",
        "patch_panels_with_details",
        "cable_links_with_details",
    ]
}

/// 必需列宽契约：`(表名, 列名, 期望 character_maximum_length)`。
///
/// 仅约束以密文落库的 SNMP 凭据列：AES-GCM（+12 字节 nonce +16 字节
/// 认证标签）+ base64 后长度膨胀，列宽必须容纳模型允许的最长明文
/// 加密结果，否则写入期 "value too long" 500。清单与
/// `schema/tables/devices.rs` 的 DDL 保持同步。
#[must_use]
pub fn get_required_column_widths() -> Vec<(&'static str, &'static str, i32)> {
    vec![
        ("devices", "snmp_community", 255),
        ("devices", "snmp_username", 128),
        ("devices", "snmp_auth_password", 255),
        ("devices", "snmp_priv_password", 255),
        ("devices", "ipmi_username", 62),
        ("devices", "ipmi_password", 160),
    ]
}

/// 非空约束契约：`(表名, 列名)`，期望 `information_schema.columns.is_nullable`
/// 为 'NO'。仅登记承载强制归属关系的列：此类列漂移为可空后，写入路径
/// 可能产生无法归属的孤儿数据。清单与 `schema/tables/` 的 DDL 保持同步。
#[must_use]
pub fn get_required_not_null_columns() -> Vec<(&'static str, &'static str)> {
    vec![
        // 房间必须归属组织：org_id 为空时房间在按组织筛选/盘点中不可见
        ("rooms", "org_id"),
        // IP 必须挂载在网口下（网口删除级联删除 IP）
        ("interface_ips", "device_interface_id"),
        // IP 必须归属子网（写入路径按房间绑定子网探测/显式指定，不允许 NULL）
        ("interface_ips", "subnet_id"),
        // agent 状态机（active|offline|disabled）必须有值
        ("monitored_hosts", "status"),
        // 数据来源（agent|snmp|ipmi）必须有值：区分 Agent 上报、SNMP 轮询与 IPMI 带外记录
        ("monitored_hosts", "source"),
        // 指标历史必须归属 agent 且带采集时间、降采样粒度与指标载荷
        ("host_metrics_history", "agent_id"),
        ("host_metrics_history", "collected_at"),
        ("host_metrics_history", "granularity"),
        ("host_metrics_history", "metrics"),
        // 告警 episode 必须归属主机并带指标名/生命周期状态/起止计时与阈值，
        // 静默窗口内的累计次数与通知行 ID 是就地刷新文案的依据
        ("host_alert_episodes", "host_id"),
        ("host_alert_episodes", "metric"),
        ("host_alert_episodes", "status"),
        ("host_alert_episodes", "started_at"),
        ("host_alert_episodes", "last_exceed_at"),
        ("host_alert_episodes", "threshold"),
        ("host_alert_episodes", "exceed_count"),
        ("host_alert_episodes", "notify_ids"),
    ]
}
