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

/// GET /api/resources/organizations：分页获取组织列表（关键字搜索与
/// parent_id / root_only 过滤，后两者语义互斥，同时给出 400）。
pub async fn get_organizations<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    let parent_id_raw = query.get("parent_id").cloned();
    let parent_id = parent_id_raw
        .as_ref()
        .and_then(|id| Uuid::parse_str(id).ok());
    // parent_id 参数给了但解析失败时直接返回校验错误（避免误当全量查询）
    if parent_id_raw.is_some() && parent_id.is_none() {
        return Err(AppError::Validation(msg(
            "server.common.validation.uuid_invalid",
        )));
    }
    let root_only = query
        .get("root_only")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);

    // 两个筛选条件语义互斥，同时传入时明确报错而非静默忽略 root_only
    if parent_id.is_some() && root_only {
        return Err(AppError::Validation(msg(
            "server.organization.parent_root_only_conflict",
        )));
    }

    fn build_where_clause(
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
        search: &str,
        parent_id: Option<Uuid>,
        root_only: bool,
    ) {
        let mut conditions = Vec::new();

        if !search.is_empty() {
            qb.push(" WHERE name ILIKE ");
            qb.push_bind(foims_common::net::escape_like(search));
            conditions.push("search");
        }

        if let Some(pid) = parent_id {
            if !conditions.is_empty() {
                qb.push(" AND parent_id = ");
            } else {
                qb.push(" WHERE parent_id = ");
            }
            qb.push_bind(pid);
            conditions.push("parent_id");
        } else if root_only {
            if !conditions.is_empty() {
                qb.push(" AND parent_id IS NULL");
            } else {
                qb.push(" WHERE parent_id IS NULL");
            }
        }
    }

    let mut count_qb = sqlx::QueryBuilder::new("SELECT COUNT(*) FROM organizations");
    build_where_clause(&mut count_qb, &search, parent_id, root_only);

    let total: i64 = count_qb
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut list_qb = sqlx::QueryBuilder::new(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, \
         created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM organizations",
    );
    build_where_clause(&mut list_qb, &search, parent_id, root_only);

    list_qb.push(" ORDER BY created_at ASC LIMIT ");
    list_qb.push_bind(page_size);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(offset);

    let organizations = list_qb
        .build_query_as::<Organization>()
        .persistent(false)
        .fetch_all(&state.pool()?.get_conn())
        .await?;

    let items = resolve_org_list_types(&state, &organizations).await?;

    Ok(foims_common::ok_json(
        paged_response(items, total, &pagination),
        "server.organization.list_fetched",
    ))
}

/// GET /api/resources/organizations/tree：一次取回全部组织节点后在内存组装为树
/// （不分页，按 created_at 升序；模板 levels 经批量查询一次取回，避免逐节点回查）。
pub async fn get_organization_tree<P: DbProvider>(
    State(state): State<Arc<P>>,
) -> Result<Response, AppError> {
    let all_orgs = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let template_ids: Vec<Uuid> = {
        let mut ids = std::collections::HashSet::new();
        for org in &all_orgs {
            if let Some(tid) = org.template_id {
                ids.insert(tid);
            }
        }
        ids.into_iter().collect()
    };
    let template_levels_map =
        load_template_levels_batch(&state.pool()?.get_conn(), &template_ids).await?;

    let tree = build_tree(&all_orgs, &template_levels_map)?;
    Ok(foims_common::ok_json(
        tree,
        "server.organization.tree_fetched",
    ))
}

