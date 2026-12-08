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
