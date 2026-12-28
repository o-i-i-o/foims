//! 组织模板 levels、父子模板继承与 type_path 校验。

use super::support::*;

/// 组织模板行结构校验：levels 走 `foims_common::org_levels` 的全仓库
/// 唯一校验实现（根唯一/子级类型已定义/环检测/深度上限），与 API 端
/// 天然同源，不合格整批回滚；错误消息沿用 `server.org_template.validation.*`。
pub(super) fn validate_template_levels(values: &ResolvedValues, row: &CsvRow) -> DataResult<()> {
    let Some(Some(levels_text)) = values.get("levels") else {
        // 缺省交由数据库 NOT NULL 约束报告
        return Ok(());
    };
    let levels: serde_json::Value = serde_json::from_str(levels_text).map_err(|e| {
        DataError::Validation(
            msg("server.import_export.field_invalid_json_detail")
                .with("table", "org_templates")
                .with("row", row.row_no)
                .with("column", "levels")
                .with("value", levels_text)
                .with("detail", e.to_string()),
        )
    })?;
    // 返回值（根类型名）仅供 API 端消费，导入路径只判定合法性
    foims_common::org_levels::validate_levels_mapping(&levels)
        .map(|_| ())
        .map_err(DataError::Validation)
}

/// 组织行 type_path 校验：在模板表导入完成后（同一事务内可见），
/// type_path 必须能被某个模板的 levels 解析（根锚点 0 + 逐级索引导航，
/// 与组织 API 端共用 `foims_common::org_levels` 同源规则），
/// 不可解析拒绝该行，避免存量节点在组织编辑接口持续报错。
pub(super) async fn validate_org_type_path(
    conn: &mut PgConnection,
    templates: &mut HashMap<String, serde_json::Value>,
    parents: &mut HashMap<String, (Option<String>, String, Option<String>)>,
    values: &mut ResolvedValues,
    row: &CsvRow,
) -> DataResult<()> {
    let type_path = match values.get("type_path").cloned().flatten() {
        Some(path) if !path.is_empty() => path,
        None if values.get("parent_id").cloned().flatten().is_none() => {
            // 根节点 type_path 有数据库默认值 "0"，缺省时显式补齐，
            // 同时保证后续模板解析使用同一值。
            values.insert("type_path".to_string(), Some("0".to_string()));
            "0".to_string()
        }
        _ => {
            return Err(DataError::Validation(
                msg("server.import_export.required_field_missing")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path"),
            ));
        }
    };
    let parent_id = values
        .get("parent_id")
        .cloned()
        .flatten()
        .unwrap_or_default();
    let explicit_template = values.get("template_id").cloned().flatten();

    // 根节点 type_path 只能为 "0"。新建根必须显式选择模板；更新既有根
    // 省略 template_name 时沿用库内模板，避免全量导出缺列场景误伤更新。
    if parent_id.is_empty() {
        if type_path != "0" {
            return Err(DataError::Validation(
                msg("server.organization.root_type_path_invalid")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path")
                    .with("value", &type_path),
            ));
        }
        if explicit_template.is_none() {
            let name = values.get("name").cloned().flatten().unwrap_or_default();
            let existing_template: Option<Option<String>> = sqlx::query_scalar(
                "SELECT template_id::text FROM organizations \
                 WHERE parent_id IS NULL AND name = $1",
            )
            .bind(&name)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
            match existing_template {
                Some(Some(template_id)) => {
                    values.insert("template_id".to_string(), Some(template_id));
                }
                Some(None) | None => {
                    validate_root_org(None, &type_path).map_err(|message| {
                        DataError::Validation(
                            message
                                .with("table", "organizations")
                                .with("row", row.row_no),
                        )
                    })?;
                }
            }
        }
    }

    // 父组织上下文只查一次；父节点可能是本事务先前导入的行。
    if !parent_id.is_empty() && !parents.contains_key(&parent_id) {
        let parent = sqlx::query_as::<_, (Option<String>, String, Option<String>)>(
            "SELECT template_id::text, type_path, description FROM organizations WHERE id = $1::uuid",
        )
        .bind(&parent_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(DataError::from)?;
        if let Some(parent) = parent {
            parents.insert(parent_id.clone(), parent);
        }
    }
    let parent = parents.get(&parent_id).cloned();
    if !parent_id.is_empty() {
        let Some((parent_template, parent_path, _)) = parent else {
            // 父引用不存在时由外键/引用解析给出错误，这里不重复报。
            return Ok(());
        };
        let Some(parent_template) = parent_template else {
            return Err(DataError::Validation(
                msg("server.organization.parent_template_missing")
                    .with("table", "organizations")
                    .with("row", row.row_no),
            ));
        };
        if let Err(message) = inherit_child_template(explicit_template.as_deref(), &parent_template)
        {
            return Err(DataError::Validation(
                message
                    .with("table", "organizations")
                    .with("row", row.row_no),
            ));
        }
        // API 强制子节点继承父模板；CSV 省略 template_name 时自动补齐。
        values.insert("template_id".to_string(), Some(parent_template.clone()));
        let levels = load_org_template(conn, templates, &parent_template).await?;
        let parent_type = foims_common::org_levels::resolve_type_name(&levels, &parent_path)
            .map_err(|_| {
                DataError::Validation(
                    msg("server.import_export.template_unresolved")
                        .with("table", "organizations")
                        .with("row", row.row_no)
                        .with("column", "parent_path")
                        .with("value", &parent_path),
                )
            })?;
        let expected = allowed_child_paths(&levels, &parent_type, &parent_path);
        if !expected.contains(&type_path) {
            return Err(DataError::Validation(
                msg("server.organization.type_path_mismatch")
                    .with("table", "organizations")
                    .with("row", row.row_no)
                    .with("column", "type_path")
                    .with("type", parent_type)
                    .with("expected", expected.join("、"))
                    .with("actual", &type_path),
            ));
        }
    }

    // 最终按本行实际模板验证路径可解析，阻止跨模板或越界索引。
    let Some(template_id) = values.get("template_id").cloned().flatten() else {
        return Ok(());
    };
    let levels = load_org_template(conn, templates, &template_id).await?;
    if foims_common::org_levels::resolve_type_name(&levels, &type_path).is_err() {
        return Err(DataError::Validation(
            msg("server.import_export.template_unresolved")
                .with("table", "organizations")
                .with("row", row.row_no)
                .with("column", "type_path")
                .with("value", type_path),
        ));
    }
    Ok(())
}

/// 根组织必须显式指定模板且 type_path 为 "0"。
pub(super) fn validate_root_org(
    template_id: Option<&str>,
    type_path: &str,
) -> Result<(), foims_common::AppMessage> {
    if template_id.is_none() {
        return Err(
            msg("server.organization.root_template_required").with("column", "template_name")
        );
    }
    if type_path != "0" {
        return Err(msg("server.organization.root_type_path_invalid")
            .with("column", "type_path")
            .with("value", type_path));
    }
    Ok(())
}

/// 子节点模板必须继承父模板；返回最终应写入的模板 id。
pub(super) fn inherit_child_template(
    explicit: Option<&str>,
    parent_template: &str,
) -> Result<String, foims_common::AppMessage> {
    if let Some(explicit) = explicit
        && explicit != parent_template
    {
        return Err(msg("server.organization.type_path_mismatch")
            .with("column", "template_name")
            .with("actual", explicit));
    }
    Ok(parent_template.to_string())
}

/// 按模板中父类型的子级顺序计算 API 允许的直接子路径。
pub(super) fn allowed_child_paths(
    levels: &serde_json::Value,
    parent_type: &str,
    parent_path: &str,
) -> Vec<String> {
    levels
        .as_object()
        .and_then(|map| map.get(parent_type))
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .enumerate()
                .map(|(index, _)| format!("{parent_path}.{index}"))
                .collect()
        })
        .unwrap_or_default()
}

/// 读取并缓存单个组织模板的 levels，数据库错误原样传播。
pub(super) async fn load_org_template(
    conn: &mut PgConnection,
    cache: &mut HashMap<String, serde_json::Value>,
    template_id: &str,
) -> DataResult<serde_json::Value> {
    if let Some(levels) = cache.get(template_id) {
        return Ok(levels.clone());
    }
    let levels = sqlx::query_scalar::<_, serde_json::Value>(
        "SELECT levels FROM org_templates WHERE id = $1::uuid",
    )
    .bind(template_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(DataError::from)?
    .ok_or_else(|| {
        DataError::Validation(msg("server.org_template.not_found").with("id", template_id))
    })?;
    cache.insert(template_id.to_string(), levels.clone());
    Ok(levels)
}
