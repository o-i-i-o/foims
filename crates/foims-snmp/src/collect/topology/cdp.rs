//! CISCO-CDP-MIB 邻居采集（cdpCacheTable 1.3.6.1.4.1.9.9.23.1.2.1.1）与
//! 邻居增删事件比对。
//!
//! 非 Cisco 设备不实现 CDP：walk 以 EndOfMibView 正常终止并返回空表，
//! 采集照常成功；真正失败（超时/协议错误）向上冒泡，调用方不得拿不完整
//! 结果与旧邻居做差，否则会误报大量 `cdp_neighbor_removed`。

use std::collections::{HashMap, HashSet};

use async_snmp::{Client, Value};
use tracing::debug;

use foims_models::{CdpRecord, DeviceCdp, SNMP_EVENT_CDP_ADDED, SNMP_EVENT_CDP_REMOVED};

use super::ports::value_as_i32;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text, is_exception_literal};
use crate::events::ObsEvent;

/// cdpCacheTable 表基（entry 前 12 弧），列号另拼。
const CDP_CACHE_TABLE: [u32; 12] = [1, 3, 6, 1, 4, 1, 9, 9, 23, 1, 2, 1];

/// walk cdpCacheTable 单列，返回 `(本地 ifIndex, 缓存条目) → 值` 映射。
/// 失败向上冒泡（空表是正常结果，失败不是）。
async fn walk_cdp_column(
    client: &Client,
    col: u32,
) -> Result<HashMap<(u32, u32), Value>, SnmpError> {
    // C2：越界列号显式拒绝，禁止兜底分支静默 walk 错列
    if !matches!(col, 3 | 4 | 6 | 7 | 8 | 11) {
        tracing::debug!("未知 CDP 列号 {col}，跳过");
        return Ok(HashMap::new());
    }
    let base = crate::core::oids::column_oid(&CDP_CACHE_TABLE, 1, col);
    let varbinds = crate::collect::walk::walk_varbinds(client, &base)
        .await
        .map_err(crate::collect::walk::WalkError::into_snmp_error)?;
    let mut map = HashMap::new();
    for vb in varbinds {
        if let [.., a, b] = vb.oid.arcs() {
            map.insert((*a, *b), vb.value);
        }
    }
    Ok(map)
}

/// 值列取字符串：优先 as_str，回退字节按 UTF-8 lossy 转码，去内嵌 NUL 与
/// 两端空白；空串与异常字面量按缺失处理返回 None（B3）。
fn column_str(map: &HashMap<(u32, u32), Value>, key: &(u32, u32)) -> Option<String> {
    let v = map.get(key)?;
    let s = v
        .as_str()
        .map(str::to_string)
        .or_else(|| v.as_bytes().map(|b| String::from_utf8_lossy(b).to_string()))?;
    let t = s.trim_matches('\0').trim();
    if t.is_empty() || is_exception_literal(t) {
        None
    } else {
        Some(t.to_string())
    }
}

