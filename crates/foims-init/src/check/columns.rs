//! 必需列清单：`表名 → 必需列`。
//!
//! 仅列出业务代码强依赖的列；表名/列名拼入 information_schema 查询，
//! 值均来自本内部常量，无注入风险。按表族分组仅为控制模块规模，
//! 合并后的清单内容与校验顺序无关（调用方遍历 HashMap）。

use std::collections::HashMap;

mod devices;
mod identity;
mod link_topology;
mod operations;

#[must_use]
pub fn get_table_columns() -> HashMap<&'static str, Vec<&'static str>> {
    let mut columns = HashMap::new();
    identity::insert_columns(&mut columns);
    devices::insert_columns(&mut columns);
    link_topology::insert_columns(&mut columns);
    operations::insert_columns(&mut columns);
    columns
}
