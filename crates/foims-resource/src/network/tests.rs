use super::*;
use chrono::Utc;

fn valid_network() -> Network {
    Network {
        id: Uuid::new_v4(),
        name: "办公网".to_string(),
        network_region_id: Uuid::new_v4(),
        network_region: "办公区".to_string(),
        ipv4_cidr: Some("10.1.0.0/24".to_string()),
        ipv6_cidr: Some("2001:db8:1::/64".to_string()),
        ipv4_gateway: Some("10.1.0.254".to_string()),
        ipv6_gateway: Some("2001:db8:1::1".to_string()),
        ipv4_dns: Some(vec!["223.5.5.5".to_string(), "1.1.1.1".to_string()]),
        ipv6_dns: Some(vec!["2400:3200::1".to_string()]),
        description: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn validation_key(network: &Network) -> String {
    validate_network_fields(network)
        .err()
        .unwrap_or_else(|| panic!("非法最终行应被拒绝"))
        .message()
        .key()
        .to_string()
}

#[test]
fn final_state_accepts_valid_dual_stack_and_empty_dns() {
    let mut network = valid_network();
    assert!(validate_network_fields(&network).is_ok());
    network.ipv4_dns = Some(Vec::new());
    network.ipv6_dns = None;
    assert!(validate_network_fields(&network).is_ok());
}

#[test]
fn final_state_rejects_missing_both_cidrs() {
    let mut network = valid_network();
    network.ipv4_cidr = None;
    network.ipv6_cidr = None;
    assert_eq!(validation_key(&network), "server.network.cidr_required");
}

#[test]
fn final_state_rejects_wrong_family_cidr_and_gateway() {
    let mut network = valid_network();
    network.ipv4_cidr = Some("2001:db8:2::/64".to_string());
    assert_eq!(
        validation_key(&network),
        "server.network.validation.cidr_format"
    );

    let mut network = valid_network();
    network.ipv4_gateway = Some("2001:db8:1::1".to_string());
    assert_eq!(
        validation_key(&network),
        "server.network.validation.gateway_format"
    );
}

#[test]
fn final_state_rejects_outside_gateway_and_missing_family_cidr() {
    let mut network = valid_network();
    network.ipv4_gateway = Some("10.2.0.1".to_string());
    assert_eq!(
        validation_key(&network),
        "server.network.ipv4_gateway_not_in_cidr"
    );

    network = valid_network();
    network.ipv4_cidr = None;
    assert_eq!(
        validation_key(&network),
        "server.network.ipv4_gateway_requires_cidr"
    );
}

#[test]
fn final_state_rejects_wrong_family_dns_and_more_than_five_servers() {
    let mut network = valid_network();
    network.ipv4_dns = Some(vec!["2400:3200::1".to_string()]);
    assert_eq!(
        validation_key(&network),
        "server.network.validation.dns_invalid"
    );

    let mut network = valid_network();
    network.ipv6_dns = Some(vec!["1.1.1.1".to_string()]);
    assert_eq!(
        validation_key(&network),
        "server.network.validation.dns_invalid"
    );

    let mut network = valid_network();
    network.ipv4_dns = Some(
        (1..=6)
            .map(|last| format!("8.8.8.{last}"))
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        validation_key(&network),
        "server.network.validation.dns_count"
    );
}
