use super::candidates::*;
use super::connections::*;
use super::*;

/// 固定 UUID 便于断言（末字节承载序号，字符串形式为 ...00NN）
fn uuid(n: u8) -> Uuid {
    let mut bytes = [0u8; 16];
    bytes[15] = n;
    Uuid::from_bytes(bytes)
}

#[test]
fn 物理端点规范化_反向提交随设备交换端口() {
    let device_a = uuid(1);
    let device_b = uuid(2);
    let port_a = uuid(0xa1);
    let port_b = uuid(0xb2);

    let forward = normalize_physical_endpoints(device_a, Some(port_a), device_b, Some(port_b));
    let reverse = normalize_physical_endpoints(device_b, Some(port_b), device_a, Some(port_a));

    assert_eq!(forward, reverse);
    assert_eq!(
        forward,
        [(device_a, Some(port_a)), (device_b, Some(port_b))]
    );
}

#[test]
fn 物理端点规范化_保留空端口并区分不同端口组合() {
    let device_a = uuid(1);
    let device_b = uuid(2);
    let port_a = uuid(0xa1);
    let port_b = uuid(0xb2);

    let null_forward = normalize_physical_endpoints(device_a, None, device_b, Some(port_b));
    let null_reverse = normalize_physical_endpoints(device_b, Some(port_b), device_a, None);
    assert_eq!(null_forward, null_reverse);

    let other_ports = normalize_physical_endpoints(device_a, Some(port_b), device_b, Some(port_a));
    assert_ne!(
        null_forward, other_ports,
        "None 与具体端口不能视为同一端点组合"
    );

    let both_null = normalize_physical_endpoints(device_a, None, device_b, None);
    assert_ne!(both_null, null_forward);
}

fn iface(id: Uuid, device: Uuid, name: &str, mac: Option<&str>) -> IfaceRow {
    IfaceRow {
        id,
        device_id: device,
        name: name.to_string(),
        if_name: None,
        mac_address: mac.map(str::to_string),
    }
}

fn device(id: Uuid, name: &str, hostname: Option<&str>) -> DeviceRow {
    DeviceRow {
        id,
        name: name.to_string(),
        hostname: hostname.map(str::to_string),
    }
}

fn lldp(
    device: Uuid,
    local_port: &str,
    chassis: Option<&str>,
    port_id: Option<&str>,
) -> LldpObsRow {
    LldpObsRow {
        device_id: device,
        local_port: local_port.to_string(),
        chassis_id: chassis.map(str::to_string),
        port_id: port_id.map(str::to_string),
    }
}

fn cdp(device: Uuid, local_port: &str, neighbor: Option<&str>, port: Option<&str>) -> CdpObsRow {
    CdpObsRow {
        device_id: device,
        local_port: local_port.to_string(),
        neighbor_device: neighbor.map(str::to_string),
        neighbor_port: port.map(str::to_string),
    }
}

fn fixture() -> (Uuid, Uuid, Vec<IfaceRow>, Vec<DeviceRow>) {
    let dev_a = uuid(1);
    let dev_b = uuid(2);
    let ifaces = vec![
        iface(uuid(0xa1), dev_a, "GE1/0/1", Some("AA:AA:AA:00:00:01")),
        iface(uuid(0xa2), dev_a, "GE1/0/2", Some("AA:AA:AA:00:00:02")),
        iface(uuid(0xb1), dev_b, "GE1/0/1", Some("BB:BB:BB:00:00:01")),
        iface(uuid(0xb2), dev_b, "GE1/0/2", Some("BB:BB:BB:00:00:02")),
    ];
    let devices = vec![
        device(dev_a, "sw-a", Some("sw-a.corp")),
        device(dev_b, "sw-b", Some("sw-b.corp")),
    ];
    (dev_a, dev_b, ifaces, devices)
}