/// CDP 邻居地址：cdpCacheAddress 为二进制，首字节可能是协议类型；
/// 按 cdpCacheAddressType(ip=1) 解出点分 IPv4，非 IP 协议按十六进制渲染，
/// 避免 UTF-8 lossy 把二进制地址转成乱码。
fn cdp_address(
    map: &HashMap<(u32, u32), Value>,
    types: &HashMap<(u32, u32), Value>,
    key: &(u32, u32),
) -> Option<String> {
    let bytes = map.get(key)?.as_bytes()?;
    if bytes.is_empty() {
        return None;
    }
    let is_ip = types.get(key).and_then(Value::as_i32) == Some(1);
    if is_ip {
        // 部分实现前置 1 字节协议号（1=IPv4），其余为 4 字节地址
        let addr = match bytes {
            [1, a, b, c, d] => [*a, *b, *c, *d],
            [a, b, c, d] => [*a, *b, *c, *d],
            _ => return Some(hex_bytes(bytes)),
        };
        return Some(format!("{}.{}.{}.{}", addr[0], addr[1], addr[2], addr[3]));
    }
    Some(hex_bytes(bytes))
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// 采集 CDP 邻居：ifDescr 与 cdpCacheTable 列 4/6/7/8（邻居地址/设备 ID/
/// 端口/平台）与列 11（Native VLAN，E9）逐列 walk 后按 (ifIndex, 缓存条目)
/// 组装。
///
/// 错误来自鉴权构造、会话建立或任一 cdpCacheTable 列 walk 失败；设备
/// 不支持 CDP 时 walk 正常结束为空表（Ok + 空结果）。
pub async fn get_cdp_neighbors_via_snmp(params: &SnmpParams) -> Result<Vec<CdpRecord>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    // 本地端口名 + 五列互不依赖：并发下发
    let (if_descr, address_type, address, device_id, device_port, platform, native_vlan) = tokio::join!(
        crate::collect::walk::walk_index_value_map(
            &client,
            crate::core::oids::if_descr(),
            "log.device.snmp.cdp_walk_failed",
        ),
        walk_cdp_column(&client, 3),
        walk_cdp_column(&client, 4),
        walk_cdp_column(&client, 6),
        walk_cdp_column(&client, 7),
        walk_cdp_column(&client, 8),
        walk_cdp_column(&client, 11),
    );
    let address_type = address_type?;
    let address = address?;
    let device_id = device_id?;
    let device_port = device_port?;
    let platform = platform?;
    let native_vlan = native_vlan?;

    let mut neighbors = Vec::new();
    // C1：四列索引取并集驱动并排序，保证输出确定、不因 walk 到达顺序漏行
    let mut keys: Vec<(u32, u32)> = device_id
        .keys()
        .chain(address.keys())
        .chain(device_port.keys())
        .chain(platform.keys())
        .copied()
        .collect();
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        // 设备 ID 是自然键的一部分，缺失则无法判定增删
        let key = &key;
        let Some(neighbor_device_id) = column_str(&device_id, key) else {
            continue;
        };
        let if_index = key.0;
        let local_port = clean_snmp_text(if_descr.get(&if_index).and_then(|v| v.as_str()))
            .unwrap_or_else(|| if_index.to_string());
        neighbors.push(CdpRecord {
            local_port,
            neighbor_device_id: Some(neighbor_device_id),
            neighbor_port: column_str(&device_port, key),
            neighbor_address: cdp_address(&address, &address_type, key),
            neighbor_platform: column_str(&platform, key),
            native_vlan: native_vlan.get(key).and_then(|v| value_as_i32(Some(v))),
        });
    }

    debug!("获取 CDP 邻居完成: {} 条记录", neighbors.len());
    Ok(neighbors)
}

