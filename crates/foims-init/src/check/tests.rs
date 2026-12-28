//! `check` 清单与 DDL 一致性测试。

use super::{
    TOPOLOGY_PHYSICAL_DEFINITION_MARKERS, TOPOLOGY_PHYSICAL_INDEX, get_required_indexes,
    missing_index_definition_markers, topology_physical_index_definition_current,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DdlIndex {
    table: String,
    unique: bool,
}

/// 提取 Rust 源码中的普通/raw 字符串，并跳过源码注释，避免注释里的
/// 示例 DDL 被误认为真实建表语句。仅供静态一致性测试使用。
fn push_rust_string_literals(source: &str, output: &mut String) {
    let mut chars = source.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '/' if chars.peek() == Some(&'/') => {
                for comment_ch in chars.by_ref() {
                    if comment_ch == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1_usize;
                while depth > 0 {
                    match chars.next() {
                        Some('/') if chars.peek() == Some(&'*') => {
                            chars.next();
                            depth += 1;
                        }
                        Some('*') if chars.peek() == Some(&'/') => {
                            chars.next();
                            depth -= 1;
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            }
            'r' => {
                let mut lookahead = chars.clone();
                let mut hashes = 0_usize;
                while lookahead.peek() == Some(&'#') {
                    lookahead.next();
                    hashes += 1;
                }

                if lookahead.peek() != Some(&'"') {
                    continue;
                }

                for _ in 0..hashes {
                    chars.next();
                }
                chars.next();
                loop {
                    match chars.next() {
                        Some('"') => {
                            let mut terminator_matched = true;
                            for _ in 0..hashes {
                                if chars.next() != Some('#') {
                                    terminator_matched = false;
                                    break;
                                }
                            }
                            if terminator_matched {
                                break;
                            }
                        }
                        Some(content_ch) => output.push(content_ch),
                        None => break,
                    }
                }
                output.push('\n');
            }
            '"' => loop {
                match chars.next() {
                    Some('\\') => {
                        if let Some(escaped_ch) = chars.next() {
                            output.push(escaped_ch);
                        }
                    }
                    Some('"') => {
                        output.push('\n');
                        break;
                    }
                    Some(content_ch) => output.push(content_ch),
                    None => break,
                }
            },
            _ => {}
        }
    }
}

fn sql_tokens(sql: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();

    for ch in sql.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

fn is_keyword(token: Option<&String>, keyword: &str) -> bool {
    token.is_some_and(|value| value.eq_ignore_ascii_case(keyword))
}

/// 解析显式 CREATE [UNIQUE] INDEX 与命名 CONSTRAINT ... UNIQUE。
/// 同名索引在多处重复声明时保留全部定义，由断言核对所需定义存在。
fn collect_ddl_indexes(source: &str) -> BTreeMap<String, BTreeSet<DdlIndex>> {
    let mut sql = String::new();
    push_rust_string_literals(source, &mut sql);
    let tokens = sql_tokens(&sql);
    let mut indexes: BTreeMap<String, BTreeSet<DdlIndex>> = BTreeMap::new();
    let mut current_table: Option<String> = None;
    let mut position = 0_usize;

    while position < tokens.len() {
        if is_keyword(tokens.get(position), "CREATE") {
            let mut next = position + 1;
            let mut unique = false;
            if is_keyword(tokens.get(next), "UNIQUE") {
                unique = true;
                next += 1;
            }

            if is_keyword(tokens.get(next), "TABLE") {
                next += 1;
                if is_keyword(tokens.get(next), "IF")
                    && is_keyword(tokens.get(next + 1), "NOT")
                    && is_keyword(tokens.get(next + 2), "EXISTS")
                {
                    next += 3;
                }
                current_table = tokens.get(next).cloned();
            } else if is_keyword(tokens.get(next), "INDEX") {
                next += 1;
                if is_keyword(tokens.get(next), "IF")
                    && is_keyword(tokens.get(next + 1), "NOT")
                    && is_keyword(tokens.get(next + 2), "EXISTS")
                {
                    next += 3;
                }

                if let (Some(name), true, Some(table)) = (
                    tokens.get(next),
                    is_keyword(tokens.get(next + 1), "ON"),
                    tokens.get(next + 2),
                ) {
                    indexes.entry(name.clone()).or_default().insert(DdlIndex {
                        table: table.clone(),
                        unique,
                    });
                }
            }
        } else if is_keyword(tokens.get(position), "CONSTRAINT")
            && is_keyword(tokens.get(position + 2), "UNIQUE")
            && let (Some(name), Some(table)) = (tokens.get(position + 1), current_table.as_ref())
        {
            indexes.entry(name.clone()).or_default().insert(DdlIndex {
                table: table.clone(),
                unique: true,
            });
        }

        position += 1;
    }

    indexes
}

fn load_schema_ddl_indexes() -> BTreeMap<String, BTreeSet<DdlIndex>> {
    let tables_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/schema/tables");
    let entries = fs::read_dir(&tables_dir)
        .unwrap_or_else(|error| panic!("读取建表源码目录失败 {tables_dir:?}: {error}"));
    let mut all_indexes = BTreeMap::new();

    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("读取建表源码目录项失败: {error}"));
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }

        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("读取建表源码 {path:?} 失败: {error}"));
        for (name, definitions) in collect_ddl_indexes(&source) {
            all_indexes
                .entry(name)
                .or_insert_with(BTreeSet::new)
                .extend(definitions);
        }
    }

    all_indexes
}

