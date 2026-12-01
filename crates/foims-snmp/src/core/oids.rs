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
