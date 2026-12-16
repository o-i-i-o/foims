//! 必需列清单的表族分组；所有条目均为 information_schema 校验常量。

use std::collections::HashMap;

pub(super) fn insert_columns(columns: &mut HashMap<&'static str, Vec<&'static str>>) {
    columns.insert(
        "operation_logs",
        vec![
            "id",
            "user_id",
            "action",
            "resource_type",
            "resource_id",
            "details",
            "success",
            "ip_address",
            "created_at",
        ],
    );

    columns.insert(
        "task_logs",
        vec![
            "id",
            "task_name",
            "status",
            "details",
            "start_time",
            "end_time",
            "duration",
        ],
    );

    columns.insert(
        "login_logs",
        vec![
            "id",
            "username",
            "ip_address",
            "user_agent",
            "success",
            "error_message",
            "created_at",
        ],
    );

    columns.insert(
        "revoked_tokens",
        vec!["id", "token_hash", "user_id", "revoked_at", "expiry"],
    );

    columns.insert(
        "notifications",
        vec![
            "id",
            "user_id",
            "title",
            "content",
            "notification_type",
            "read",
            "created_at",
        ],
    );

    columns.insert(
        "system_configs",
        vec![
            "id",
            "config_type",
            "key",
            "value",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "scheduled_tasks",
        vec![
            "id",
            "name",
            "task_type",
            "cron_expression",
            "enabled",
            "is_system",
            "config",
            "last_run_at",
            "next_run_at",
            "last_result",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "element_layouts",
        vec![
            "id",
            "room_id",
            "element_type",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "workstation_layouts",
        vec![
            "id",
            "workstation_id",
            "room_id",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "cabinet_layouts",
        vec![
            "id",
            "cabinet_id",
            "x",
            "y",
            "width",
            "height",
            "rotation",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "monitored_hosts",
        vec![
            "id",
            "machine_id",
            "source",
            "device_id",
            "label",
            "status",
            "hostname",
            "ip",
            "os",
            "kernel",
            "arch",
            "agent_version",
            "cpu_usage",
            "mem_usage_pct",
            "disk_usage_pct",
            "max_temp",
            "uptime_secs",
            "raw_metrics",
            "first_seen",
            "last_seen",
            "created_at",
        ],
    );

    columns.insert(
        "host_metrics_history",
        vec!["id", "agent_id", "collected_at", "granularity", "metrics"],
    );

    columns.insert(
        "host_alert_episodes",
        vec![
            "host_id",
            "metric",
            "status",
            "started_at",
            "opened_at",
            "resolved_at",
            "last_exceed_at",
            "last_notified_at",
            "last_value",
            "threshold",
            "exceed_count",
            "notify_ids",
            "resolved_notify_pending",
            "updated_at",
        ],
    );

    columns.insert(
        "agent_report_frames",
        vec![
            "host_id",
            "frame_hash",
            "report",
            "collected_at",
            "aggregated",
            "received_at",
        ],
    );
}
