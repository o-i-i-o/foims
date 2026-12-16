//! 组织树（organizations）资源：type_path 解析、组织节点 CRUD、树构建与
//! 节点房间摘要，供前端组织管理页面使用。

use crate::org_template::get_allowed_children;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::dependencies::{DEPENDENCY_ITEM_LIMIT, DependencyItem, DependencyNode};
use foims_common::msg;
use foims_common::org_levels::{MAX_ORG_DEPTH, resolve_type_name};
use foims_common::pagination::{Pagination, paged_response};
use foims_models::{
    OrgTemplate, Organization, OrganizationCreate, OrganizationTreeNode, OrganizationUpdate,
    RoomSummary,
};
use serde_json::json;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

// type_path 解析工具
// resolve_type_name（type_path → 类型名）与根节点查找已收敛至
// foims_common::org_levels 单点实现，与 CSV 导入端共用同一导航规则。

/// 从 type_path 计算子节点的 type_path
///
/// 例如父节点 type_path="0.1"，子节点索引为2，则子节点 type_path="0.1.2"
pub fn child_type_path(parent_type_path: &str, child_index: usize) -> String {
    format!("{parent_type_path}.{child_index}")
}

/// 根据 type_path 获取允许的子类型列表（带 type_path）
pub fn get_allowed_children_with_path(
    levels: &serde_json::Value,
    type_path: &str,
) -> Result<Vec<(String, String)>, AppError> {
    let type_name = resolve_type_name(levels, type_path)?;
    let children_names = get_allowed_children(levels, &type_name)?;
    let result: Vec<(String, String)> = children_names
        .into_iter()
        .enumerate()
        .map(|(idx, name)| (name, child_type_path(type_path, idx)))
        .collect();
    Ok(result)
}

/// 从已批量加载的模板 levels 解析单个节点类型。
/// 模板缺失、模板行缺失或 levels/type_path 损坏均返回明确错误，
/// 不再把 type_path 当作 org_type 静默展示。
fn resolve_org_type_from_levels(
    org: &Organization,
    template_levels_map: &HashMap<Uuid, serde_json::Value>,
) -> Result<String, AppError> {
    let template_id = org
        .template_id
        .ok_or_else(|| AppError::Internal(msg("server.organization.template_missing")))?;
    let levels = template_levels_map.get(&template_id).ok_or_else(|| {
        AppError::Internal(msg("server.org_template.not_found").with("id", template_id))
    })?;
    resolve_type_name(levels, &org.type_path)
}

/// 批量解析一组组织的类型名称，列表与组织树共用同一错误口径。
fn resolve_org_types(
    orgs: &[Organization],
    template_levels_map: &HashMap<Uuid, serde_json::Value>,
) -> Result<Vec<String>, AppError> {
    orgs.iter()
        .map(|org| resolve_org_type_from_levels(org, template_levels_map))
        .collect()
}

/// 将 Organization 的 type_path 解析为 org_type（类型名称），
/// 需要查询模板的 levels；数据库错误与模板缺失分别向上传播。
async fn resolve_org_type(pool: &sqlx::PgPool, org: &Organization) -> Result<String, AppError> {
    let template_id = org
        .template_id
        .ok_or_else(|| AppError::Internal(msg("server.organization.template_missing")))?;
    let template_levels_map = load_template_levels_batch(pool, &[template_id]).await?;
    resolve_org_type_from_levels(org, &template_levels_map)
}

/// 批量加载模板 levels（单条查询，避免逐模板 N+1）；
/// 数据库错误向上传播，不得静默回退导致 org_type 显示错误
async fn load_template_levels_batch(
    pool: &sqlx::PgPool,
    template_ids: &[Uuid],
) -> Result<HashMap<Uuid, serde_json::Value>, sqlx::Error> {
    if template_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query_as::<_, (Uuid, serde_json::Value)>(
        "SELECT id, levels FROM org_templates WHERE id = ANY($1)",
    )
    .bind(template_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// 名称先去除首尾空白，再进入长度校验、查重和写入，避免 `"a"` 与 `"a "` 并存。
pub(crate) fn normalize_name(name: &mut String) {
    *name = name.trim().to_string();
}

/// 空串规范化为 None（组织描述与员工可空文本共用，唯一定义：
/// 前端未填写的可空字段提交空串，规范化为 NULL 即清空）
pub(crate) fn blank_to_none(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// 更新请求的描述三态归一：外层 None 仍表示缺省，Some(None) 表示清空，
/// Some(Some(text)) 则 trim，空白文本按既有口径写为 NULL。
pub(crate) fn normalize_description_patch(
    description: Option<Option<String>>,
) -> Option<Option<String>> {
    description.map(blank_to_none)
}

/// 组织父行锁：删除、员工创建以及后续房间/子组织挂靠必须使用同一语句。
/// 行锁将“检查依赖后删除”与“插入新引用”串行化，消除检查后的并发窗口。
pub(crate) const LOCK_ORGANIZATION_SQL: &str =
    "SELECT id FROM organizations WHERE id = $1 FOR UPDATE";
const CHILDREN_EXIST_SQL: &str = "SELECT EXISTS(SELECT 1 FROM organizations WHERE parent_id = $1)";
const ROOMS_EXIST_SQL: &str = "SELECT EXISTS(SELECT 1 FROM rooms WHERE org_id = $1)";
const EMPLOYEES_EXIST_SQL: &str = "SELECT EXISTS(SELECT 1 FROM employees WHERE org_id = $1)";

/// 锁定并返回组织 id；None 表示组织不存在。
pub(crate) async fn lock_organization_for_update(
    conn: &mut sqlx::PgConnection,
    org_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(LOCK_ORGANIZATION_SQL)
        .bind(org_id)
        .fetch_optional(conn)
        .await
}

/// PostgreSQL 23503：删除时仍有并发引用，或 FK 阻止删除。
fn is_foreign_key_violation_code(code: Option<&str>) -> bool {
    code == Some("23503")
}

/// 删除组织时，并发房间/子组织写入若仍撞上 FK，则转为可解释的 409，而非 500。
fn map_delete_organization_error(error: sqlx::Error) -> AppError {
    if let sqlx::Error::Database(db_err) = &error
        && is_foreign_key_violation_code(db_err.code().as_deref())
    {
        return AppError::Conflict(msg("server.db.fk_violation"));
    }
    AppError::from(error)
}

// API 处理函数

mod dependencies;
mod mutations;
mod nodes;
#[cfg(test)]
mod tests;

pub use dependencies::{get_org_rooms, get_organization_dependencies};
pub use mutations::{create_organization, delete_organization, update_organization};
pub use nodes::{
    get_allowed_child_types, get_children, get_organization, get_organization_tree,
    get_organizations,
};