/// 从扁平组织列表构建树形结构
fn build_tree(
    all_orgs: &[Organization],
    template_levels_map: &HashMap<Uuid, serde_json::Value>,
) -> Result<Vec<OrganizationTreeNode>, AppError> {
    let mut children_map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut node_map: HashMap<Uuid, &Organization> = HashMap::new();

    for org in all_orgs {
        node_map.insert(org.id, org);
        if let Some(parent_id) = org.parent_id {
            children_map.entry(parent_id).or_default().push(org.id);
        }
    }

    // 递归构建节点（带深度检查）；节点缺失时跳过（防御悬挂 parent_id 引用）
    fn build_node(
        org_id: Uuid,
        node_map: &HashMap<Uuid, &Organization>,
        children_map: &HashMap<Uuid, Vec<Uuid>>,
        template_levels_map: &HashMap<Uuid, serde_json::Value>,
        depth: usize,
    ) -> Result<Option<OrganizationTreeNode>, AppError> {
        let Some(org) = node_map.get(&org_id) else {
            return Ok(None);
        };

        let org_type = resolve_org_type_from_levels(org, template_levels_map)?;

        // 超深降级：保留节点本身但不再展开子级，避免整棵树构建中断
        if depth > MAX_ORG_DEPTH {
            return Ok(Some(OrganizationTreeNode {
                id: org.id,
                name: org.name.clone(),
                org_type,
                parent_id: org.parent_id,
                description: org.description.clone(),
                template_id: org.template_id,
                level_index: org.level_index,
                children: vec![],
                created_at: org.created_at,
                updated_at: org.updated_at,
            }));
        }

        let mut children = Vec::new();
        if let Some(child_ids) = children_map.get(&org_id) {
            for child_id in child_ids {
                if let Some(child) = build_node(
                    *child_id,
                    node_map,
                    children_map,
                    template_levels_map,
                    depth + 1,
                )? {
                    children.push(child);
                }
            }
        }

        Ok(Some(OrganizationTreeNode {
            id: org.id,
            name: org.name.clone(),
            org_type,
            parent_id: org.parent_id,
            description: org.description.clone(),
            template_id: org.template_id,
            level_index: org.level_index,
            children,
            created_at: org.created_at,
            updated_at: org.updated_at,
        }))
    }

    let mut roots = Vec::new();
    for org in all_orgs.iter().filter(|org| org.parent_id.is_none()) {
        if let Some(root) = build_node(org.id, &node_map, &children_map, template_levels_map, 0)? {
            roots.push(root);
        }
    }
    Ok(roots)
}

/// GET /api/resources/organizations/{id}：获取单个组织节点（含直接子节点、父节点名
/// 与下级/房间计数），节点不存在 404。
pub async fn get_organization<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.organization.not_found")))?;

    let org_type = resolve_org_type(&state.pool()?.get_conn(), &org).await?;

    let parent_name: Option<String> = if let Some(pid) = org.parent_id {
        sqlx::query_scalar("SELECT name FROM organizations WHERE id = $1")
            .bind(pid)
            .fetch_optional(&state.pool()?.get_conn())
            .await?
    } else {
        None
    };

    let children = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE parent_id = $1 ORDER BY created_at ASC",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let child_count: i64 = children.len() as i64;

    let room_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rooms WHERE org_id = $1")
        .bind(id)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let child_items = resolve_org_list_types(&state, &children).await?;

    let result = json!({
        "id": org.id,
        "name": org.name,
        "type_path": org.type_path,
        "org_type": org_type,
        "parent_id": org.parent_id,
        "parent_name": parent_name,
        "description": org.description,
        "template_id": org.template_id,
        "level_index": org.level_index,
        "children": child_items,
        "child_count": child_count,
        "room_count": room_count,
        "created_at": org.created_at,
        "updated_at": org.updated_at,
    });

    Ok(foims_common::ok_json(result, "server.organization.fetched"))
}