#[test]
fn 候选_lldp_双向命中为_high() {
    let (dev_a, dev_b, ifaces, devices) = fixture();
    let lldp = vec![
        lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
        lldp(dev_b, "GE1/0/2", Some("AA:AA:AA:00:00:01"), Some("GE1/0/1")),
    ];
    let drafts = generate_link_candidates(&lldp, &[], &ifaces, &devices);
    assert_eq!(drafts.len(), 2, "双向互指各产生一条候选");
    let a_side = drafts.iter().find(|d| d.device_id == dev_a).unwrap();
    assert_eq!(a_side.confidence, "high");
    assert_eq!(a_side.local_interface_id, Some(uuid(0xa1)));
    assert_eq!(a_side.peer_device_id, Some(dev_b));
    assert_eq!(a_side.peer_port_id, Some("GE1/0/2".to_string()));
}

#[test]
fn 候选_lldp_单侧为_medium_对端不可解析为_low() {
    let (dev_a, dev_b, ifaces, devices) = fixture();
    // 单侧：仅 A 指向 B
    let drafts = generate_link_candidates(
        &[lldp(
            dev_a,
            "GE1/0/1",
            Some("BB:BB:BB:00:00:01"),
            Some("GE1/0/2"),
        )],
        &[],
        &ifaces,
        &devices,
    );
    assert_eq!(drafts[0].confidence, "medium");

    // 对端 chassis 非 MAC（如系统名）→ low，peer_device_id 为 None
    let drafts = generate_link_candidates(
        &[lldp(dev_a, "GE1/0/1", Some("core-sw-01"), Some("GE1/0/2"))],
        &[],
        &ifaces,
        &devices,
    );
    assert_eq!(drafts[0].confidence, "low");
    assert_eq!(drafts[0].peer_device_id, None);
    let _ = dev_b;
}

#[test]
fn 候选_cdp_按设备名与主机名解析对端() {
    let (dev_a, dev_b, ifaces, devices) = fixture();
    let drafts = generate_link_candidates(
        &[],
        &[cdp(dev_a, "GE1/0/2", Some("sw-b"), Some("GE1/0/2"))],
        &ifaces,
        &devices,
    );
    assert_eq!(drafts[0].confidence, "medium");
    assert_eq!(drafts[0].peer_device_id, Some(dev_b));

    let drafts = generate_link_candidates(
        &[],
        &[cdp(dev_a, "GE1/0/2", Some("sw-b.corp"), None)],
        &ifaces,
        &devices,
    );
    assert_eq!(drafts[0].peer_device_id, Some(dev_b), "主机名也应命中");

    let drafts = generate_link_candidates(
        &[],
        &[cdp(dev_a, "GE1/0/2", Some("unknown-box"), None)],
        &ifaces,
        &devices,
    );
    assert_eq!(drafts[0].confidence, "low");
}

#[test]
fn 候选_同键保留一条_不同chassis各自成键() {
    let (dev_a, _dev_b, ifaces, devices) = fixture();
    // 完全相同键的重复观测只保留一条草稿
    let rows = vec![
        lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
        lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
    ];
    let drafts = generate_link_candidates(&rows, &[], &ifaces, &devices);
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].confidence, "medium");

    // 连接键含对端 chassis：同端口不同 chassis 是不同候选（共享介质
    // 场景下各自成立），不做跨 chassis 合并
    let rows = vec![
        lldp(dev_a, "GE1/0/1", Some("BB:BB:BB:00:00:01"), Some("GE1/0/2")),
        lldp(dev_a, "GE1/0/1", Some("non-mac-chassis"), Some("GE1/0/2")),
    ];
    let drafts = generate_link_candidates(&rows, &[], &ifaces, &devices);
    assert_eq!(drafts.len(), 2);
}

#[test]
fn 拓扑节点条目_序列化键名与往返() {
    let item = TopologyNodeItem {
        device_id: uuid(1),
        x: 10,
        y: 20,
        width: 200,
        height: 100,
    };
    let json = serde_json::to_string(&item).unwrap_or_else(|e| panic!("序列化失败: {e}"));
    assert_eq!(
        json,
        r#"{"device_id":"00000000-0000-0000-0000-000000000001","x":10,"y":20,"width":200,"height":100}"#
    );
    let back: TopologyNodeItem =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(back.device_id, item.device_id);
    assert_eq!(
        (back.x, back.y, back.width, back.height),
        (10, 20, 200, 100)
    );
}

