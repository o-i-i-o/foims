//! LLDP 邻居纯采集（LLDP-MIB loc/man 表 walk 与字段格式化）。
//!
//! 采集返回结构化邻居，落库 SQL 与 handler 留在资源域调用方。

use std::collections::HashMap;

use async_snmp::{Client, VarBind, oid};
use tracing::debug;

use crate::collect::walk::{WalkError, walk_varbinds};
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// 收齐单表全部变量：GETBULK 失败降级 GETNEXT 与总预算约束的统一口径见
/// [`crate::collect::walk`]，此处仅归一错误类型。
async fn collect_varbinds(
    client: &Client,
    target: &async_snmp::Oid,
) -> Result<Vec<VarBind>, SnmpError> {
    walk_varbinds(client, target)
        .await
        .map_err(WalkError::into_snmp_error)
}

/// 对收齐的表变量逐条执行 `process`。
fn for_each(varbinds: &[VarBind], mut process: impl FnMut(&VarBind)) {
    for vb in varbinds {
        process(vb);
    }
}

/// 采集 LLDP 邻居：逐表 walk ifName、lldpLocPort 与 lldpRemTable，按
/// (本地端口, 邻居索引) 组装列值；系统名与 chassis ID 均缺失的行不上报。
///
/// 任一表 walk 出错即整体失败；表内缺列只作字段缺失或端口名回退处理。
pub async fn get_lldp_neighbors_via_snmp(
    params: &SnmpParams,
) -> Result<Vec<foims_models::LldpNeighbor>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    debug!("开始获取LLDP邻居信息");

    // 五张表互不依赖，同会话并发收齐；处理仍按依赖顺序执行
    let if_descr_oid = crate::core::oids::if_descr();
    let loc_sub_oid = oid!(1, 0, 8802, 1, 1, 2, 1, 3, 7, 1, 2);
    let loc_id_oid = oid!(1, 0, 8802, 1, 1, 2, 1, 3, 7, 1, 3);
    let loc_desc_oid = oid!(1, 0, 8802, 1, 1, 2, 1, 3, 7, 1, 4);
    let rem_table_oid = oid!(1, 0, 8802, 1, 1, 2, 1, 4, 1, 1);
    let man_addr_oid = crate::core::oids::lldp_rem_man_addr();
    let (if_name_vbs, loc_sub_vbs, loc_id_vbs, loc_desc_vbs, rem_vbs, man_addr_vbs) = tokio::join!(
        collect_varbinds(&client, &if_descr_oid),
        collect_varbinds(&client, &loc_sub_oid),
        collect_varbinds(&client, &loc_id_oid),
        collect_varbinds(&client, &loc_desc_oid),
        collect_varbinds(&client, &rem_table_oid),
        collect_varbinds(&client, &man_addr_oid),
    );
    let if_name_vbs = if_name_vbs?;
    let loc_sub_vbs = loc_sub_vbs?;
    let loc_id_vbs = loc_id_vbs?;
    let loc_desc_vbs = loc_desc_vbs?;
    let rem_vbs = rem_vbs?;
    let man_addr_vbs = man_addr_vbs?;

    let mut if_name_map: HashMap<String, String> = HashMap::new();

    for_each(&if_name_vbs, |vb| {
        let oid_parts = vb.oid.arcs();
        if oid_parts.len() >= 11 {
            let if_index = oid_parts[10].to_string();
            let name = clean_snmp_text(vb.value.as_str()).or_else(|| {
                vb.value
                    .as_bytes()
                    .and_then(|b| clean_snmp_text(Some(&String::from_utf8_lossy(b))))
            });
            if let Some(name) = name {
                if_name_map.insert(if_index, name);
            }
        }
    });

    let mut loc_port_subtype_map: HashMap<String, u8> = HashMap::new();

    for_each(&loc_sub_vbs, |vb| {
        let oid_parts = vb.oid.arcs();
        if oid_parts.len() >= 12 {
            let port_num = oid_parts[11].to_string();
            // lldpLocPortIdSubtype 是整型列，非整型即视为缺失
            let subtype = vb.value.as_u32().map_or(0, |s| s as u8);
            loc_port_subtype_map.insert(port_num, subtype);
        }
    });

    let mut port_id_map: HashMap<String, String> = HashMap::new();

    for_each(&loc_id_vbs, |vb| {
        let oid_parts = vb.oid.arcs();
        if oid_parts.len() >= 12 {
            let port_num = oid_parts[11].to_string();
            if let Some(port_id) = vb.value.as_bytes() {
                let subtype = loc_port_subtype_map.get(&port_num).copied().unwrap_or(0);
                let port_id_str = format_port_id(port_id, subtype);
                port_id_map.insert(port_num, port_id_str);
            }
        }
    });

    let mut port_desc_map: HashMap<String, String> = HashMap::new();

    for_each(&loc_desc_vbs, |vb| {
        let oid_parts = vb.oid.arcs();
        if oid_parts.len() >= 12 {
            let port_num = oid_parts[11].to_string();
            if let Some(port_desc) = vb.value.as_str() {
                let desc = port_desc.trim();
                if !desc.is_empty() && desc != "NULL" {
                    port_desc_map.insert(port_num, desc.to_string());
                }
            } else if let Some(port_desc) = vb.value.as_bytes() {
                let desc = String::from_utf8_lossy(port_desc).trim().to_string();
                if !desc.is_empty() && desc != "NULL" {
                    port_desc_map.insert(port_num, desc);
                }
            }
        }
    });

    let mut neighbor_data: HashMap<(String, String), foims_models::LldpNeighbor> = HashMap::new();
    let mut chassis_subtype_map: HashMap<(String, String), u8> = HashMap::new();
    let mut port_subtype_map: HashMap<(String, String), u8> = HashMap::new();

    // E8：管理地址（lldpRemManAddrTable）。地址是索引的一部分：
    // TimeMark.LocalPortNum.RemIndex.ManAddrSubtype.ManAddr，其中 ManAddr
    // 的 OID 编码为「地址长度 + 地址字节弧」（Subtype 已单列地址族）。
    // 因此遍历 subtype 列（col 1），从 OID 尾部解析地址，不能读 col 2
    // （lldpRemManAddr 为 not-accessible，多数代理不返回该列）。
    // 按 (本地端口, 邻居索引) 汇总，优先 IPv4（地址族 1），否则取首个条目。
    let mut man_addrs: HashMap<(String, String), Option<String>> = HashMap::new();
    for_each(&man_addr_vbs, |vb| {
        let arcs = vb.oid.arcs();
        // 表基 1.0.8802.1.1.2.1.4.2.1.1 共 11 弧；仅处理 subtype 列，
        // 避免代理同时返回其他列时重复解析。
        if arcs.len() < 12 || arcs[10] != 1 {
            return;
        }
        let Some(family) = vb.value.as_u32() else {
            return;
        };
        let Some((local_port, rem_index, addr)) = parse_man_addr_index(arcs, family) else {
            return;
        };
        let key = (local_port.to_string(), rem_index.to_string());
        let entry = man_addrs.entry(key).or_insert(None);
        match entry {
            Some(cur) if family != 1 => {}
            _ => *entry = Some(addr),
        }
    });

    for_each(&rem_vbs, |vb| {
        let oid_parts = vb.oid.arcs();
        // 索引按 INDEX 子句顺序：timeMark? . localPortNum . remIndex。
        // 部分设备省略 lldpRemTimeMark，此时实例为 13 弧（无 TimeMark），
        // 有 TimeMark 为 14 弧；两种形态分别取 local/rem 位置。
        let (local_pos, rem_pos) = match oid_parts.len() {
            14.. => (12, 13),
            13 => (11, 12),
            _ => return,
        };
        {
            let field_type = oid_parts[10];
            let local_port_num = oid_parts[local_pos].to_string();
            let rem_index = oid_parts[rem_pos].to_string();
            let key = (local_port_num.clone(), rem_index.clone());

            let entry = neighbor_data.entry(key.clone()).or_insert_with(|| {
                let local_port = get_local_port_name(
                    &local_port_num,
                    &if_name_map,
                    &port_id_map,
                    &port_desc_map,
                );
                foims_models::LldpNeighbor {
                    local_port,
                    // lldpRemIndex 超出 i32 的实例按 0 兜底入库（同端口邻居
                    // 数远达不到该量级，仅防溢出）
                    rem_index: rem_index.parse().unwrap_or(0),
                    neighbor_chassis_id: None,
                    neighbor_port_id: None,
                    neighbor_port_desc: None,
                    neighbor_sys_name: None,
                    neighbor_sys_desc: None,
                    neighbor_mgmt_address: None,
                }
            });

            match field_type {
                4 => {
                    if let Some(subtype) = vb.value.as_u32() {
                        chassis_subtype_map.insert(key, subtype as u8);
                    } else if let Some(bytes) = vb.value.as_bytes()
                        && !bytes.is_empty()
                    {
                        chassis_subtype_map.insert(key, bytes[0]);
                    }
                }
                5 => {
                    if let Some(chassis_id) = vb.value.as_bytes() {
                        let subtype = chassis_subtype_map.get(&key).copied().unwrap_or(0);
                        let chassis_id_str = format_chassis_id(chassis_id, subtype);
                        entry.neighbor_chassis_id = Some(chassis_id_str);
                    }
                }
                6 => {
                    if let Some(subtype) = vb.value.as_u32() {
                        port_subtype_map.insert(key, subtype as u8);
                    } else if let Some(bytes) = vb.value.as_bytes()
                        && !bytes.is_empty()
                    {
                        port_subtype_map.insert(key, bytes[0]);
                    }
                }
                7 => {
                    if let Some(port_id) = vb.value.as_bytes() {
                        let subtype = port_subtype_map.get(&key).copied().unwrap_or(1);
                        let port_id_str = format_port_id(port_id, subtype);
                        // C6：日志只出格式化结果，避免邻居原始字节（含 MAC）落盘
                        debug!(
                            "邻居端口 {:?} subtype={} formatted={}",
                            key, subtype, port_id_str
                        );
                        entry.neighbor_port_id = Some(port_id_str);
                    }
                }
                8 => {
                    if let Some(port_desc) = vb.value.as_str() {
                        let desc = port_desc.trim();
                        if !desc.is_empty() && desc != "NULL" {
                            entry.neighbor_port_desc = Some(desc.to_string());
                        }
                    } else if let Some(port_desc) = vb.value.as_bytes() {
                        let desc = String::from_utf8_lossy(port_desc).trim().to_string();
                        if !desc.is_empty() && desc != "NULL" {
                            entry.neighbor_port_desc = Some(desc);
                        }
                    }
                }
                9 => {
                    let sys_name = clean_snmp_text(vb.value.as_str()).or_else(|| {
                        vb.value
                            .as_bytes()
                            .and_then(|b| clean_snmp_text(Some(&String::from_utf8_lossy(b))))
                    });
                    if sys_name.is_some() {
                        entry.neighbor_sys_name = sys_name;
                    }
                }
                10 => {
                    let sys_desc = clean_snmp_text(vb.value.as_str()).or_else(|| {
                        vb.value
                            .as_bytes()
                            .and_then(|b| clean_snmp_text(Some(&String::from_utf8_lossy(b))))
                    });
                    if sys_desc.is_some() {
                        entry.neighbor_sys_desc = sys_desc;
                    }
                }
                _ => {}
            }
        }
    });

    let neighbors: Vec<foims_models::LldpNeighbor> = neighbor_data
        .into_iter()
        .map(|(key, mut n)| {
            // E8：管理地址按 (本地端口号, 邻居索引) 键回填（与 rem 表实例
            // 键同源，man_addr 表索引同为 lldpRemLocalPortNum/lldpRemIndex）
            if let Some(addr) = man_addrs.get(&key) {
                n.neighbor_mgmt_address = addr.clone();
            }
            n
        })
        .filter(|n| n.neighbor_sys_name.is_some() || n.neighbor_chassis_id.is_some())
        .collect();

    debug!("获取LLDP邻居完成: {} 条记录", neighbors.len());
    Ok(neighbors)
}

