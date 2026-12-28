//! 设备模板台账：模板为设备创建提供预填属性（名称/类型/品牌/型号），
//! 名称全局唯一，被设备引用时禁止删除。

use axum::extract::{Path, State};
use axum::response::Response;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::{AppError, msg};
use foims_models::{DeviceTemplate, DeviceTemplateSummary, UpdateDeviceTemplateRequest};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

/// 设备创建/改挂与模板删除共用的模板行锁；批量导入可一次传入多个 id。
/// SQL 按 id 排序加锁，避免多模板批次交叉等待。
pub async fn lock_device_template_rows(
    conn: &mut sqlx::PgConnection,
    template_ids: &[Uuid],
) -> Result<(), AppError> {
    if template_ids.is_empty() {
        return Ok(());
    }
    sqlx::query("SELECT id FROM device_templates WHERE id = ANY($1) ORDER BY id FOR UPDATE")
        .bind(template_ids)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// GET /api/resources/device-templates：列出全部模板摘要（不分页，按 created_at
/// 升序，响应只含 id/名称/类型/品牌/型号）。
pub async fn get_device_templates<P: DbProvider>(
    State(state): State<Arc<P>>,
) -> Result<Response, AppError> {
    let templates = sqlx::query_as::<_, DeviceTemplateSummary>(
        "SELECT id, name, device_type, brand, model FROM device_templates ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool()?.get_conn())
    .await?;

    Ok(foims_common::ok_json(
        json!({ "items": templates }),
        "server.device_template.list_retrieved",
    ))
}

/// GET /api/resources/device-templates/{id}：获取单个模板全字段，不存在 404。
pub async fn get_device_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let template = sqlx::query_as::<_, DeviceTemplate>(
        "SELECT id, name, device_type, brand, model, description, created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
         FROM device_templates WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.device_template.not_found")))?;

    Ok(foims_common::ok_json(
        template,
        "server.device_template.fetched",
    ))
}

/// DELETE /api/resources/device-templates/{id}：删除模板（不存在 404；被设备
/// 引用时 400 并附引用台数，存在检查与删除同事务）。
pub async fn delete_device_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    let mut tx = state.pool()?.get_conn().begin().await?;

    // 设备创建/改挂也锁模板行：等待期间的新引用会在本事务 COUNT 中可见，
    // 从而避免 COUNT=0 后被 ON DELETE SET NULL 静默解绑。
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM device_templates WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.device_template.not_found")));
    }

    let usage_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE template_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if usage_count > 0 {
        return Err(AppError::Validation(
            msg("server.device_template.in_use").with("count", usage_count),
        ));
    }

    sqlx::query("DELETE FROM device_templates WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let details = serde_json::json!({ "template_id": id.to_string() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "device_template",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.device_template.deleted"))
}

/// PUT /api/resources/device-templates/{id}：全量更新模板（`device_type` 走与
/// 创建路径同一白名单；不存在 404，类型越界或 brand/model/description 超列宽
/// 400，重名 409；预检、写入与并发兜底同事务）。
pub async fn update_device_template<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<UpdateDeviceTemplateRequest>,
) -> Result<Response, AppError> {
    req.validate()?;

    // device_type 与 create 路径一致：走白名单校验（模型仅有长度校验）
    super::validate_device_type(&req.device_type)?;

    // brand/model 对齐 DB 列宽（50/100）；description 为业务约束的 255
    // 字符上限（DB 列 TEXT 不限宽），超长拒绝
    if let Some(brand) = &req.brand
        && brand.chars().count() > 50
    {
        return Err(AppError::Validation(msg(
            "server.device.validation.brand_length",
        )));
    }
    if let Some(model) = &req.model
        && model.chars().count() > 100
    {
        return Err(AppError::Validation(msg(
            "server.device.validation.model_length",
        )));
    }
    if let Some(description) = &req.description
        && description.chars().count() > 255
    {
        return Err(AppError::Validation(msg(
            "server.common.validation.description_length",
        )));
    }

    // 预检与写入放同一事务：该路径是设备模板唯一不在事务内的更新入口，
    // 与 create 路径对齐，消除预检-写入窗口
    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM device_templates WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if existing.is_none() {
        return Err(AppError::NotFound(msg("server.device_template.not_found")));
    }

    let name_conflict: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM device_templates WHERE name = $1 AND id != $2)",
    )
    .bind(&req.name)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if name_conflict {
        return Err(AppError::Conflict(msg(
            "server.device_template.name_exists",
        )));
    }

    sqlx::query(
        "UPDATE device_templates SET name = $1, device_type = $2, brand = $3, model = $4, description = $5, updated_at = NOW() WHERE id = $6",
    )
    .bind(&req.name)
    .bind(&req.device_type)
    .bind(&req.brand)
    .bind(&req.model)
    .bind(&req.description)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        // 并发重名兜底：device_templates.name 唯一冲突映射为 409
        if let sqlx::Error::Database(ref db_err) = e
            && db_err.is_unique_violation()
        {
            return AppError::Conflict(msg("server.device_template.name_exists"));
        }
        AppError::from(e)
    })?;

    tx.commit().await?;

    let details = serde_json::json!({ "template_id": id.to_string(), "name": req.name });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "device_template",
        Some(&id),
        &details,
    )
    .await;

    Ok(foims_common::ok_json((), "server.device_template.updated"))
}
