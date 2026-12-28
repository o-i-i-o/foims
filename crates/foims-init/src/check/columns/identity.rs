//! 必需列清单的表族分组；所有条目均为 information_schema 校验常量。

use std::collections::HashMap;

pub(super) fn insert_columns(columns: &mut HashMap<&'static str, Vec<&'static str>>) {
    columns.insert(
        "users",
        vec![
            "id",
            "username",
            "password_hash",
            "email",
            "phone",
            "role",
            "enabled",
            "security_version",
            "auth_provider",
            "oidc_issuer",
            "oidc_subject",
            "reset_token",
            "reset_token_expiry",
            "two_factor_secret",
            "two_factor_enabled",
            "two_factor_verified",
            "two_factor_email_code",
            "two_factor_email_code_expiry",
            "tokens_invalidated_at",
            "password_changed_at",
            "password_expiry_days",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "password_history",
        vec!["id", "user_id", "password_hash", "created_at"],
    );

    columns.insert(
        "network_regions",
        vec![
            "id",
            "name",
            "description",
            "ipv4_cidrs",
            "ipv6_cidrs",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "network_cidrs",
        vec![
            "id",
            "name",
            "network_region_id",
            "ipv4_cidr",
            "ipv6_cidr",
            "ipv4_gateway",
            "ipv6_gateway",
            "ipv4_dns",
            "ipv6_dns",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "rooms",
        vec![
            "id",
            "name",
            "room_type",
            "org_id",
            "total_power_watts",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "room_networks",
        vec!["id", "room_id", "subnet_id", "created_at", "updated_at"],
    );

    columns.insert(
        "cabinets",
        vec![
            "id",
            "name",
            "room_id",
            "capacity",
            "total_power_watts",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "workstations",
        vec![
            "id",
            "name",
            "room_id",
            "manager_employee_id",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "employees",
        vec![
            "id",
            "org_id",
            "name",
            "gender",
            "phone",
            "email",
            "hire_date",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "positions",
        vec![
            "id",
            "name",
            "cabinet_id",
            "start_u",
            "end_u",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "org_templates",
        vec![
            "id",
            "name",
            "levels",
            "icons",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "organizations",
        vec![
            "id",
            "name",
            "type_path",
            "parent_id",
            "template_id",
            "level_index",
            "description",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "device_templates",
        vec![
            "id",
            "name",
            "device_type",
            "brand",
            "model",
            "description",
            "created_at",
            "updated_at",
        ],
    );
}
