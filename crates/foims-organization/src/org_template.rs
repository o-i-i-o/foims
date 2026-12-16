//! 组织类型模板管理；levels 结构规则位于 `levels` 子模块。

mod levels;

pub use levels::{compute_type_name_mapping, get_allowed_children, validate_icons_mapping};

use axum::extract::{Path, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::{AppError, AppJson, DbProvider, msg};
use foims_models::{OrgTemplate, OrgTemplateCreate, OrgTemplateSummary, OrgTemplateUpdate};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

use crate::organization::normalize_name;
use levels::{collect_level_type_names, remap_icons};

/// GET /api/resources/org-templates/available-types：汇总全部模板中可选的组织类型
/// 配置，供新建组织时选类型；icons 结构或取值非法 400，存量 levels 数据损坏 500。
pub async fn get_available_org_types<P: DbProvider>(
    State(state): State<Arc<P>>,
) -> Result<Response, AppError> {
    let templates: Vec<OrgTemplate> = sqlx::query_as(
        "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM org_templates ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    let mut all_types: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut all_icons: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();

    for template in &templates {
        // 存量模板必须满足完整 levels 契约；遇到损坏数据直接返回 Internal，
        // 防止保存新模板时拿到一份静默缺少类型的 available-types 清单。
        all_types.extend(collect_level_type_names(template)?);

        if let Some(icons_obj) = template.icons.as_object() {
            for (type_name, icon) in icons_obj {
                all_icons.insert(type_name.clone(), icon.clone());
            }
        }
    }

    let types: Vec<String> = all_types.into_iter().collect();
    let icons = serde_json::Value::Object(all_icons);

    Ok(foims_common::ok_json(
        json!({
            "types": types,
            "icons": icons
        }),
        "server.org_template.types_fetched",
    ))
}

/// GET /api/resources/org-templates：列出全部模板（不分页，按 created_at 升序，
/// 响应为摘要视图：id/名称/levels/icons/描述）。
pub async fn get_org_templates<P: DbProvider>(
    State(state): State<Arc<P>>,
) -> Result<Response, AppError> {
    let templates = sqlx::query_as::<_, OrgTemplateSummary>(
        "SELECT id, name, levels, icons, description FROM org_templates ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        json!({ "items": templates }),
        "server.org_template.list_fetched",
    ))
}

/// GET /api/resources/org-templates/{id}：获取单个模板全字段，不存在 404。
pub async fn get_org_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let template = sqlx::query_as::<_, OrgTemplate>(
        "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM org_templates WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.org_template.not_found")))?;

    Ok(foims_common::ok_json(
        template,
        "server.org_template.fetched",
    ))
}

/// POST /api/resources/org-templates：创建组织模板（校验 levels 结构与 icons 格式；
/// 模板名冲突返回 409）。
pub async fn create_org_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<OrgTemplateCreate>,
) -> Result<Response, AppError> {
    normalize_name(&mut req.name);
    req.validate()?;

    // 校验 levels 映射格式（返回值仅用于校验，无需保留）
    foims_common::org_levels::validate_levels_mapping(&req.levels).map_err(AppError::Validation)?;

    let icons = req.icons.clone().unwrap_or_else(|| serde_json::json!({}));
    validate_icons_mapping(&icons, &req.levels)?;

    let id = Uuid::new_v4();
    let now = Utc::now();
    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    sqlx::query(
        "INSERT INTO org_templates (id, name, levels, icons, description, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(&req.name)
    .bind(&req.levels)
    .bind(&icons)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.org_template.already_exists"));
        }
        AppError::from(e)
    })?;
    tx.commit().await?;

    let template = OrgTemplate {
        id,
        name: req.name.clone(),
        levels: req.levels.clone(),
        icons,
        description: req.description.clone(),
        created_at: now,
        updated_at: now,
    };

    let details = serde_json::json!({
        "name": template.name,
        "levels": template.levels,
        "description": template.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "org_template",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        template,
        "server.org_template.created",
    ))
}

