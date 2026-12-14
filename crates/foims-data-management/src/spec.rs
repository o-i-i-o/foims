//! CSV 导入导出的表规格：列定义、名称引用与业务键。
//!
//! CSV 中一律使用业务名称（房间名、设备名等）代替 UUID 外键，
//! 导入时按业务键匹配已有行（存在则更新、不存在则插入，主键 UUID
//! 由数据库生成）。复合引用使用 "/" 连接（如设备引用 "机房/设备名"），
//! 因此参与复合引用的名称列不允许包含 "/"，导入时校验。
//!
//! 三类列：
//! - [`Col::Plain`]：普通业务列，CSV 列名与数据库列名一致；
//! - [`Col::Ref`]：外键引用列，CSV 中为名称（路径），导入时解析为 UUID
//!   写入指定数据库列；
//! - [`Col::Info`]：伴随列，仅用于人工阅读或供引用解析读取上下文
//!   （如网段引用需要区域名），不写入数据库。

/// CSV 列的取值方式。
pub enum Col {
    /// 普通业务列：CSV 列名与数据库列名一致，值原样导入导出。
    Plain(&'static str),
    /// 外键引用列：CSV 中为名称（或名称路径），导入时解析为 UUID 写入 `db` 列。
    Ref {
        csv: &'static str,
        db: &'static str,
        target: Target,
    },
    /// 伴随列：不写库，供引用目标读取上下文或导出时补充展示。
    Info(&'static str),
}

/// 名称引用的解析方式。各变体从行内读取的列在其文档中说明，
/// 规格表中各表的列名与之保持一致。
pub enum Target {
    /// 本列值即目标表的全局唯一名称（rooms、net_outlets、org_templates、
    /// device_templates、network_regions）。
    ByName {
        table: &'static str,
        name_col: &'static str,
    },
    /// 本列值为组织全路径（自根起 "/" 连接），空串表示根（parent_id NULL）。
    OrgPath,
    /// 本列值为网段名，与行内 `region_name` 伴随列组成 (区域, 网段) 业务键
    /// 指向 network_cidrs（该表名称不唯一，须靠区域消歧）。
    Cidr,
    /// 本列值为员工姓名，在同组织内解析（员工姓名仅组织内唯一，
    /// uq_employees_org_name）；组织取本行 `room_name` 所指房间的组织。
    /// 用于房间子资源（workstations）的管理人（可为空：空单元落 NULL）。
    EmployeeInRoomOrg,
    /// 本列值为 "房间/名称"，指向 workstations 或 cabinets。
    RoomScoped { table: &'static str },
    /// 本列值为 "房间/机柜/机位名"，指向 positions。
    Position,
    /// 本列值为 "房间/设备名"，指向 devices。
    Device,
    /// 行内 `device` 伴随/引用列 + 本列网卡名，指向 device_nics
    /// （仅 device_interfaces 表使用，其行内本就有 device 列）。
    DeviceNic,
    /// 行内 `device` 伴随列 + 本列接口名，指向 device_interfaces
    /// （仅 ips 表使用，该表无 device_id 列）。
    DeviceInterface,
    /// 本列值自编码为 "房间/设备名:端口名"，指向 device_interfaces
    /// （统一端口模型，拓扑连线引用）。
    DevicePort,
    /// 跳接线路多态端点：同表 `type_col` 列给出端点类型，本列值为该类型
    /// 的名称路径（device_interface="房间/设备:端口名"、net_outlet=
    /// "信息点名"、patch_panel="房间/机柜/配线架名"）。
    Endpoint { type_col: &'static str },
    /// 行内 `source_device`/`target_device`/`source_port`/`target_port`/
    /// `connection_type`/`label` 按连接类型组成完整匹配键，指向
    /// topology_connections（仅成员表使用）。
    TopologyConnection,
}

/// devices 表中允许 CSV 明文导入、导出固定置空的凭据列。
/// IPMI 用户名不是秘密，随台账迁移；IPMI 口令与 SNMP 口令同策略。
pub(crate) const DEVICE_SECRET_COLUMNS: &[&str] = &[
    "snmp_community",
    "snmp_auth_password",
    "snmp_priv_password",
    "ipmi_password",
];

/// 一张表的 CSV 规格。
pub struct TableSpec {
    pub table: &'static str,
    /// CSV 列顺序（即表头顺序）。
    pub columns: &'static [Col],
    /// 业务键的数据库列，导入时据此匹配已有行与批内去重。
    /// 可空列（如 positions.cabinet_id、organizations.parent_id）
    /// 匹配时使用 IS NOT DISTINCT FROM。
    pub key: &'static [&'static str],
}

mod tables;

pub use tables::TABLE_SPECS;

/// 按表名查找规格。
pub fn find_spec(table: &str) -> Option<&'static TableSpec> {
    TABLE_SPECS.iter().find(|s| s.table == table)
}

/// 表的 CSV 表头（有序）。
pub fn headers(spec: &TableSpec) -> Vec<&'static str> {
    spec.columns.iter().map(Col::csv_name).collect()
}

/// 参与复合引用（"/" 路径）的名称列：导入时禁止包含 "/"。
pub const COMPOSITE_NAME_TABLES: &[(&str, &str)] = &[
    ("rooms", "name"),
    ("workstations", "name"),
    ("cabinets", "name"),
    ("devices", "name"),
    ("organizations", "name"),
];

/// 接口位于 "房间/设备:接口" 的末段，允许 SNMP 常见的 "/"，仅禁止 ":"。
pub const COLON_FORBIDDEN_TABLES: &[(&str, &str)] = &[("device_interfaces", "name")];

impl Col {
    /// CSV 列名。
    pub fn csv_name(&self) -> &'static str {
        match self {
            Col::Plain(col) | Col::Info(col) => col,
            Col::Ref { csv, .. } => csv,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// 各表表头集合必须互不相同，否则按表头识别表会产生歧义。
    /// 修改规格时若触发本测试，需为新表补充区分列。
    #[test]
    fn 表头集合全局唯一() {
        let mut seen: HashSet<Vec<&str>> = HashSet::new();
        for spec in TABLE_SPECS {
            let mut h = headers(spec);
            h.sort_unstable();
            assert!(seen.insert(h), "表 {} 的表头集合与其他表重复", spec.table);
        }
    }

    /// 各表的业务键列必须能从列规格解析出值（普通列或引用列；
    /// 伴随列不写库，不能作为业务键）。
    #[test]
    fn 路径分隔符规则保留接口斜杠但禁止冒号() {
        assert!(COMPOSITE_NAME_TABLES.contains(&("devices", "name")));
        assert!(!COMPOSITE_NAME_TABLES.contains(&("device_interfaces", "name")));
        assert!(COLON_FORBIDDEN_TABLES.contains(&("device_interfaces", "name")));
        assert!(!COMPOSITE_NAME_TABLES.contains(&("positions", "name")));
        assert!(!COMPOSITE_NAME_TABLES.contains(&("patch_panels", "name")));
    }

    #[test]
    fn 设备csv保留ipmi非秘密配置并脱敏口令() {
        let spec = find_spec("devices").unwrap_or_else(|| panic!("devices 规格应存在"));
        let csv_headers = headers(spec);
        for column in [
            "ipmi_username",
            "ipmi_password",
            "ipmi_port",
            "ipmi_auth_algo",
        ] {
            assert!(csv_headers.contains(&column), "缺少 CSV 列 {column}");
        }
        assert!(DEVICE_SECRET_COLUMNS.contains(&"ipmi_password"));
        assert!(!DEVICE_SECRET_COLUMNS.contains(&"ipmi_username"));
    }

    #[test]
    fn 业务键列均有来源() {
        for spec in TABLE_SPECS {
            for key in spec.key {
                let from_col = spec.columns.iter().any(|c| match c {
                    Col::Plain(col) => col == key,
                    Col::Ref { db, .. } => db == key,
                    Col::Info(_) => false,
                });
                assert!(
                    from_col,
                    "表 {} 的业务键列 {} 未在列规格中定义",
                    spec.table, key
                );
            }
        }
    }
}
