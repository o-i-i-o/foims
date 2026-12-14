//! 数据库结构校验。
//!
//! 提供「必需表存在性」与「必需列完整性」两组校验，用于初始化
//! 向导与启动自检。清单必须与 `schema/tables/` 实际创建的结构保持
//! 同步：新增表/列时需同步补充本模块（本项目无迁移框架，见
//! AGENTS.md）。

mod columns;
mod contracts;
mod indexes;
mod tables;
mod validation;

pub use columns::get_table_columns;
pub use contracts::{
    get_required_column_widths, get_required_not_null_columns, get_required_views,
};
pub use indexes::get_required_indexes;
pub(crate) use indexes::topology_physical_index_definition_current;
pub use tables::get_required_tables;
pub use validation::{
    check_has_data, check_required_tables_exist, check_required_views_exist, has_application_data,
    validate_table_columns,
};

#[cfg(test)]
use indexes::{
    TOPOLOGY_PHYSICAL_DEFINITION_MARKERS, TOPOLOGY_PHYSICAL_INDEX, missing_index_definition_markers,
};

#[cfg(test)]
mod tests;