/// POST /api/resources/organizations：创建组织节点（事务内锁定父节点与模板校验 type_path/深度，
/// 同级重名返回 409）。
pub async fn create_organization<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<OrganizationCreate>,
) -> Result<Response, AppError> {
    normalize_name(&mut req.name);
    req.validate()?;

    // 名称禁止包含 '/'：组织树以路径引用名称（导入/导出的 parent_path
    // 以 '/' 拼接），与导入端口径一致，含分隔符的名称导出后无法再导入
    if req.name.contains('/') {
        return Err(AppError::Validation(msg(
            "server.organization.validation.name_separator",
        )));
    }

    let description = blank_to_none(req.description.clone());

    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    let (template_id, level_index) = if let Some(parent_id) = req.parent_id {
        // 使用FOR UPDATE锁定父节点，防止并发修改
        let parent: Organization = sqlx::query_as::<_, Organization>(
            "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
             FROM organizations WHERE id = $1 FOR UPDATE",
        )
        .bind(parent_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.organization.parent_not_found")))?;

        let parent_template_id = parent.template_id.ok_or_else(|| {
            AppError::Validation(msg("server.organization.parent_template_missing"))
        })?;

        let parent_level = parent.level_index;

        // 获取模板定义；FOR UPDATE 与 update_org_template 互斥，防止本事务
        // 基于旧 levels 完成 type_path 校验后，模板更新并发提交新 levels，
        // 导致新节点在提交后的模板下无法解析（TOCTOU）
        let template: OrgTemplate = sqlx::query_as::<_, OrgTemplate>(
            "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
             FROM org_templates WHERE id = $1 FOR UPDATE",
        )
        .bind(parent_template_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::Validation(msg("server.org_template.not_found")))?;

        let parent_type_name = resolve_type_name(&template.levels, &parent.type_path)?;
        let allowed_children = get_allowed_children(&template.levels, &parent_type_name)?;
        if allowed_children.is_empty() {
            return Err(AppError::Validation(
                msg("server.organization.type_children_forbidden")
                    .with("type", &parent_type_name)
                    .with("template", &template.name),
            ));
        }

        let allowed_with_path =
            get_allowed_children_with_path(&template.levels, &parent.type_path)?;
        let is_valid = allowed_with_path
            .iter()
            .any(|(_, path)| path == &req.type_path);
        if !is_valid {
            let expected = allowed_with_path
                .iter()
                .map(|(_, p)| format!("「{p}」"))
                .collect::<Vec<_>>()
                .join("、");
            return Err(AppError::Validation(
                msg("server.organization.type_path_mismatch")
                    .with("template", &template.name)
                    .with("type", &parent_type_name)
                    .with("expected", expected)
                    .with("actual", &req.type_path),
            ));
        }

        // level_index 由数据库触发器沿父链维护，直接复用父节点深度，
        // 避免创建每个节点时最多 10 次串行父链 SELECT；上限判断保持不变。
        if parent_level >= MAX_ORG_DEPTH as i32 {
            return Err(AppError::Validation(
                msg("server.organization.depth_exceeded").with("max", MAX_ORG_DEPTH),
            ));
        }

        let duplicate: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM organizations WHERE parent_id = $1 AND name = $2")
                .bind(parent_id)
                .bind(&req.name)
                .fetch_optional(&mut *tx)
                .await?;
        if duplicate.is_some() {
            return Err(AppError::Conflict(msg("server.organization.name_exists")));
        }

        (Some(parent_template_id), parent_level + 1)
    } else {
        // 根节点：必须指定 template_id，type_path 必须为 "0"
        let template_id = req.template_id.ok_or_else(|| {
            AppError::Validation(msg("server.organization.root_template_required"))
        })?;

        // 锁定模板行，与模板更新/删除互斥（同子节点路径的并发防护）
        let template_exists: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM org_templates WHERE id = $1 FOR UPDATE")
                .bind(template_id)
                .fetch_optional(&mut *tx)
                .await?;
        if template_exists.is_none() {
            return Err(AppError::NotFound(msg("server.org_template.not_found")));
        }

        if req.type_path != "0" {
            return Err(AppError::Validation(msg(
                "server.organization.root_type_path_invalid",
            )));
        }

        // 根节点同名查重（parent_id 为 NULL，应用层兜底；数据库侧由
        // UNIQUE NULLS NOT DISTINCT 约束保证并发安全）
        let duplicate: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM organizations WHERE parent_id IS NULL AND name = $1",
        )
        .bind(&req.name)
        .fetch_optional(&mut *tx)
        .await?;
        if duplicate.is_some() {
            return Err(AppError::Conflict(msg("server.organization.name_exists")));
        }

        (Some(template_id), 0i32)
    };

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO organizations (id, name, type_path, parent_id, description, template_id, level_index, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(&req.type_path)
    .bind(req.parent_id)
    .bind(&description)
    .bind(template_id)
    .bind(level_index)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发创建同名节点时由唯一约束兜底，映射为友好冲突错误
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.organization.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let org_type = resolve_org_type(
        &state.pool()?.get_conn(),
        &Organization {
            id,
            name: req.name.clone(),
            type_path: req.type_path.clone(),
            parent_id: req.parent_id,
            description: description.clone(),
            template_id,
            level_index,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;

    let details = serde_json::json!({
        "name": req.name,
        "type_path": req.type_path,
        "org_type": org_type,
        "parent_id": req.parent_id,
        "template_id": template_id,
        "level_index": level_index,
        "description": description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "organization",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        json!({
            "id": id,
            "name": req.name,
            "type_path": req.type_path,
            "org_type": org_type,
            "parent_id": req.parent_id,
            "description": description,
            "template_id": template_id,
            "level_index": level_index,
            "created_at": now,
            "updated_at": now,
        }),
        "server.organization.created",
    ))
}

/// PUT /api/resources/organizations/{id}：更新组织节点
///
/// 仅支持更新 name / description；type_path 由模板结构决定，请求携带且与存量
/// 不一致时 400（不做静默忽略）。同级重名 409、节点不存在 404。
pub async fn update_organization<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<OrganizationUpdate>,
) -> Result<Response, AppError> {
    if let Some(name) = &mut req.name {
        normalize_name(name);
    }
    req.validate()?;
    req.description = normalize_description_patch(req.description);

    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    let existing = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.organization.not_found")))?;

    if let Some(ref new_type_path) = req.type_path
        && new_type_path != &existing.type_path
    {
        return Err(AppError::Validation(msg(
            "server.organization.type_path_immutable",
        )));
    }

    // 改名同样禁止 '/'（与导入端口径一致：组织树以路径引用名称）
    if let Some(ref new_name) = req.name {
        if new_name.contains('/') {
            return Err(AppError::Validation(msg(
                "server.organization.validation.name_separator",
            )));
        }
        if new_name != &existing.name {
            let duplicate: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM organizations WHERE parent_id IS NOT DISTINCT FROM $1 AND name = $2 AND id != $3",
            )
            .bind(existing.parent_id)
            .bind(new_name)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if duplicate.is_some() {
                return Err(AppError::Conflict(msg("server.organization.name_exists")));
            }
        }
    }

    // 描述三态：缺省（None）保留旧值；null/空白串清空；非空文本覆盖。
    let now = Utc::now();

    sqlx::query(
        "UPDATE organizations SET
         name = COALESCE($1, name),
         description = CASE WHEN $2::boolean THEN $3::text ELSE description END,
         updated_at = $4
         WHERE id = $5",
    )
    .bind(&req.name)
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发重名兜底：同级重名预检与写入之间仍有窗口，唯一冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.organization.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let org = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let org_type = resolve_org_type(&state.pool()?.get_conn(), &org).await?;

    let details = serde_json::json!({
        "name": org.name,
        "type_path": org.type_path,
        "org_type": org_type,
        "parent_id": org.parent_id,
        "description": org.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "organization",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        json!({
            "id": org.id,
            "name": org.name,
            "type_path": org.type_path,
            "org_type": org_type,
            "parent_id": org.parent_id,
            "description": org.description,
            "template_id": org.template_id,
            "level_index": org.level_index,
            "created_at": org.created_at,
            "updated_at": org.updated_at,
        }),
        "server.organization.updated",
    ))
}

/// DELETE /api/resources/organizations/{id}：删除组织节点（不依赖级联销毁，
/// 改为删除前预检）：存在子组织、房间或挂靠员工 400、节点不存在 404。
pub async fn delete_organization<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    // 事务开始即锁目标组织行：员工创建及其他挂靠写入须使用同一父行锁，
    // 从而使下方依赖检查与 DELETE 对并发引用具有一致的串行化边界。
    let existing = lock_organization_for_update(&mut tx, id).await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }

    // 删除拦截只需判断是否存在，EXISTS 命中首行即停止；展示完整数量的
    // GET dependencies / 组织详情仍保留各自的 COUNT 查询。
    let has_children: bool = sqlx::query_scalar(CHILDREN_EXIST_SQL)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if has_children {
        return Err(AppError::Validation(
            msg("server.organization.has_children").with("count", "1+"),
        ));
    }

    let has_rooms: bool = sqlx::query_scalar(ROOMS_EXIST_SQL)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if has_rooms {
        return Err(AppError::Validation(
            msg("server.organization.has_rooms").with("count", "1+"),
        ));
    }

    // 员工外键为 ON DELETE CASCADE，必须显式拦截，避免静默销毁。
    // 上方子组织检查已通过，因此只需检查直属员工，无需递归收集子树。
    let has_employees: bool = sqlx::query_scalar(EMPLOYEES_EXIST_SQL)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if has_employees {
        return Err(AppError::Validation(
            msg("server.organization.has_employees").with("count", "1+"),
        ));
    }

    sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_delete_organization_error)?;

    tx.commit().await.map_err(map_delete_organization_error)?;

    let details = serde_json::json!({
        "organization_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "organization",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.organization.deleted"))
}

