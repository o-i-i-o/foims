//! 公共 MIB OID 常量（IF-MIB / SNMPv2-MIB / BRIDGE-MIB / ENTITY-MIB）。
//!
//! 统一「函数返回 [`Oid`] + `oid!` 宏」风格，避免同一列在多个模块内联
//! 重复（审计二轮 D-1~D-5）。厂商 profile 声明的资源组 OID 仍由注册表
//! 承载，本模块只收跨模块共享的公共表列与标量。

use async_snmp::{Oid, oid};

// ── SNMPv2-MIB system 组（标量含 .0 实例）──

pub fn sys_descr() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 1, 1, 0)
}

pub fn sys_object_id() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 1, 2, 0)
}

pub fn sys_name() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 1, 5, 0)
}

pub fn sys_uptime() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 1, 3, 0)
}

/// HOST-RESOURCES-MIB hrSystemUptime
pub fn hr_system_uptime() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 25, 1, 1, 0)
}

/// HOST-RESOURCES-MIB hrSystemDate（设备本地时间，8/11 字节八位串）
pub fn hr_system_date() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 25, 1, 2, 0)
}

// ── IF-MIB ifTable / ifXTable 列（表列，实例尾弧为 ifIndex）──

pub fn if_descr() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 2)
}

pub fn if_type() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 3)
}

pub fn if_speed() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 5)
}

pub fn if_admin_status() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 7)
}

pub fn if_oper_status() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 8)
}

/// ifTable ifLastChange（TimeTicks：进入当前运行态时的 sysUpTime 值）
pub fn if_last_change() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 9)
}

pub fn if_in_octets() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 10)
}

pub fn if_out_octets() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 16)
}

pub fn if_name() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 1)
}

/// ifXTable ifAlias
pub fn if_alias() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 18)
}

/// ifTable ifPhysAddress（设备自身接口 MAC）
pub fn if_phys_address() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 2, 2, 1, 6)
}

// ── IP-MIB 自身接口地址 ──

/// ipAdEntIfIndex：实例尾弧为 IPv4 地址，值为 ifIndex
pub fn ip_ad_ent_if_index() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 4, 20, 1, 2)
}

/// ipAddressIfIndex：实例为 (addrType, addrLen, addr...)，值为 ifIndex
pub fn ip_address_if_index() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 4, 34, 1, 3)
}

pub fn if_high_speed() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 15)
}

pub fn if_hc_in_octets() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 6)
}

pub fn if_hc_out_octets() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 31, 1, 1, 1, 10)
}

// ── BRIDGE-MIB / Q-BRIDGE-MIB ──

pub fn dot1d_base_port_if_index() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 1, 4, 1, 2)
}

/// dot1qVlanStaticName
pub fn dot1q_vlan_static_name() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 1)
}

/// dot1qVlanStaticEgressPorts
pub fn dot1q_vlan_static_egress_ports() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 2)
}

/// dot1qVlanStaticUntaggedPorts
pub fn dot1q_vlan_static_untagged_ports() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 3, 1, 4)
}

/// dot1qVlanCurrentEgressPorts（运行态 VLAN 成员位图，RFC 2674）
pub fn dot1q_vlan_current_egress_ports() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 1, 1, 2)
}

/// lldpRemManAddrTable lldpRemManAddr（LLDP-MIB 管理地址，八位串首字节为
/// IANA 地址族）
pub fn lldp_rem_man_addr() -> Oid {
    oid!(1, 0, 8802, 1, 1, 2, 1, 4, 2, 1, 2)
}

/// IEEE8023-LAG-MIB dot3adAggPortActorOperState（成员 LACP 运行态位图）
pub fn dot3ad_agg_port_actor_oper_state() -> Oid {
    oid!(1, 2, 840, 10006, 300, 43, 1, 2, 1, 1, 21)
}

/// pethMainPseTable pethMainPsePower（供电总容量，瓦）
pub fn peth_main_pse_power() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 105, 1, 3, 1, 1, 2)
}

/// pethMainPseTable pethMainPseConsumptionPower（实测总功耗，瓦）
pub fn peth_main_pse_consumption_power() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 105, 1, 3, 1, 1, 4)
}

/// entAliasMappingTable entAliasMappingIdentifier（实体 ↔ 接口映射，
/// RFC 6933：值为 entPhysicalIndex，实例索引 = 逻辑实体号.ifIndex）
pub fn ent_alias_mapping_identifier() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 47, 1, 3, 2, 1, 2)
}

/// UCD-DISKIO-MIB diskIOTable diskIODevice（磁盘名）
pub fn ucd_disk_io_device() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 13, 15, 1, 1, 2)
}