/// 在用模板 levels 变更的存量路径兼容校验。
///
/// 返回结构一致时的类型重命名映射，供 API 同步迁移图标。CSV 导入在更新前
/// 保存旧 levels，并在全部组织行写入后调用同一函数，避免两套判定漂移。
pub async fn validate_in_use_levels_compatibility(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    old_levels: &serde_json::Value,
    new_levels: Option<&serde_json::Value>,
) -> Result<Option<std::collections::HashMap<String, String>>, AppError> {
    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM organizations WHERE template_id = $1")
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
    let Some(new_levels) = new_levels else {
        return Ok(None);
    };
    if usage_count == 0 || new_levels == old_levels {
        return Ok(None);
    }

    // 1) 结构一致时仅允许“真重命名”，旧类型名必须彻底消失；交换名称或
    //    调换子级顺序会使索引型 type_path 静默指向另一类型。
    // 2) 结构变化时逐个核对存量路径解析出的类型名保持不变。
    if let Some(mapping) = compute_type_name_mapping(old_levels, new_levels) {
        let new_names: std::collections::HashSet<&str> = new_levels
            .as_object()
            .map(|m| m.keys().map(String::as_str).collect())
            .unwrap_or_default();
        for (old_name, new_name) in &mapping {
            if old_name != new_name && new_names.contains(old_name.as_str()) {
                return Err(AppError::Validation(
                    msg("server.org_template.in_use_swap_forbidden")
                        .with("count", usage_count)
                        .with("name", old_name),
                ));
            }
        }
        return Ok(Some(mapping));
    }

    let node_paths: Vec<String> =
        sqlx::query_scalar("SELECT type_path FROM organizations WHERE template_id = $1")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
    for path in &node_paths {
        let old_name = foims_common::org_levels::resolve_type_name(old_levels, path)?;
        let new_name = foims_common::org_levels::resolve_type_name(new_levels, path);
        if !matches!(new_name, Ok(name) if name == old_name) {
            return Err(AppError::Validation(
                msg("server.org_template.in_use_path_broken")
                    .with("count", usage_count)
                    .with("name", old_name),
            ));
        }
    }
    Ok(None)
}

/// CSV 收尾：`original_levels` 必须是本批任何模板更新前的快照。
pub async fn validate_imported_template_paths(
    conn: &mut sqlx::PgConnection,
    original_levels: &std::collections::HashMap<Uuid, serde_json::Value>,
) -> Result<(), AppError> {
    for (id, old_levels) in original_levels {
        let current: Option<serde_json::Value> =
            sqlx::query_scalar("SELECT levels FROM org_templates WHERE id = $1")
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(new_levels) = current {
            validate_in_use_levels_compatibility(conn, *id, old_levels, Some(&new_levels)).await?;
        }
    }
    Ok(())
}

/// PUT /api/resources/org-templates/{id}：更新组织模板（事务锁行与组织创建/删除
/// 互斥；在用模板的 levels 变更不得改变存量节点类型语义）：破坏存量语义 400、
/// 模板不存在 404、名称冲突 409。
pub async fn update_org_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(mut req): AppJson<OrgTemplateUpdate>,
) -> Result<Response, AppError> {
    if let Some(name) = &mut req.name {
        normalize_name(name);
    }
    req.validate()?;

    if let Some(ref levels_val) = req.levels {
        foims_common::org_levels::validate_levels_mapping(levels_val)
            .map_err(AppError::Validation)?;
    }

    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    // FOR UPDATE 锁定模板行，与 create_organization 的模板读取互斥：
    // 组织创建基于旧 levels 校验 type_path 期间，本事务的 levels 更新
    // 无法提交，反之亦然，避免存量节点在新模板下无法解析（TOCTOU）
    let existing = sqlx::query_as::<_, OrgTemplate>(
        "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM org_templates WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.org_template.not_found")))?;

    let rename_mapping =
        validate_in_use_levels_compatibility(&mut tx, id, &existing.levels, req.levels.as_ref())
            .await?;

    // 计算更新后的 icons：请求值优先；未传时按重命名映射重排现有键（重命名传播到图标），
    // 并清理新 levels 中不存在的悬空键（避免仅改 levels 时旧图标键无限累积）
    let effective_levels = req
        .levels
        .clone()
        .unwrap_or_else(|| existing.levels.clone());
    let effective_icons = match &req.icons {
        Some(icons_val) => icons_val.clone(),
        None => remap_icons(&existing.icons, rename_mapping.as_ref(), &effective_levels),
    };
    validate_icons_mapping(&effective_icons, &effective_levels)?;

    let now = Utc::now();

    sqlx::query(
        "UPDATE org_templates SET
         name = COALESCE($1, name),
         levels = COALESCE($2, levels),
         icons = $3,
         description = CASE WHEN $4::boolean THEN $5::text ELSE description END,
         updated_at = $6
         WHERE id = $7",
    )
    .bind(&req.name)
    .bind(&req.levels)
    .bind(&effective_icons)
    .bind(req.description.is_some())
    .bind(req.description.flatten())
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db_err) = &e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.org_template.already_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let template = sqlx::query_as::<_, OrgTemplate>(
        "SELECT id, name, levels, icons, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM org_templates WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool()?.get_conn())
    .await?;

    let details = serde_json::json!({
        "name": template.name,
        "levels": template.levels,
        "description": template.description
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "org_template",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        template,
        "server.org_template.updated",
    ))
}

