//! 设备端口表采集（IF-MIB ifTable/ifXTable + BRIDGE/Q-BRIDGE VLAN 判定）。

use std::collections::{HashMap, HashSet};

use async_snmp::Value;
use chrono::{DateTime, Utc};
use tracing::debug;

use foims_models::SnmpPort;

use super::vlan::{VLAN_ID_MAX, VLAN_ID_MIN};
use crate::collect::walk::walk_index_value_map;
use crate::core::{SnmpError, SnmpParams, clean_snmp_text};

/// SNMP Integer/Gauge32 值统一取 i32（其余类型返回 None）
pub(crate) fn value_as_i32(value: Option<&Value>) -> Option<i32> {
    match value {
        Some(Value::Integer(i)) => Some(*i),
        Some(Value::Gauge32(g)) => i32::try_from(*g).ok(),
        _ => None,
    }
}

/// 由 ifAdminStatus/ifOperStatus 推导端口状态。
///
/// 管理态 down 优先（admin-down）；运营态 up(1) → up，其余
///（down/testing/unknown/dormant/notPresent 2..=6）一律视为 down；
/// 数据缺失返回 None（同步时保留原值）。
fn derive_port_status(admin: Option<i32>, oper: Option<i32>) -> Option<String> {
    match admin {
        Some(2) => Some("admin-down".to_string()),
        Some(1) => match oper {
            Some(1) => Some("up".to_string()),
            Some(2..=6) => Some("down".to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// IF-MIB ifPhysAddress → 大写冒号分隔；仅接受 6 字节单播、非全 0/全 F。
fn format_phys_address(value: Option<&Value>) -> Option<String> {
    let bytes = value?.as_bytes()?;
    if bytes.len() != 6 || bytes[0] & 1 != 0 {
        return None;
    }
    if bytes.iter().all(|b| *b == 0) || bytes.iter().all(|b| *b == 0xFF) {
        return None;
    }
    Some(format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    ))
}

/// 由 ifHighSpeed（Mbps）推导速率，0 或缺失时回退
/// ifSpeed（bps，仅实现 MIB-2 的老设备；Gauge32 上限约 4.29G，
/// 更高速率端口以 ifHighSpeed 为准）。
/// 速率归一（0 与 Gauge32 饱和值视为未知）与格式化统一走
/// [`crate::core::speed`]，与实时画像/趋势路径共用同一口径（M3）。
fn derive_port_speed(high: Option<&Value>, speed: Option<&Value>) -> Option<String> {
    if let Some(Value::Gauge32(mbps)) = high
        && *mbps > 0
    {
        return crate::core::speed::format_speed_mbps(u64::from(*mbps));
    }
    if let Some(Value::Gauge32(bps)) = speed {
        return crate::core::speed::normalize_if_speed_bps(u64::from(*bps))
            .and_then(|v| crate::core::speed::format_speed_mbps(v / 1_000_000));
    }
    None
}

/// 解析 PortList 位图（dot1qVlanStaticEgressPorts 值）：
/// 第 p 位（高位在前）代表 dot1dBasePort p，返回置位的桥端口列表。
pub(crate) fn port_list_members(bytes: &[u8]) -> Vec<u32> {
    bytes
        .iter()
        .enumerate()
        .flat_map(|(byte_idx, &b)| {
            (0..8u32)
                .filter(move |&bit| b & (0x80u8 >> bit) != 0)
                .map(move |bit| (byte_idx as u32) * 8 + bit + 1)
        })
        .collect()
}

/// ifLastChange（TimeTicks）换算为绝对时刻（F6，纯函数）。
///
/// ifLastChange 记录端口进入当前运行态时的 sysUpTime 值，故距上次
/// 翻动的稳定时长 = (当前 sysUpTime − ifLastChange) 百分之一秒；
/// 绝对时刻 = 采集时刻 − 稳定时长。回绕（约 497 天）期间
/// last_change > uptime 时无法换算，返回 None（不猜测）。
fn if_last_change_at(
    now: DateTime<Utc>,
    uptime_ticks: Option<u32>,
    last_change_ticks: Option<u32>,
) -> Option<DateTime<Utc>> {
    let uptime = uptime_ticks?;
    let last_change = last_change_ticks?;
    if last_change > uptime {
        return None;
    }
    let stable_secs = i64::from(uptime - last_change) / 100;
    chrono::TimeDelta::try_seconds(stable_secs).and_then(|d| now.checked_sub_signed(d))
}

/// 汇总 VLAN 成员位图：dot1qVlanStaticEgressPorts 按 VLAN 展开位图，
/// 借助 桥端口→ifIndex 映射 聚合出各 ifIndex 所属 VLAN 集合。
fn aggregate_vlan_members(
    egress: HashMap<u32, Value>,
    bp_to_if: &HashMap<u32, u32>,
) -> HashMap<u32, HashSet<i32>> {
    let mut members: HashMap<u32, HashSet<i32>> = HashMap::new();
    for (vlan, value) in egress {
        // dot1qVlanStaticTable 以 dot1qVlanIndex（即 VLAN ID）为实例索引
        if !(VLAN_ID_MIN..=VLAN_ID_MAX).contains(&vlan) {
            continue;
        }
        if let Value::OctetString(bytes) = value {
            for bp in port_list_members(&bytes) {
                if let Some(&if_index) = bp_to_if.get(&bp) {
                    members.entry(if_index).or_default().insert(vlan as i32);
                }
            }
        }
    }
    members
}

/// IF-MIB 基础列的采集结果（ifIndex → 原始 SNMP 值），供端口组装使用。
struct IfMibColumns {
    descr: HashMap<u32, Value>,
    name: HashMap<u32, Value>,
    alias: HashMap<u32, Value>,
    if_type: HashMap<u32, Value>,
    phys: HashMap<u32, Value>,
    admin: HashMap<u32, Value>,
    oper: HashMap<u32, Value>,
    high_speed: HashMap<u32, Value>,
    speed: HashMap<u32, Value>,
    last_change: HashMap<u32, Value>,
}

/// 由 IF-MIB 各列与 VLAN 采集结果组装端口列表（纯函数，便于单测）。
///
/// 端口以各列已观测的 ifIndex **并集**驱动：任一列 walk 失败降级为
/// 空映射时，只损失该列字段，不应抹掉其余列已采集到的端口。
/// 名称归一优先 ifDescr、其次 ifName，均缺失时以 `if{ifIndex}` 占位。
fn assemble_ports(
    columns: IfMibColumns,
    pvid_by_if: &HashMap<u32, i32>,
    vlan_members: &HashMap<u32, HashSet<i32>>,
    uptime_ticks: Option<u32>,
    now: DateTime<Utc>,
) -> Vec<SnmpPort> {
    let IfMibColumns {
        descr,
        name: if_name,
        alias: if_alias,
        if_type,
        phys: if_phys,
        admin: if_admin,
        oper: if_oper,
        high_speed: if_high_speed,
        speed: if_speed,
        last_change: if_last_change,
    } = columns;

    let mut all_indexes: Vec<u32> = descr
        .keys()
        .chain(if_name.keys())
        .chain(if_alias.keys())
        .chain(if_type.keys())
        .chain(if_phys.keys())
        .chain(if_admin.keys())
        .chain(if_oper.keys())
        .chain(if_high_speed.keys())
        .chain(if_speed.keys())
        .chain(if_last_change.keys())
        .chain(pvid_by_if.keys())
        .chain(vlan_members.keys())
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    all_indexes.sort_unstable();

    let mut ports = Vec::with_capacity(all_indexes.len());
    for if_index in all_indexes {
        // 名称归一（B3）：trim/空串/异常字面量均回落为占位名
        let name = descr
            .get(&if_index)
            .and_then(|v| clean_snmp_text(v.as_str()))
            .or_else(|| {
                if_name
                    .get(&if_index)
                    .and_then(|v| clean_snmp_text(v.as_str()))
            })
            .unwrap_or_else(|| format!("if{if_index}"));

        let status = derive_port_status(
            value_as_i32(if_admin.get(&if_index)),
            value_as_i32(if_oper.get(&if_index)),
        );
        let speed = derive_port_speed(if_high_speed.get(&if_index), if_speed.get(&if_index));
        // VLAN 成员数 >1 判 trunk，=1 判 access；无 VLAN 表（非交换设备）保持 None
        let port_type = match vlan_members.get(&if_index).map(HashSet::len) {
            Some(count) if count > 1 => Some("trunk".to_string()),
            Some(1) => Some("access".to_string()),
            _ => None,
        };

        let last_change_at = if_last_change_at(
            now,
            uptime_ticks,
            if_last_change.get(&if_index).and_then(|v| v.as_u32()),
        );

        ports.push(SnmpPort {
            description: Some(name.clone()),
            name,
            if_index: i32::try_from(if_index).ok(),
            if_name: if_name
                .get(&if_index)
                .and_then(|v| clean_snmp_text(v.as_str())),
            if_alias: if_alias
                .get(&if_index)
                .and_then(|v| clean_snmp_text(v.as_str())),
            if_type: value_as_i32(if_type.get(&if_index)),
            if_phys_address: format_phys_address(if_phys.get(&if_index)),
            port_type,
            vlan_id: pvid_by_if.get(&if_index).copied(),
            status,
            speed,
            last_change_at,
        });
    }
    ports
}

/// 采集设备端口表：ifDescr/ifName/ifAlias/ifType/ifPhysAddress/
/// ifAdminStatus/ifOperStatus/ifHighSpeed/ifSpeed 与 BRIDGE/Q-BRIDGE
/// 各列并发 walk 后，以各列已观测的 ifIndex 并集组装端口，
/// 补 VLAN 与端口类型。
///
/// 错误仅来自鉴权构造与会话建立；MIB 缺失的字段一律降级为 NULL
///（walk 失败在 [`walk_index_value_map`] 内降级为空映射，不阻断同步）。
pub async fn get_device_ports_via_snmp(params: &SnmpParams) -> Result<Vec<SnmpPort>, SnmpError> {
    let client = crate::core::open_session(params).await?;

    // IF-MIB 基础表：名称/管理态/运营态/高速率/速率 + BRIDGE/Q-BRIDGE
    // VLAN 判定各列，同会话并发下发（列间互不依赖）
    let if_descr_oid = crate::core::oids::if_descr();
    let if_name_oid = crate::core::oids::if_name();
    let if_alias_oid = crate::core::oids::if_alias();
    let if_type_oid = crate::core::oids::if_type();
    let if_phys_oid = crate::core::oids::if_phys_address();
    let if_admin_oid = crate::core::oids::if_admin_status();
    let if_oper_oid = crate::core::oids::if_oper_status();
    let if_high_speed_oid = crate::core::oids::if_high_speed();
    let if_speed_oid = crate::core::oids::if_speed();
    let if_last_change_oid = crate::core::oids::if_last_change();
    let bp_if_oid = crate::core::oids::dot1d_base_port_if_index();
    let pvid_oid = crate::core::oids::dot1q_pvid();
    let vlan_egress_oid = crate::core::oids::dot1q_vlan_static_egress_ports();
    // 基础 IF-MIB 列并发 walk（名称/别名/类型/MAC/状态/速率/最近变化）
    let (
        if_descr,
        if_name,
        if_alias,
        if_type,
        if_phys,
        if_admin,
        if_oper,
        if_high_speed,
        if_speed,
        if_last_change,
    ) = tokio::join!(
        walk_index_value_map(&client, if_descr_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_name_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_alias_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_type_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_phys_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_admin_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, if_oper_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(
            &client,
            if_high_speed_oid,
            "log.device.snmp.ports_walk_failed"
        ),
        walk_index_value_map(&client, if_speed_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(
            &client,
            if_last_change_oid,
            "log.device.snmp.ports_walk_failed"
        )
    );
    // VLAN 相关列单独并发（依赖桥端口映射，不参与端口基础字段组装）
    let (bp_if_raw, pvid, vlan_egress) = tokio::join!(
        walk_index_value_map(&client, bp_if_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(&client, pvid_oid, "log.device.snmp.ports_walk_failed"),
        walk_index_value_map(
            &client,
            vlan_egress_oid,
            "log.device.snmp.ports_walk_failed"
        )
    );

    // BRIDGE-MIB 桥端口 → ifIndex（VLAN 采集的映射前提，
    // 非交换设备无桥 MIB，相关字段保持 NULL）
    let bp_to_if: HashMap<u32, u32> = bp_if_raw
        .into_iter()
        .filter_map(|(bp, value)| {
            let if_index = value_as_i32(Some(&value))?;
            u32::try_from(if_index).ok().map(|idx| (bp, idx))
        })
        .collect();

    // Q-BRIDGE-MIB dot1qPvid：桥端口 → 接入 VLAN（PVID）
    let mut pvid_by_if: HashMap<u32, i32> = HashMap::new();
    for (bp, value) in pvid {
        if let (Some(&if_index), Some(vlan)) = (bp_to_if.get(&bp), value_as_i32(Some(&value)))
            && (VLAN_ID_MIN as i32..=VLAN_ID_MAX as i32).contains(&vlan)
        {
            pvid_by_if.insert(if_index, vlan);
        }
    }

    let vlan_members = aggregate_vlan_members(vlan_egress, &bp_to_if);

    // sysUpTime：ifLastChange 是「进入当前运行态时的 sysUpTime 值」，
    // 稳定时长换算必须用同一时钟（hrSystemUptime 口径不同，不可混用）
    let uptime_ticks = match client.get(&crate::core::oids::sys_uptime()).await {
        Ok(v) => v
            .varbinds
            .first()
            .filter(|vb| !vb.value.is_exception())
            .and_then(|vb| vb.value.as_u32()),
        _ => None,
    };

    let columns = IfMibColumns {
        descr: if_descr,
        name: if_name,
        alias: if_alias,
        if_type,
        phys: if_phys,
        admin: if_admin,
        oper: if_oper,
        high_speed: if_high_speed,
        speed: if_speed,
        last_change: if_last_change,
    };
    let ports = assemble_ports(
        columns,
        &pvid_by_if,
        &vlan_members,
        uptime_ticks,
        Utc::now(),
    );

    debug!("获取接口列表完成: {} 条记录", ports.len());
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_port_status_管理态优先运营态次之() {
        assert_eq!(
            derive_port_status(Some(2), Some(1)).as_deref(),
            Some("admin-down")
        );
        assert_eq!(derive_port_status(Some(1), Some(1)).as_deref(), Some("up"));
        assert_eq!(
            derive_port_status(Some(1), Some(2)).as_deref(),
            Some("down")
        );
        assert_eq!(
            derive_port_status(Some(1), Some(6)).as_deref(),
            Some("down")
        );
        assert_eq!(derive_port_status(Some(1), None), None);
        assert_eq!(derive_port_status(None, Some(1)), None);
    }

    #[test]
    fn derive_port_speed_优先高速表回退速率表() {
        assert_eq!(
            derive_port_speed(Some(&Value::Gauge32(10000)), None).as_deref(),
            Some("10Gbps")
        );
        // ifHighSpeed=0 视为缺失，回退 ifSpeed（bps）
        assert_eq!(
            derive_port_speed(
                Some(&Value::Gauge32(0)),
                Some(&Value::Gauge32(1_000_000_000))
            )
            .as_deref(),
            Some("1Gbps")
        );
        // M3 回归：ifSpeed Gauge32 饱和值视为未知（ifHighSpeed 缺失时不再
        // 产出误导性的 "4294Mbps"）
        assert_eq!(
            derive_port_speed(None, Some(&Value::Gauge32(u32::MAX))),
            None
        );
        assert_eq!(derive_port_speed(None, None), None);
    }

    #[test]
    fn port_list_members_解析高位在前位图() {
        // 0b1000_0000 → 第 1 位（dot1dBasePort 1）；0b0000_0001 → 第 8 位
        assert_eq!(port_list_members(&[0x80]), vec![1]);
        assert_eq!(port_list_members(&[0x01]), vec![8]);
        assert_eq!(port_list_members(&[0x00]), Vec::<u32>::new());
        // 两字节：第1字节 bit0=port1，第2字节 bit7=port16
        assert_eq!(port_list_members(&[0x80, 0x01]), vec![1, 16]);
    }

    #[test]
    fn if_last_change_at_稳定时长换算与回绕防护() {
        let now = Utc::now();
        // uptime=100s（10000 ticks）、变更发生在 60s 前 → last_change_at = now-60s
        let at = if_last_change_at(now, Some(10_000), Some(4_000));
        let expect = chrono::TimeDelta::try_seconds(60)
            .and_then(|d| now.checked_sub_signed(d))
            .unwrap();
        assert_eq!(at, Some(expect));
        // 任一刻缺失 → None（同步时保留原值）
        assert_eq!(if_last_change_at(now, None, Some(4_000)), None);
        assert_eq!(if_last_change_at(now, Some(10_000), None), None);
        // 回绕：last_change > uptime（约 497 天窗口内）无法换算 → None
        assert_eq!(if_last_change_at(now, Some(100), Some(4_000)), None);
    }

    /// 构造 OctetString 列值
    fn octet(s: &str) -> Value {
        Value::OctetString(s.as_bytes().to_vec().into())
    }

    #[test]
    fn assemble_ports_descr为空时由其余列并集驱动() {
        // descr walk 失败（空映射）不应抹掉 ifName/状态列已采集到的端口
        let columns = IfMibColumns {
            descr: HashMap::new(),
            name: HashMap::from([(1, octet("Gi1/0/1")), (2, octet("Gi1/0/2"))]),
            alias: HashMap::new(),
            if_type: HashMap::new(),
            phys: HashMap::new(),
            admin: HashMap::from([(1, Value::Integer(1)), (3, Value::Integer(1))]),
            oper: HashMap::from([(1, Value::Integer(1)), (3, Value::Integer(2))]),
            high_speed: HashMap::new(),
            speed: HashMap::new(),
            last_change: HashMap::from([
                (1, Value::TimeTicks(4_000)),
                (2, Value::TimeTicks(9_999)),
            ]),
        };
        let now = Utc::now();
        // sysUpTime=100s：端口1 稳定 60s、端口2 last_change=uptime（刚翻动）
        let ports = assemble_ports(columns, &HashMap::new(), &HashMap::new(), Some(10_000), now);

        assert_eq!(ports.len(), 3);
        // 名称回落 ifName；名称列同时填充 if_name 字段
        assert_eq!(ports[0].name, "Gi1/0/1");
        assert_eq!(ports[0].description.as_deref(), Some("Gi1/0/1"));
        assert_eq!(ports[0].if_name.as_deref(), Some("Gi1/0/1"));
        assert_eq!(ports[0].status.as_deref(), Some("up"));
        // F6：ifLastChange=40s 前的变更 → 绝对时刻 = now-60s；端口3 无
        // last_change 列 → None
        let expect0 = chrono::TimeDelta::try_seconds(60)
            .and_then(|d| now.checked_sub_signed(d))
            .unwrap();
        assert_eq!(ports[0].last_change_at, Some(expect0));
        // 端口2：last_change=9999 ticks，差 1 tick 按整秒截断为 0s → now；
        // 有 ifName 但无状态列：端口保留、状态为 None（同步时保留原值）
        assert_eq!(ports[1].last_change_at, Some(now));
        assert_eq!(ports[1].status, None);
        // 仅 oper 存在的端口也参与组装，名称占位为 if{ifIndex}；
        // 无 last_change 列 → None
        assert_eq!(ports[2].name, "if3");
        assert_eq!(ports[2].status.as_deref(), Some("down"));
        assert_eq!(ports[2].last_change_at, None);
    }
}