#[test]
fn 必需索引表名与唯一性标志和ddl一致() {
    let ddl_indexes = load_schema_ddl_indexes();
    let mut unique_names = BTreeSet::new();

    for (name, table, expected_unique) in get_required_indexes() {
        assert!(unique_names.insert(name), "必需索引清单重复: {name}");
        let definitions = ddl_indexes
            .get(name)
            .unwrap_or_else(|| panic!("schema/tables 中找不到必需索引定义: {name}"));
        let expected = DdlIndex {
            table: table.to_owned(),
            unique: expected_unique,
        };
        assert!(
            definitions.contains(&expected),
            "索引 {name} 的清单定义 {expected:?} 与 DDL 不一致，实际: {definitions:?}"
        );
    }
}

#[test]
fn 指标历史索引唯一性回归() {
    let indexes = get_required_indexes();
    let agent_time = indexes
        .iter()
        .find(|(name, _, _)| *name == "idx_host_metrics_history_agent_time");
    let granularity_time = indexes
        .iter()
        .find(|(name, _, _)| *name == "idx_host_metrics_history_granularity_time");

    assert_eq!(
        agent_time,
        Some(&(
            "idx_host_metrics_history_agent_time",
            "host_metrics_history",
            true
        ))
    );
    assert_eq!(
        granularity_time,
        Some(&(
            "idx_host_metrics_history_granularity_time",
            "host_metrics_history",
            false
        ))
    );
}

const CURRENT_PHYSICAL_INDEX_DEF: &str = "CREATE UNIQUE INDEX uq_topology_connections_physical \
         ON public.topology_connections USING btree (LEAST(source_device_id, target_device_id), \
         GREATEST(source_device_id, target_device_id), \
         (CASE WHEN (source_device_id <= target_device_id) THEN source_device_port_id \
         ELSE target_device_port_id END), \
         (CASE WHEN (source_device_id <= target_device_id) THEN target_device_port_id \
         ELSE source_device_port_id END)) NULLS NOT DISTINCT \
         WHERE ((connection_type)::text = 'physical'::text)";

#[test]
fn 物理索引规范化定义接受当前表达式() {
    let missing = missing_index_definition_markers(
        CURRENT_PHYSICAL_INDEX_DEF,
        TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
    );
    assert!(missing.is_empty(), "误报缺失片段: {missing:?}");

    let varchar_definition = CURRENT_PHYSICAL_INDEX_DEF.replace(
        "((connection_type)::text = 'physical'::text)",
        "((connection_type)::character varying(20) = 'physical'::character varying)",
    );
    assert!(
            missing_index_definition_markers(
                &varchar_definition,
                TOPOLOGY_PHYSICAL_DEFINITION_MARKERS,
            )
            .is_empty()
        );
}

#[test]
fn 同名唯一旧物理索引缺少两个交换端口表达式() {
    let old_definition = "CREATE UNIQUE INDEX uq_topology_connections_physical \
             ON public.topology_connections USING btree (LEAST(source_device_id, target_device_id), \
             GREATEST(source_device_id, target_device_id), source_device_port_id, target_device_port_id) \
             NULLS NOT DISTINCT WHERE ((connection_type)::text = 'physical'::text)";

    let missing =
        missing_index_definition_markers(old_definition, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS);
    assert_eq!(missing.len(), 2, "应报告两个缺失的 CASE 片段: {missing:?}");
    assert_eq!(missing[0], TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[0]);
    assert_eq!(missing[1], TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[1]);
}

#[test]
fn 同名物理索引缺少nulls_not_distinct不能通过() {
    let old_definition = CURRENT_PHYSICAL_INDEX_DEF.replace(" NULLS NOT DISTINCT", "");
    assert!(!topology_physical_index_definition_current(&old_definition));
    assert!(topology_physical_index_definition_current(
        CURRENT_PHYSICAL_INDEX_DEF
    ));
}

#[test]
fn 物理索引谓词缺失或类型不符均不能通过() {
    let without_predicate = CURRENT_PHYSICAL_INDEX_DEF.split(" WHERE ").next();
    let Some(without_predicate) = without_predicate else {
        panic!("测试索引定义应包含 WHERE");
    };
    let missing =
        missing_index_definition_markers(without_predicate, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS);
    assert_eq!(missing, vec![TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[3]]);

    let wrong_predicate = CURRENT_PHYSICAL_INDEX_DEF.replace("'physical'", "'logical'");
    let missing =
        missing_index_definition_markers(&wrong_predicate, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS);
    assert_eq!(missing, vec![TOPOLOGY_PHYSICAL_DEFINITION_MARKERS[3]]);
}

#[test]
fn 物理索引关键片段与当前建表ddl一致() {
    let topology_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/schema/tables/topology.rs");
    let source = fs::read_to_string(&topology_path)
        .unwrap_or_else(|error| panic!("读取 {topology_path:?} 失败: {error}"));
    let mut sql = String::new();
    push_rust_string_literals(&source, &mut sql);
    // topology.rs 在 DDL 前还有同名索引的目录查询，必须定位 CREATE 语句，
    // 不能取第一次出现的索引名。
    let index_start = sql
        .find("CREATE UNIQUE INDEX IF NOT EXISTS uq_topology_connections_physical")
        .unwrap_or_else(|| panic!("topology.rs 缺少 {TOPOLOGY_PHYSICAL_INDEX} 建表 DDL"));
    let index_ddl = &sql[index_start..];
    let index_ddl = index_ddl.split(';').next().unwrap_or(index_ddl);

    assert!(
        missing_index_definition_markers(index_ddl, TOPOLOGY_PHYSICAL_DEFINITION_MARKERS)
            .is_empty(),
        "check.rs 的物理索引关键片段未与 topology.rs DDL 同步"
    );
}