/// UCD-DISKIO-MIB diskIOTable diskIOReads（读请求数，Counter 语义）
pub fn ucd_disk_io_reads() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 13, 15, 1, 1, 5)
}

/// UCD-DISKIO-MIB diskIOTable diskIOWrites（写请求数，Counter 语义）
pub fn ucd_disk_io_writes() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 13, 15, 1, 1, 6)
}

/// dot1qPvid
pub fn dot1q_pvid() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 5, 1, 1)
}

/// dot1qVlanFdbId（FdbId → VLAN id）
pub fn dot1q_vlan_fdb_id() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 4, 2, 1, 3)
}

/// dot1qTpFdbPort（首索引为 FdbId）
pub fn dot1q_tp_fdb_port() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 2, 2, 1, 2)
}

/// dot1qTpFdbStatus（实例索引同 dot1qTpFdbPort）
pub fn dot1q_tp_fdb_status() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 7, 1, 2, 2, 1, 3)
}

/// dot1dTpFdbPort（实例索引为 6 弧 MAC，无 VLAN 维度）
pub fn dot1d_tp_fdb_port() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 4, 3, 1, 2)
}

/// dot1dTpFdbStatus（实例索引同 dot1dTpFdbPort）
pub fn dot1d_tp_fdb_status() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 4, 3, 1, 3)
}

// ── BRIDGE-MIB STP（运行态，F1）──

/// dot1dStpPortTable（entry 1，实例尾弧为桥端口号）
pub fn dot1d_stp_port_table() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 15, 1)
}

/// dot1dStpPriority
pub fn dot1d_stp_priority() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 2, 0)
}

/// dot1dStpTimeSinceTopologyChange（TimeTicks）
pub fn dot1d_stp_time_since_top_change() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 3, 0)
}

/// dot1dStpTopChanges
pub fn dot1d_stp_top_changes() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 4, 0)
}

/// dot1dStpDesignatedRoot（8 字节桥 ID：优先级 2 字节 + MAC 6 字节）
pub fn dot1d_stp_designated_root() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 5, 0)
}

/// dot1dStpRootCost
pub fn dot1d_stp_root_cost() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 6, 0)
}

/// dot1dStpRootPort
pub fn dot1d_stp_root_port() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 17, 2, 7, 0)
}

// ── EtherLike-MIB dot3StatsTable（链路质量，F2；entry 1，实例尾弧为 ifIndex）──

/// dot3StatsTable 列基：AlignmentErrors(2)/FCSErrors(3)/SingleCollisionFrames(4)/
/// MultipleCollisionFrames(5)/LateCollisions(8)/ExcessiveCollisions(9)/
/// CarrierSenseErrors(11)/FrameTooLongs(13)/InternalMacReceiveErrors(16)/
/// SymbolErrors(18)/DuplexStatus(19)
pub fn dot3_stats_table() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 10, 7, 2, 1)
}

// ── ENTITY-MIB ──

pub fn ent_physical_name() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 47, 1, 1, 1, 1, 7)
}

/// 由「表基 + entry + 列号」构造列 OID，供各拓扑/资源采集共用，
/// 避免同一张表的列 OID 在多个模块内联重复。
pub(crate) fn column_oid(table: &[u32], entry: u32, col: u32) -> Oid {
    let mut arcs = table.to_vec();
    arcs.push(entry);
    arcs.push(col);
    Oid::new(arcs)
}

/// entPhySensorTable 列（RFC 3433）：Type(1)/Scale(2)/Precision(3)/
/// Value(4)/OperStatus(5)。
pub(crate) fn ent_phy_sensor_column(col: u32) -> Oid {
    column_oid(&[1, 3, 6, 1, 2, 1, 99, 1, 1], 1, col)
}

// ── UCD-SNMP-MIB / HOST-RESOURCES-MIB（趋势指标）──

/// UCD memTotalSwap（KB）
pub fn ucd_mem_total_swap() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 4, 3, 0)
}

/// UCD memAvailSwap（KB）
pub fn ucd_mem_avail_swap() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 4, 4, 0)
}

/// UCD laLoad（1/5/15 分钟，index = 1..=3）
pub fn ucd_la_load(index: u32) -> Oid {
    column_oid(&[1, 3, 6, 1, 4, 1, 2021, 10, 1], 3, index)
}

/// UCD cpuTable 表基（计数器列号为 5..=9，实例后缀 .0）
pub fn ucd_cpu_base() -> Oid {
    oid!(1, 3, 6, 1, 4, 1, 2021, 11)
}

/// HOST-RESOURCES-MIB hrProcessorLoad（每逻辑核一行）
pub fn hr_processor_load() -> Oid {
    oid!(1, 3, 6, 1, 2, 1, 25, 3, 3, 1, 2)
}
