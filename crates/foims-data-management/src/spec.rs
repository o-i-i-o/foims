//! CSV 导入导出的表规格：列定义、引用目标与业务键。
//!
//! CSV 中每张表均包含 `uuid` 列（本级 UUID，导出时填写当前记录主键，
//! 导入时仅作为批内引用别名，新记录的主键由程序生成）；外键引用列一律
//! 使用上级记录的 UUID（列名以 `_uuid` 结尾），导入时解析为数据库外键列。
//! 导入按业务键匹配已有行：已存在则更新（沿用原 UUID），不存在则插入并
//! 由数据库生成新 UUID。
//!
//! 两类列：
//! - [`Col::Plain`]：普通业务列，CSV 列名与数据库列名一致；
//! - [`Col::Ref`]：外键引用列，CSV 中为上级记录 UUID，导入时解析（含批内
//!   导出 UUID → 新生成 UUID 的映射）后写入指定数据库列。

/// 本级 UUID 列名（所有表的 CSV 首列）。
pub const OWN_UUID_COL: &str = "uuid";

/// CSV 列的取值方式。
pub enum Col {
    /// 普通业务列：CSV 列名与数据库列名一致，值原样导入导出。
    Plain(&'static str),
    /// 外键引用列：CSV 中为上级记录 UUID，导入时解析后写入 `db` 列。
    Ref {
        csv: &'static str,
        db: &'static str,
        target: Target,
    },
}

/// UUID 引用的目标表解析方式。
pub enum Target {
    /// 直接按 UUID 引用目标表主键。
    Table(&'static str),
    /// 跳接线路多态端点：同表 `type_col` 列给出端点类型，本列为端点 UUID。
    Endpoint { type_col: &'static str },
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
    /// CSV 列顺序（即表头顺序，不含固定前置的 `uuid` 列）。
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

/// 表的 CSV 表头（有序）：首列为本级 `uuid`，其后为规格列。
pub fn headers(spec: &TableSpec) -> Vec<&'static str> {
    let mut result = Vec::with_capacity(spec.columns.len() + 1);
    result.push(OWN_UUID_COL);
    result.extend(spec.columns.iter().map(Col::csv_name));
    result
}

impl Col {
    /// CSV 列名。
    pub fn csv_name(&self) -> &'static str {
        match self {
            Col::Plain(col) => col,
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

    #[test]
    fn 每张表首列均为本级uuid() {
        for spec in TABLE_SPECS {
            let header = headers(spec);
            assert_eq!(
                header.first(),
                Some(&OWN_UUID_COL),
                "表 {} 缺少 uuid 列",
                spec.table
            );
        }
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