#[test]
fn 拓扑节点保存请求_空列表与多节点反序列化() {
    let req: TopologyNodesRequest =
        serde_json::from_str(r#"{"nodes": []}"#).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert!(req.nodes.is_empty());

    let req: TopologyNodesRequest = serde_json::from_str(
            r#"{"nodes": [
                {"device_id": "00000000-0000-0000-0000-000000000001", "x": 0, "y": 0, "width": 1, "height": 1},
                {"device_id": "00000000-0000-0000-0000-000000000002", "x": 5, "y": 6, "width": 7, "height": 8}
            ]}"#,
        )
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(req.nodes.len(), 2);
    assert_eq!(req.nodes[1].device_id, uuid(2));
    assert_eq!((req.nodes[1].x, req.nodes[1].y), (5, 6));
}

/// 节点坐标校验：合法范围通过，负坐标/极值/非正尺寸拒绝
#[test]
fn 拓扑节点保存请求_坐标校验() {
    let node_json = |x: i32, y: i32, w: i32, h: i32| {
        format!(
            r#"{{"nodes": [{{"device_id": "00000000-0000-0000-0000-000000000001",
                     "x": {x}, "y": {y}, "width": {w}, "height": {h}}}]}}"#
        )
    };

    let ok: TopologyNodesRequest = serde_json::from_str(&node_json(0, 100000, 1, 10000))
        .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert!(ok.validate().is_ok(), "边界坐标应合法");

    for (x, y, w, h) in [
        (-1, 0, 200, 100),
        (0, 100001, 200, 100),
        (0, 0, 0, 100),
        (0, 0, 200, 10001),
    ] {
        let req: TopologyNodesRequest = serde_json::from_str(&node_json(x, y, w, h))
            .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
        assert!(req.validate().is_err(), "({x},{y},{w},{h}) 应被拒绝");
    }
}

#[test]
fn 连线请求_缺省connection_type为none() {
    let req: TopologyConnectionRequest = serde_json::from_str(
        r#"{"source_device_id": "00000000-0000-0000-0000-000000000001",
                "target_device_id": "00000000-0000-0000-0000-000000000002"}"#,
    )
    .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(
        req.connection_type, None,
        "未提供时为 None，由处理函数默认 physical"
    );
    assert!(req.label.is_none());
    assert!(req.source_port_ids.is_none());
    assert!(req.target_port_ids.is_none());
}

#[test]
fn 连线请求_逻辑连线全字段反序列化() {
    let req: TopologyConnectionRequest = serde_json::from_str(
        r#"{"connection_type": "logical",
                "source_device_id": "00000000-0000-0000-0000-000000000001",
                "target_device_id": "00000000-0000-0000-0000-000000000002",
                "label": "聚合链路",
                "source_port_ids": ["00000000-0000-0000-0000-00000000000a"],
                "target_port_ids": ["00000000-0000-0000-0000-00000000000b"]}"#,
    )
    .unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(req.connection_type.as_deref(), Some("logical"));
    assert_eq!(req.label.as_deref(), Some("聚合链路"));
    assert_eq!(req.source_port_ids.as_deref(), Some(&[uuid(0xa)][..]));
    assert_eq!(req.target_port_ids.as_deref(), Some(&[uuid(0xb)][..]));
}