/// 本地端口展示名：ifName 优先，否则用端口 ID；ID 是 MAC 时改用端口描述
/// （MAC 对运维定位无辨识价值），端口 ID 缺失时回退端口号本身。
fn get_local_port_name(
    local_port_num: &str,
    if_name_map: &HashMap<String, String>,
    port_id_map: &HashMap<String, String>,
    port_desc_map: &HashMap<String, String>,
) -> String {
    if let Some(name) = if_name_map.get(local_port_num) {
        return name.clone();
    }

    let port_id = port_id_map
        .get(local_port_num)
        .cloned()
        .unwrap_or_else(|| local_port_num.to_string());
    let is_mac = is_mac_address(&port_id);

    if is_mac {
        port_desc_map
            .get(local_port_num)
            .cloned()
            .unwrap_or(port_id)
    } else {
        port_id
    }
}

fn is_mac_address(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 6 {
        return false;
    }
    parts
        .iter()
        .all(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// 按 lldpChassisIdSubtype 渲染机箱 ID（IEEE 802.1AB）：
/// 1 chassisComponent / 2 interfaceAlias / 3 portComponent / 6 interfaceName /
/// 7 local 为文本；4 为 MAC；5 networkAddress 按首字节地址族渲染。
fn format_chassis_id(bytes: &[u8], subtype: u8) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    match subtype {
        1 | 2 | 3 | 6 | 7 => String::from_utf8_lossy(bytes).to_string(),
        4 => format_mac_address(bytes),
        5 => format_network_address(bytes),
        _ => format_fallback_id(bytes),
    }
}

/// 按 lldpPortIdSubtype 渲染端口 ID（IEEE 802.1AB）：
/// 1 interfaceAlias / 2 portComponent / 5 interfaceName / 6 agentCircuitId /
/// 7 local 为文本；3 为 MAC；4 networkAddress 按首字节地址族渲染。
fn format_port_id(bytes: &[u8], subtype: u8) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    match subtype {
        1 | 2 | 5 | 6 | 7 => String::from_utf8_lossy(bytes).to_string(),
        3 => format_mac_address(bytes),
        4 => format_network_address(bytes),
        _ => format_fallback_id(bytes),
    }
}

