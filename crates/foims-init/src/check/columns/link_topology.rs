//! 必需列清单的表族分组；所有条目均为 information_schema 校验常量。

use std::collections::HashMap;

pub(super) fn insert_columns(columns: &mut HashMap<&'static str, Vec<&'static str>>) {
    columns.insert(
        "cable_links",
        vec![
            "id",
            "a_endpoint_type",
            "a_endpoint_id",
            "b_endpoint_type",
            "b_endpoint_id",
            "link_type",
            "cable_label",
            "length_m",
            "tested",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "interface_ips",
        vec![
            "id",
            "device_interface_id",
            "subnet_id",
            "ip_address",
            "ip_version",
            "status",
            "source",
            "last_seen",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "topology_nodes",
        vec![
            "id",
            "device_id",
            "x",
            "y",
            "width",
            "height",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "topology_connections",
        vec![
            "id",
            "source_device_id",
            "target_device_id",
            "source_device_port_id",
            "target_device_port_id",
            "label",
            "auto_discovered",
            "connection_type",
            "created_at",
            "updated_at",
        ],
    );

    columns.insert(
        "topology_connection_members",
        vec![
            "id",
            "connection_id",
            "device_id",
            "device_port_id",
            "side",
            "created_at",
        ],
    );

    columns.insert(
        "topology_link_candidates",
        vec![
            "id",
            "discovery_source",
            "device_id",
            "local_port",
            "local_interface_id",
            "peer_device_id",
            "peer_chassis_id",
            "peer_port_id",
            "confidence",
            "status",
            "evidence",
            "created_at",
            "updated_at",
        ],
    );
}
