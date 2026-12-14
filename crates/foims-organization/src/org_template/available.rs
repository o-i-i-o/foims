use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use foims_common::{AppError, DbProvider};
use foims_models::OrgTemplate;
use serde_json::json;

use super::levels::collect_level_type_names;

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