/// 派生连线视图的序列化：合成 id、hops/cables/members 空数组也应出现
#[test]
fn 连线视图序列化_包含全部键() {
    let view = TopologyConnectionView {
        id: "cable:abc".to_string(),
        connection_type: "physical".to_string(),
        derived: true,
        source_device_id: uuid(1),
        target_device_id: uuid(2),
        source_device_name: Some("sw1".to_string()),
        target_device_name: Some("sw2".to_string()),
        source_port_id: Some(uuid(3)),
        target_port_id: Some(uuid(4)),
        source_port_label: Some("G1".to_string()),
        target_port_label: Some("G2".to_string()),
        label: None,
        auto_discovered: true,
        hops: vec![TopologyHop {
            node_type: "net_outlet".to_string(),
            node_id: uuid(5),
            node_label: Some("A1".to_string()),
        }],
        cables: vec![TopologyCableSegment {
            cable_id: uuid(6),
            cable_label: Some("C1".to_string()),
        }],
        source_members: Vec::new(),
        target_members: Vec::new(),
    };
    let json = serde_json::to_string(&view).unwrap_or_else(|e| panic!("序列化失败: {e}"));
    for key in [
        "\"id\":\"cable:abc\"",
        "\"connection_type\":\"physical\"",
        "\"derived\":true",
        "\"auto_discovered\":true",
        "\"hops\":[",
        "\"cables\":[",
        "\"source_members\":[]",
        "\"target_members\":[]",
        "\"node_type\":\"net_outlet\"",
    ] {
        assert!(json.contains(key), "应包含 {key}，实际: {json}");
    }
    // 往返保持字段
    let back: TopologyConnectionView =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(back.id, "cable:abc");
    assert!(back.derived);
    assert_eq!(back.hops.len(), 1);
    assert_eq!(back.hops[0].node_type, "net_outlet");
    assert_eq!(back.cables.len(), 1);
    assert_eq!(back.cables[0].cable_label.as_deref(), Some("C1"));
}

#[test]
fn 连线视图_成员端口序列化() {
    let view = TopologyConnectionView {
        id: "00000000-0000-0000-0000-00000000000f".to_string(),
        connection_type: "logical".to_string(),
        derived: false,
        source_device_id: uuid(1),
        target_device_id: uuid(2),
        source_device_name: None,
        target_device_name: None,
        source_port_id: None,
        target_port_id: None,
        source_port_label: None,
        target_port_label: None,
        label: None,
        auto_discovered: false,
        hops: Vec::new(),
        cables: Vec::new(),
        source_members: vec![TopologyMemberPort {
            port_id: uuid(0xa),
            port_number: Some("G1".to_string()),
        }],
        target_members: vec![TopologyMemberPort {
            port_id: uuid(0xb),
            port_number: None,
        }],
    };
    let json = serde_json::to_string(&view).unwrap_or_else(|e| panic!("序列化失败: {e}"));
    assert!(json.contains(r#""port_number":"G1""#), "序列化输出: {json}");
    assert!(
        json.contains(r#""port_number":null"#),
        "None 端口号序列化为 null: {json}"
    );
    let back: TopologyConnectionView =
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("反序列化失败: {e}"));
    assert_eq!(back.source_members.len(), 1);
    assert_eq!(back.source_members[0].port_id, uuid(0xa));
    assert_eq!(back.target_members[0].port_number, None);
}

#[test]
fn 自动发现结果_序列化() {
    let result = AutoDiscoverResult {
        added_nodes: 3,
        discovered_connections: 5,
    };
    let json = serde_json::to_string(&result).unwrap_or_else(|e| panic!("序列化失败: {e}"));
    assert_eq!(json, r#"{"added_nodes":3,"discovered_connections":5}"#);
}

#[test]
fn 拓扑节点带设备信息_可选字段序列化为null() {
    let node = TopologyNodeWithDevice {
        id: uuid(1),
        device_id: uuid(2),
        x: 0,
        y: 0,
        width: 200,
        height: 100,
        device_name: Some("core-sw".to_string()),
        device_type: None,
        brand: None,
        model: None,
        seller: None,
        snmp_version: None,
        snmp_port: None,
        workstation_name: None,
        room_id: uuid(3),
        room_name: "机房".to_string(),
        org_id: uuid(4),
        org_name: "总部".to_string(),
        cabinet_id: None,
        cabinet_name: None,
        ip_address: None,
    };
    let json = serde_json::to_string(&node).unwrap_or_else(|e| panic!("序列化失败: {e}"));
    assert!(
        json.contains(r#""device_name":"core-sw""#),
        "序列化输出: {json}"
    );
    assert!(json.contains(r#""device_type":null"#), "序列化输出: {json}");
    assert!(json.contains(r#""ip_address":null"#), "序列化输出: {json}");
}