/// 比对新旧 CDP 邻居，产出新增/消失事件（纯函数）。
///
/// - `prev`：设备现有 device_cdps 行；`cur`：本轮 SNMP 采集记录；
/// - 自然键 `(local_port, neighbor_device_id)`：新增落 `cdp_neighbor_added`、
///   消失落 `cdp_neighbor_removed`，均为 info（控噪，不发通知）；
/// - 首轮基线（prev 空）逐条落 added，与邻居表基线口径一致。
#[must_use]
pub fn diff_cdp_neighbors(prev: &[DeviceCdp], cur: &[CdpRecord]) -> Vec<ObsEvent> {
    let key_of = |port: &str, dev: Option<&str>| (port.to_string(), dev.unwrap_or("").to_string());

    let prev_keys: HashSet<(String, String)> = prev
        .iter()
        .map(|r| key_of(&r.local_port, r.neighbor_device_id.as_deref()))
        .collect();
    let cur_keys: HashSet<(String, String)> = cur
        .iter()
        .filter_map(|r| {
            r.neighbor_device_id
                .as_deref()
                .map(|d| key_of(&r.local_port, Some(d)))
        })
        .collect();

    let mut events = Vec::new();
    for r in cur {
        let Some(dev) = r.neighbor_device_id.as_deref() else {
            continue;
        };
        if !prev_keys.contains(&(r.local_port.to_string(), dev.to_string())) {
            events.push(ObsEvent::new(
                SNMP_EVENT_CDP_ADDED,
                Some(r.local_port.clone()),
                foims_models::SNMP_SEVERITY_INFO,
                serde_json::json!({ "neighbor": dev, "address": r.neighbor_address }),
            ));
        }
    }
    for r in prev {
        let Some(dev) = r.neighbor_device_id.as_deref() else {
            continue;
        };
        if !cur_keys.contains(&(r.local_port.to_string(), dev.to_string())) {
            events.push(ObsEvent::new(
                SNMP_EVENT_CDP_REMOVED,
                Some(r.local_port.clone()),
                foims_models::SNMP_SEVERITY_INFO,
                serde_json::json!({ "neighbor": dev }),
            ));
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn cur(port: &str, dev: &str) -> CdpRecord {
        CdpRecord {
            local_port: port.to_string(),
            neighbor_device_id: Some(dev.to_string()),
            neighbor_port: None,
            neighbor_address: Some("10.0.0.1".to_string()),
            neighbor_platform: None,
            native_vlan: None,
        }
    }

    fn prev(port: &str, dev: &str) -> DeviceCdp {
        DeviceCdp {
            id: Uuid::new_v4(),
            device_id: Uuid::new_v4(),
            local_port: port.to_string(),
            neighbor_device_id: Some(dev.to_string()),
            neighbor_port: None,
            neighbor_address: None,
            neighbor_platform: None,
            native_vlan: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn cdp_address_按类型解析二进制地址() {
        let key = (1u32, 2u32);
        let mut addr = HashMap::new();
        addr.insert(key, Value::OctetString(vec![10, 0, 0, 1].into()));
        let mut types = HashMap::new();
        types.insert(key, Value::Integer(1));
        assert_eq!(
            cdp_address(&addr, &types, &key).as_deref(),
            Some("10.0.0.1")
        );

        // 前置 1 字节协议号
        addr.insert(key, Value::OctetString(vec![1, 192, 168, 1, 1].into()));
        assert_eq!(
            cdp_address(&addr, &types, &key).as_deref(),
            Some("192.168.1.1")
        );

        // 非 IP 协议按十六进制，不做 UTF-8 lossy
        types.insert(key, Value::Integer(3));
        addr.insert(key, Value::OctetString(vec![0x00, 0x1A, 0x2B].into()));
        assert_eq!(
            cdp_address(&addr, &types, &key).as_deref(),
            Some("00:1A:2B")
        );
    }

    #[test]
    fn baseline_records_all_added() {
        let events = diff_cdp_neighbors(&[], &[cur("Gi0/1", "SW-A"), cur("Gi0/2", "SW-B")]);
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.event_type == SNMP_EVENT_CDP_ADDED));
        assert!(events.iter().all(|e| e.severity == "info"));
    }

    #[test]
    fn added_and_removed_detected() {
        let prev_rows = vec![prev("Gi0/1", "SW-A"), prev("Gi0/2", "SW-B")];
        let cur_rows = vec![cur("Gi0/1", "SW-A"), cur("Gi0/3", "SW-C")];
        let events = diff_cdp_neighbors(&prev_rows, &cur_rows);
        let added: Vec<&str> = events
            .iter()
            .filter(|e| e.event_type == SNMP_EVENT_CDP_ADDED)
            .map(|e| e.interface.as_deref().unwrap_or(""))
            .collect();
        let removed: Vec<&str> = events
            .iter()
            .filter(|e| e.event_type == SNMP_EVENT_CDP_REMOVED)
            .map(|e| e.interface.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(added, vec!["Gi0/3"], "仅新端口邻居算新增");
        assert_eq!(removed, vec!["Gi0/2"], "消失的邻居算移除");
    }

    #[test]
    fn unchanged_yields_no_events() {
        let prev_rows = vec![prev("Gi0/1", "SW-A")];
        let cur_rows = vec![cur("Gi0/1", "SW-A")];
        assert!(diff_cdp_neighbors(&prev_rows, &cur_rows).is_empty());
    }
}