/// 未知子类型：可打印按文本，否则逐字节 MAC。
fn format_fallback_id(bytes: &[u8]) -> String {
    if is_printable_string(bytes) {
        String::from_utf8_lossy(bytes).to_string()
    } else {
        format_mac_address(bytes)
    }
}

/// 从 lldpRemManAddr 索引解析 `(local_port, rem_index, 地址文本)`。
///
/// 完整实例（含可选 TimeMark）：
/// `base11.[timeMark].localPort.remIndex.family.addrLen.addr...`
/// 其中 `family` 与 `lldpRemManAddrSubtype` 列值一致，`addrLen` 等于后续
/// 地址字节弧数量。TimeMark 是否存在不影响从尾部定位。首版只接受已能
/// 可靠渲染的 IPv4/IPv6，其他地址族不猜测展示格式。
fn parse_man_addr_index(arcs: &[u32], family: u32) -> Option<(u32, u32, String)> {
    let len = match family {
        1 => 4usize,
        2 => 16usize,
        _ => return None,
    };
    let len_pos = arcs.len().checked_sub(1 + len)?;
    // len_pos 前依次为 family/rem/local，且 local 必须位于表基之后
    if len_pos < 14 || arcs[len_pos] != len as u32 || arcs[len_pos - 1] != family {
        return None;
    }
    let local_port = arcs[len_pos - 3];
    let rem_index = arcs[len_pos - 2];
    let mut bytes = Vec::with_capacity(len + 1);
    bytes.push(family as u8);
    for &arc in &arcs[len_pos + 1..] {
        let byte = u8::try_from(arc).ok()?;
        bytes.push(byte);
    }
    let addr = format_network_address(&bytes);
    (!addr.is_empty()).then_some((local_port, rem_index, addr))
}

