//! 组织模板 levels/icons 的纯结构规则与类型名映射。

use foims_common::{AppError, msg};
use foims_models::OrgTemplate;

/// 校验存量 levels 并收集其中全部类型名（父类型 key 与子类型引用）。
/// 损坏的对象、children 或 child 一律报错，不能在 available-types 中静默遗漏。
pub(super) fn collect_level_type_names(
    template: &OrgTemplate,
) -> Result<std::collections::HashSet<String>, AppError> {
    foims_common::org_levels::validate_levels_mapping(&template.levels).map_err(|error| {
        AppError::Internal(
            error
                .with("template_id", template.id)
                .with("template", &template.name),
        )
    })?;

    let levels_map = template
        .levels
        .as_object()
        .ok_or_else(|| AppError::Internal(msg("server.org_template.levels_format_invalid")))?;
    let mut names = std::collections::HashSet::new();
    for (parent_type, children) in levels_map {
        names.insert(parent_type.clone());
        let children = children.as_array().ok_or_else(|| {
            AppError::Internal(
                msg("server.org_template.validation.children_not_array").with("name", parent_type),
            )
        })?;
        for child in children {
            let child_name = child.as_str().ok_or_else(|| {
                AppError::Internal(
                    msg("server.org_template.validation.child_not_string")
                        .with("name", parent_type),
                )
            })?;
            names.insert(child_name.to_string());
        }
    }
    Ok(names)
}

// levels 结构校验与 type_path 解析已收敛至 foims_common::org_levels 单点实现
//（API 端与 CSV 导入端共用同一业务契约），本文件只做调用与错误包装。

/// 校验 icons 映射格式
/// icons 格式: { "type_name": "🏢", ... }
/// key 必须存在于 levels 中，值必须是字符串
pub fn validate_icons_mapping(
    icons: &serde_json::Value,
    levels: &serde_json::Value,
) -> Result<(), AppError> {
    let icons_map = icons.as_object().ok_or_else(|| {
        AppError::Validation(msg("server.org_template.validation.icons_must_be_object"))
    })?;

    let levels_map = levels
        .as_object()
        .ok_or_else(|| AppError::Internal(msg("server.org_template.levels_format_invalid")))?;

    for (key, value) in icons_map {
        if !levels_map.contains_key(key) {
            return Err(AppError::Validation(
                msg("server.org_template.validation.icon_type_undefined").with("type", key),
            ));
        }
        let Some(icon_str) = value.as_str() else {
            return Err(AppError::Validation(
                msg("server.org_template.validation.icon_not_string").with("type", key),
            ));
        };
        // 图标值渲染进前端 innerHTML，仅允许图标 key / emoji 等纯文本，禁止 HTML 元字符
        let invalid = icon_str.len() > 20
            || icon_str
                .chars()
                .any(|c| matches!(c, '<' | '>' | '&' | '"' | '\'' | '`' | '=') || c.is_control());
        if invalid {
            return Err(AppError::Validation(
                msg("server.org_template.validation.icon_value_invalid").with("type", key),
            ));
        }
    }

    Ok(())
}

/// 按类型重命名映射重排 icons 键（重命名传播到图标），并清理新 levels 中不存在的悬空键
pub(super) fn remap_icons(
    icons: &serde_json::Value,
    mapping: Option<&std::collections::HashMap<String, String>>,
    new_levels: &serde_json::Value,
) -> serde_json::Value {
    let Some(levels_map) = new_levels.as_object() else {
        return serde_json::json!({});
    };

    let mut result = serde_json::Map::new();
    if let Some(icons_map) = icons.as_object() {
        for (type_name, icon) in icons_map {
            let new_name = mapping
                .and_then(|m| m.get(type_name))
                .map(String::as_str)
                .unwrap_or(type_name);
            if levels_map.contains_key(new_name) {
                result.insert(new_name.to_string(), icon.clone());
            }
        }
    }
    serde_json::Value::Object(result)
}

/// 计算两个 levels 之间的类型名称映射（old_name → new_name）
/// 仅在结构相同时有效；结构不同返回 None
pub fn compute_type_name_mapping(
    old_levels: &serde_json::Value,
    new_levels: &serde_json::Value,
) -> Option<std::collections::HashMap<String, String>> {
    let old_map = old_levels.as_object()?;
    let new_map = new_levels.as_object()?;

    if old_map.len() != new_map.len() {
        return None;
    }

    let old_root = foims_common::org_levels::find_root(old_map)?;
    let new_root = foims_common::org_levels::find_root(new_map)?;

    let mut mapping = std::collections::HashMap::new();

    fn collect_mapping(
        old_key: &str,
        old_map: &serde_json::Map<String, serde_json::Value>,
        new_key: &str,
        new_map: &serde_json::Map<String, serde_json::Value>,
        mapping: &mut std::collections::HashMap<String, String>,
    ) -> bool {
        mapping.insert(old_key.to_string(), new_key.to_string());

        let old_children = match old_map.get(old_key).and_then(|v| v.as_array()) {
            Some(c) => c,
            None => return false,
        };
        let new_children = match new_map.get(new_key).and_then(|v| v.as_array()) {
            Some(c) => c,
            None => return false,
        };

        if old_children.len() != new_children.len() {
            return false;
        }

        for (old_child, new_child) in old_children.iter().zip(new_children.iter()) {
            let old_child_str = match old_child.as_str() {
                Some(s) => s,
                None => return false,
            };
            let new_child_str = match new_child.as_str() {
                Some(s) => s,
                None => return false,
            };
            if !collect_mapping(old_child_str, old_map, new_child_str, new_map, mapping) {
                return false;
            }
        }
        true
    }

    if !collect_mapping(old_root, old_map, new_root, new_map, &mut mapping) {
        return None;
    }
    Some(mapping)
}

/// 从 levels 映射中获取指定类型的允许子级类型
pub fn get_allowed_children(
    levels: &serde_json::Value,
    type_str: &str,
) -> Result<Vec<String>, AppError> {
    let levels_map = levels
        .as_object()
        .ok_or_else(|| AppError::Internal(msg("server.org_template.levels_format_invalid")))?;

    let children = levels_map
        .get(type_str)
        .ok_or_else(|| {
            AppError::Validation(
                msg("server.org_template.validation.type_not_defined").with("type", type_str),
            )
        })?
        .as_array()
        .ok_or_else(|| AppError::Internal(msg("server.org_template.levels_format_invalid")))?;

    children
        .iter()
        .map(|c| {
            c.as_str()
                .map(String::from)
                .ok_or_else(|| AppError::Internal(msg("server.org_template.levels_format_invalid")))
        })
        .collect()
}