/// GET /api/resources/organizations/{id}/dependencies：删除组织节点前的
/// 关联资源预检（节点不存在 404；返回空数组表示无关联资源，可直接删除）。
/// 拦截口径与 delete_organization 一致：子组织、挂靠房间与员工。
pub async fn get_organization_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let org_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    if !org_exists {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }

    // 子组织：总数 + 名称抽样
    let child_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM organizations WHERE parent_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let children: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM organizations WHERE parent_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    // 挂靠房间：总数 + 名称抽样
    let room_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rooms WHERE org_id = $1")
        .bind(id)
        .fetch_one(&conn)
        .await?;
    let rooms: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM rooms WHERE org_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    // 挂靠员工：总数 + 姓名抽样（delete_organization 拦截 ON DELETE CASCADE 静默销毁）
    let employee_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM employees WHERE org_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let employees: Vec<DependencyItem> =
        sqlx::query("SELECT name FROM employees WHERE org_id = $1 ORDER BY name LIMIT $2")
            .bind(id)
            .bind(DEPENDENCY_ITEM_LIMIT)
            .fetch_all(&conn)
            .await?
            .into_iter()
            .map(|row| DependencyItem {
                name: row.get("name"),
                children: Vec::new(),
            })
            .collect();

    let nodes: Vec<DependencyNode> = [
        DependencyNode {
            kind: "organization".to_string(),
            count: child_count,
            items: children,
        },
        DependencyNode {
            kind: "room".to_string(),
            count: room_count,
            items: rooms,
        },
        DependencyNode {
            kind: "employee".to_string(),
            count: employee_count,
            items: employees,
        },
    ]
    .into_iter()
    .filter(|node| node.count > 0)
    .collect();

    Ok(foims_common::ok_json(
        nodes,
        "server.dependencies.retrieved",
    ))
}