/// LLDP networkAddress：首字节为 IANA AddressFamilyNumbers（1=IPv4、2=IPv6），
/// 其余为地址本体；未知族按逐字节十六进制回退。
fn format_network_address(bytes: &[u8]) -> String {
    let Some((family, addr)) = bytes.split_first() else {
        return String::new();
    };
    match (family, addr.len()) {
        (1, 4) => format!("{}.{}.{}.{}", addr[0], addr[1], addr[2], addr[3]),
        (2, 16) => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(addr);
            std::net::Ipv6Addr::from(octets).to_string()
        }
        _ => format_mac_address(bytes),
    }
}

fn is_printable_string(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .all(|&b| (0x20..=0x7E).contains(&b) || b == b'\t')
}

fn format_mac_address(bytes: &[u8]) -> String {
    if bytes.len() == 6 {
        format!(
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
        )
    } else {
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_mac_address_判定() {
        assert!(is_mac_address("AA:BB:CC:DD:EE:FF"));
        assert!(is_mac_address("00:11:22:33:44:55"));
        assert!(!is_mac_address("00:11:22:33:44")); // 5 段
        assert!(!is_mac_address("00:11:22:33:44:5G")); // 非十六进制
        assert!(!is_mac_address("not-a-mac"));
        assert!(!is_mac_address(""));
    }

    #[test]
    fn format_mac_address_六字节冒号分隔其余逐字节() {
        assert_eq!(
            format_mac_address(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]),
            "AA:BB:CC:DD:EE:FF"
        );
        assert_eq!(format_mac_address(&[0x01, 0x02]), "01:02");
        assert_eq!(format_mac_address(&[]), "");
    }

    #[test]
    fn is_printable_string_可见字符与制表符() {
        assert!(is_printable_string(b"sw-01 eth0"));
        assert!(is_printable_string(b"a\tb"));
        assert!(!is_printable_string(&[0x00, 0x41])); // 含 NUL
        assert!(!is_printable_string(&[0xFF]));
    }

    #[test]
    fn format_chassis_port_id_按各自子类型分派() {
        // 机箱：3=portComponent 文本、4=MAC、5=networkAddress
        assert_eq!(format_chassis_id(&[], 4), "");
        assert_eq!(format_chassis_id(b"chassis-1", 1), "chassis-1");
        assert_eq!(format_chassis_id(b"Gi0/1", 3), "Gi0/1");
        assert_eq!(
            format_chassis_id(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF], 4),
            "AA:BB:CC:DD:EE:FF"
        );
        assert_eq!(
            format_chassis_id(&[1, 192, 0, 2, 1], 5),
            "192.0.2.1",
            "机箱 networkAddress 应渲染为 IPv4 而非乱码"
        );
        // 端口：3=MAC、4=networkAddress（旧实现把端口 4 当 MAC）
        assert_eq!(
            format_port_id(&[0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F], 3),
            "0A:0B:0C:0D:0E:0F"
        );
        assert_eq!(
            format_port_id(&[1, 10, 0, 0, 1], 4),
            "10.0.0.1",
            "端口 networkAddress 不应渲染成假 MAC"
        );
        // 未知子类型按可打印性回退
        assert_eq!(format_port_id(b"host", 8), "host");
        assert_eq!(format_port_id(&[0x01, 0x02, 0x03], 8), "01:02:03");
    }

    #[test]
    fn format_network_address_ipv6() {
        let mut bytes = vec![2];
        bytes.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
        assert_eq!(format_network_address(&bytes), "::1");
    }

    #[test]
    fn 管理地址_从索引长度与地址弧解析() {
        // 华为实例形态：表基 11 弧 + TimeMark=0 + local=142 + rem=1
        // + family=1 + len=4 + 10.128.8.66
        let mut arcs = vec![1, 0, 8802, 1, 1, 2, 1, 4, 2, 1, 1, 0, 142, 1, 1, 4];
        arcs.extend([10, 128, 8, 66]);
        assert_eq!(
            parse_man_addr_index(&arcs, 1),
            Some((142, 1, "10.128.8.66".to_string()))
        );

        // 无 TimeMark：local/rem 紧接表基，仍可从尾部定位
        let mut no_time = vec![1, 0, 8802, 1, 1, 2, 1, 4, 2, 1, 1, 12, 3, 1, 4];
        no_time.extend([192, 0, 2, 10]);
        assert_eq!(
            parse_man_addr_index(&no_time, 1),
            Some((12, 3, "192.0.2.10".to_string()))
        );

        // IPv6：family=2、len=16
        let ipv6 = std::net::Ipv6Addr::LOCALHOST.octets();
        let mut arcs6 = vec![1, 0, 8802, 1, 1, 2, 1, 4, 2, 1, 1, 0, 5, 7, 2, 16];
        arcs6.extend(ipv6.iter().map(|b| u32::from(*b)));
        assert_eq!(
            parse_man_addr_index(&arcs6, 2),
            Some((5, 7, "::1".to_string()))
        );

        // 长度/族前缀不匹配时拒绝，避免把地址字节误当索引
        arcs[14] = 2;
        assert_eq!(parse_man_addr_index(&arcs, 1), None);
    }

    #[test]
    fn get_local_port_name_优先级回退() {
        let if_name: HashMap<String, String> = [("1".to_string(), "eth0".to_string())]
            .into_iter()
            .collect();
        let port_id: HashMap<String, String> = [("2".to_string(), "AA:BB:CC:DD:EE:FF".to_string())]
            .into_iter()
            .collect();
        let port_desc: HashMap<String, String> =
            [("2".to_string(), "GigabitEthernet2".to_string())]
                .into_iter()
                .collect();
        assert_eq!(
            get_local_port_name("1", &if_name, &port_id, &port_desc),
            "eth0"
        );
        assert_eq!(
            get_local_port_name("2", &if_name, &port_id, &port_desc),
            "GigabitEthernet2"
        );
        let empty: HashMap<String, String> = HashMap::new();
        assert_eq!(get_local_port_name("9", &empty, &empty, &empty), "9");
    }
}
