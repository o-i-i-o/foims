use super::*;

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
    let root_scope = match query.get("root_only").map(String::as_str) {
        Some("true" | "1") => RootScope::RootsOnly,
        _ => RootScope::AllNodes,
    };

    // 两个筛选条件语义互斥，同时传入时明确报错而非静默忽略 root_only
    if parent_id.is_some() && root_scope == RootScope::RootsOnly {
        return Err(AppError::Validation(msg(
            "server.organization.parent_root_only_conflict",
        )));
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RootScope {
        AllNodes,
        RootsOnly,
    }

    fn build_where_clause(
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
        search: &str,
        parent_id: Option<Uuid>,
        root_scope: RootScope,
    ) {
        let root_only = root_scope == RootScope::RootsOnly;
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
    build_where_clause(&mut count_qb, &search, parent_id, root_scope);

    let total: i64 = count_qb
        .build_query_scalar()
        .persistent(false)
        .fetch_one(&state.pool()?.get_conn())
        .await?;

    let mut list_qb = sqlx::QueryBuilder::new(
        "SELECT id, name, type_path, parent_id, description, template_id, level_index, \
         created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ FROM organizations",
    );
    build_where_clause(&mut list_qb, &search, parent_id, root_scope);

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
pub(super) fn build_tree(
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