/// GET /api/resources/organizations/{id}/allowed-child-types：按节点模板给出可新建的
/// 下级类型与层级，供组织树「添加下级」弹窗；节点不存在 404、节点未绑定模板或
/// 模板已缺失 400。
pub async fn get_allowed_child_types<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let org = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.organization.not_found")))?;

    let template_id = org
        .template_id
        .ok_or_else(|| AppError::Validation(msg("server.organization.template_missing")))?;

    let template: OrgTemplate = sqlx::query_as::<_, OrgTemplate>(
        "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM org_templates WHERE id = $1",
    )
    .bind(template_id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::Validation(msg("server.org_template.not_found")))?;

    let org_type = resolve_type_name(&template.levels, &org.type_path)?;
    let allowed_with_path = get_allowed_children_with_path(&template.levels, &org.type_path)?;
    let next_level = org.level_index + 1;
    let allowed: Vec<serde_json::Value> = allowed_with_path
        .iter()
        .map(|(type_name, path)| {
            json!({
                "type": type_name,
                "type_path": path,
                "label": type_name,
                "level_index": next_level
            })
        })
        .collect();

    let levels_map = template.levels.as_object();
    let type_count = levels_map.as_ref().map(|m| m.len()).unwrap_or(0);

    Ok(foims_common::ok_json(
        json!({
            "parent_id": id,
            "parent_name": org.name,
            "parent_type": org_type,
            "template_id": template_id,
            "template_name": template.name,
            "current_level_index": org.level_index,
            "type_count": type_count,
            "allowed_child_types": allowed
        }),
        "server.organization.allowed_child_types_fetched",
    ))
}

