use super::*;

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