/// DELETE /api/resources/org-templates/{id}：删除组织模板（不存在 404；被组织节点
/// 引用时 400，避免存量节点失去类型定义）。
pub async fn delete_org_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;
    foims_common::db::acquire_organization_path_write_lock(&mut tx).await?;

    // FOR UPDATE 锁定模板行，与 create_organization / update_org_template
    // 的模板行锁互斥：引用计数检查与删除在同一锁持有期内完成，并发新增
    // 的引用（其插入需等待本锁）必然提交在本事务 COUNT 之后而被拦截，
    // 消除"检查-删除"之间的 TOCTOU 窗口
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM org_templates WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.org_template.not_found")));
    }

    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM organizations WHERE template_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if usage_count > 0 {
        return Err(AppError::Validation(
            msg("server.org_template.in_use_delete_forbidden").with("count", usage_count),
        ));
    }

    sqlx::query("DELETE FROM org_templates WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let details = serde_json::json!({ "template_id": id.to_string() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "org_template",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.org_template.deleted"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_remap_icons_renames_and_prunes() {
        let old_levels = serde_json::json!({ "公司": ["楼号"], "楼号": [] });
        let new_levels = serde_json::json!({ "园区": ["楼号"], "楼号": [] });
        let icons = serde_json::json!({ "公司": "🏠", "楼号": "🏫", "已删除类型": "📦" });

        let mapping = compute_type_name_mapping(&old_levels, &new_levels);
        assert!(mapping.is_some());
        let remapped = remap_icons(&icons, mapping.as_ref(), &new_levels);

        // 公司 → 园区（重命名传播），楼号保留，已删除类型被清理
        assert_eq!(remapped, serde_json::json!({ "园区": "🏠", "楼号": "🏫" }));
    }

    #[test]
    fn test_remap_icons_without_mapping_prunes_only() {
        let levels = serde_json::json!({ "公司": ["楼号"], "楼号": [] });
        let icons = serde_json::json!({ "公司": "🏠", "楼号": "🏫", "悬空": "📦" });

        let result = remap_icons(&icons, None, &levels);
        assert_eq!(result, serde_json::json!({ "公司": "🏠", "楼号": "🏫" }));
    }

    #[test]
    fn test_compute_mapping_detects_structure_change() {
        let old_levels = serde_json::json!({ "a": ["b", "c"], "b": [], "c": [] });
        let added = serde_json::json!({ "a": ["b", "c", "d"], "b": [], "c": [], "d": [] });
        assert!(compute_type_name_mapping(&old_levels, &added).is_none());
    }

    fn template_with_levels(levels: serde_json::Value) -> OrgTemplate {
        OrgTemplate {
            id: Uuid::new_v4(),
            name: "测试模板".to_string(),
            levels,
            icons: serde_json::json!({}),
            description: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn available_types_完整收集正常多类型() {
        let template = template_with_levels(serde_json::json!({
            "公司": ["部门", "科室"],
            "部门": [],
            "科室": []
        }));
        let names = collect_level_type_names(&template).expect("合法 levels 应可解析");
        assert!(names.contains("公司"));
        assert!(names.contains("部门"));
        assert!(names.contains("科室"));
    }

    #[test]
    fn available_types_损坏_levels_明确报错() {
        // children 不是数组：旧实现会跳过该父类型并返回残缺清单。
        let template = template_with_levels(serde_json::json!({ "公司": null }));
        assert!(collect_level_type_names(&template).is_err());

        // child 不是字符串：旧实现会静默忽略该子类型。
        let template = template_with_levels(serde_json::json!({
            "公司": [1],
            "1": []
        }));
        assert!(collect_level_type_names(&template).is_err());

        // levels 根本不是对象。
        let template = template_with_levels(serde_json::json!([]));
        assert!(collect_level_type_names(&template).is_err());
    }
}