/// GET /api/resources/organizations/{id}/children：获取指定父节点的直接子节点列表
/// （按 created_at 升序），父节点不存在 404。
pub async fn get_children<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM organizations WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }

    let children = sqlx::query_as::<_, Organization>(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM organizations WHERE parent_id = $1 ORDER BY created_at ASC",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let items = resolve_org_list_types(&state, &children).await?;

    Ok(foims_common::ok_json(
        items,
        "server.organization.children_fetched",
    ))
}

// 内部辅助函数

/// 批量解析组织列表的 org_type
async fn resolve_org_list_types<P: DbProvider>(
    state: &Arc<P>,
    orgs: &[Organization],
) -> Result<Vec<serde_json::Value>, AppError> {
    let template_ids: Vec<Uuid> = orgs
        .iter()
        .filter_map(|org| org.template_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let template_levels_map =
        load_template_levels_batch(&state.pool()?.get_conn(), &template_ids).await?;

    // 先完整解析再构造响应：任一节点的模板/type_path 损坏都会使请求明确失败，
    // 避免返回一份看似成功但 org_type 已退化为路径的残缺清单。
    let org_types = resolve_org_types(orgs, &template_levels_map)?;
    let items = orgs
        .iter()
        .zip(org_types)
        .map(|(org, org_type)| {
            json!({
                "id": org.id,
                "name": org.name,
                "type_path": org.type_path,
                "org_type": org_type,
                "parent_id": org.parent_id,
                "description": org.description,
                "template_id": org.template_id,
                "level_index": org.level_index,
                "created_at": org.created_at,
                "updated_at": org.updated_at,
            })
        })
        .collect();

    Ok(items)
}

/// GET /api/resources/organizations/{id}/rooms：获取组织节点下（含全部下级组织）
/// 的房间摘要列表，节点不存在 404。
///
/// 房间是「组织 → 房间 → 工位/机柜/设备」链上的空间归属点，组织页看的是
/// 该节点整个子树的房间，故与 resources/rooms 的 org_id 过滤同取子树口径；
/// 摘要带直属组织名与子项计数，便于在同一列表里区分下级组织的房间。
pub async fn get_org_rooms<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM organizations WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool()?.get_conn())
        .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.organization.not_found")));
    }
    // 工位/机柜计数用 COUNT(DISTINCT ...) 防止两路 LEFT JOIN 互相放大
    let rooms = sqlx::query_as::<_, RoomSummary>(
        r"WITH RECURSIVE org_tree AS (
             SELECT id FROM organizations WHERE id = $1
             UNION ALL
             SELECT o.id FROM organizations o JOIN org_tree t ON o.parent_id = t.id
         )
         SELECT r.id, r.name, r.room_type,
                o.name AS org_name,
                COUNT(DISTINCT w.id) AS workstation_count,
                COUNT(DISTINCT c.id) AS cabinet_count
         FROM rooms r
         JOIN organizations o ON r.org_id = o.id
         LEFT JOIN workstations w ON w.room_id = r.id
         LEFT JOIN cabinets c ON c.room_id = r.id
         WHERE r.org_id IN (SELECT id FROM org_tree)
         GROUP BY r.id, r.name, r.room_type, o.id, o.name
         ORDER BY o.name, r.name",
    )
    .bind(id)
    .fetch_all(&state.pool()?.get_conn())
    .await?;
    Ok(foims_common::ok_json(
        rooms,
        "server.organization.rooms_fetched",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_tree_empty() {
        let tree = build_tree(&[], &HashMap::new()).expect("空树应构建成功");
        assert!(tree.is_empty());
    }

    #[test]
    fn test_build_tree_single_root() {
        let root = Organization {
            id: Uuid::new_v4(),
            name: "总部".to_string(),
            type_path: "0".to_string(),
            parent_id: None,
            description: None,
            template_id: None,
            level_index: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let levels = serde_json::json!({ "公司": [] });
        let template_id = Uuid::new_v4();
        let mut root = root;
        root.template_id = Some(template_id);
        let template_levels_map = HashMap::from([(template_id, levels)]);
        let tree = build_tree(std::slice::from_ref(&root), &template_levels_map)
            .expect("合法根节点应构建成功");
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "总部");
        assert!(tree[0].children.is_empty());
    }

    #[test]
    fn test_build_tree_with_children() {
        let root_id = Uuid::new_v4();
        let template_id = Uuid::new_v4();
        let root = Organization {
            id: root_id,
            name: "总部".to_string(),
            type_path: "0".to_string(),
            parent_id: None,
            description: None,
            template_id: Some(template_id),
            level_index: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let child1 = Organization {
            id: Uuid::new_v4(),
            name: "一号楼".to_string(),
            type_path: "0.0".to_string(),
            parent_id: Some(root_id),
            description: None,
            template_id: Some(template_id),
            level_index: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let child2 = Organization {
            id: Uuid::new_v4(),
            name: "二号楼".to_string(),
            type_path: "0.1".to_string(),
            parent_id: Some(root_id),
            description: None,
            template_id: Some(template_id),
            level_index: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        let levels =
            serde_json::json!({ "公司": ["一号楼", "二号楼"], "一号楼": [], "二号楼": [] });
        let template_levels_map = HashMap::from([(template_id, levels)]);
        let tree = build_tree(&[root, child1, child2], &template_levels_map)
            .expect("多兄弟节点应按索引正常解析");
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].children.len(), 2);
        assert!(
            tree[0]
                .children
                .iter()
                .any(|node| node.org_type == "一号楼")
        );
        assert!(
            tree[0]
                .children
                .iter()
                .any(|node| node.org_type == "二号楼")
        );
    }

    #[test]
    fn test_hierarchy_depth_limit() {
        const {
            assert!(MAX_ORG_DEPTH >= 5);
        }
    }

    #[test]
    fn test_child_type_path() {
        assert_eq!(child_type_path("0", 0), "0.0");
        assert_eq!(child_type_path("0", 1), "0.1");
        assert_eq!(child_type_path("0.1", 2), "0.1.2");
    }

    #[test]
    fn 名称与描述归一化() {
        let mut name = "  研发部\t".to_string();
        normalize_name(&mut name);
        assert_eq!(name, "研发部");
        assert_eq!(blank_to_none(Some("  ".to_string())), None);
        assert_eq!(
            blank_to_none(Some(" 描述 ".to_string())),
            Some("描述".to_string())
        );

        // 缺省、null、空串和文本分别保持更新 SQL 所需的三态语义。
        assert_eq!(normalize_description_patch(None), None);
        assert_eq!(normalize_description_patch(Some(None)), Some(None));
        assert_eq!(
            normalize_description_patch(Some(Some("  ".to_string()))),
            Some(None)
        );
        assert_eq!(
            normalize_description_patch(Some(Some(" 说明 ".to_string()))),
            Some(Some("说明".to_string()))
        );
    }

    #[test]
    fn 删除锁与存在性检查使用预期_sql() {
        assert!(LOCK_ORGANIZATION_SQL.contains("SELECT id FROM organizations"));
        assert!(LOCK_ORGANIZATION_SQL.contains("FOR UPDATE"));
        for sql in [CHILDREN_EXIST_SQL, ROOMS_EXIST_SQL, EMPLOYEES_EXIST_SQL] {
            assert!(sql.starts_with("SELECT EXISTS(SELECT 1 FROM"));
            assert!(!sql.contains("COUNT(*)"));
        }
        assert!(is_foreign_key_violation_code(Some("23503")));
        assert!(!is_foreign_key_violation_code(Some("23505")));
        assert!(!is_foreign_key_violation_code(None));
        assert_eq!(
            map_delete_organization_error(sqlx::Error::RowNotFound).status_code(),
            axum::http::StatusCode::NOT_FOUND
        );
    }
}
