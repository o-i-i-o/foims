//! 数据库级操作接口（创建/导入/备份/清空）。

use std::sync::Arc;

use axum::extract::{Json, Multipart, State};
use axum::response::Response;
use foims_common::msg;
use sqlx::PgPool;
use std::path::PathBuf;
use uuid::Uuid;

use super::acquire_database_operation_lock;
use crate::check::{has_application_data, validate_table_columns};
use crate::connection::ensure_database_and_schema;
use crate::context::InitContext;
use crate::error::InitError;
use crate::operations::{backup_database, create_database, drop_all_tables, drop_database};
use crate::schema::create_tables;
use crate::types::{CreateDatabaseRequest, CreateDatabaseResponse};
use crate::utils::PgPassFile;
use crate::verification::verify_code;
use foims_common::ok_json;

/// 备份并删除现有数据库（有数据时先备份），为重建做准备。
///
/// 返回备份文件名（不含目录，未发生备份时为 `None`）：API 响应不应
/// 泄漏服务器文件系统绝对路径，完整路径仅入日志（backup_created）。
async fn backup_and_drop_for_rebuild(ctx: &InitContext) -> Result<Option<String>, InitError> {
    let db_config = ctx.db_config();
    let pool = match ensure_database_and_schema(&db_config).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    // fail-fast：查询异常必须中止而非当作"无数据"跳过备份直接删库
    let has_data = has_application_data(&pool).await?;

    if has_data {
        foims_common::log_info!("log.init.db.not_empty_backing_up");
        let backup_file = match backup_database(&db_config).await {
            Ok(file) => {
                foims_common::log_info!("log.init.db.backup_done_dropping");
                Some(file)
            }
            Err(e) => {
                return Err(InitError::Internal(e));
            }
        };

        drop(pool);

        if let Err(e) = drop_database(&db_config).await {
            return Err(InitError::Internal(e));
        }

        // 仅回传文件名：绝对路径暴露服务器目录结构，前端只做展示。
        // has_data 分支中备份必已发生，此处 None 仅在路径无法解析出
        // 文件名时出现（异常路径，退化为不回传）
        let backup_name = backup_file
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .map(|s| s.to_string_lossy().into_owned());
        Ok(backup_name)
    } else {
        drop(pool);

        // 密码做 URL 编码后再拼连接串：含 @ : / 等字符时裸拼会导致连接失败（I-8）
        let postgres_url = crate::utils::build_pg_url(&db_config, "postgres");
        let postgres_pool = match PgPool::connect(&postgres_url).await {
            Ok(p) => p,
            Err(e) => {
                return Err(InitError::Internal(
                    msg("server.init.db.pgsql_connect_failed").with("error", e),
                ));
            }
        };

        let db_exists: bool =
            match sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(&db_config.database)
                .fetch_one(&postgres_pool)
                .await
            {
                Ok(exists) => exists,
                Err(e) => {
                    return Err(InitError::Internal(
                        msg("server.init.db.check_failed").with("error", e),
                    ));
                }
            };

        if db_exists {
            foims_common::log_info!("log.init.db.empty_db_recreating");
            if let Err(e) = drop_database(&db_config).await {
                return Err(InitError::Internal(e));
            }
        }

        Ok(None)
    }
}

/// 重建数据库并建表（备份与删库由 [`backup_and_drop_for_rebuild`] 完成），
/// 返回指向新库的连接池。
async fn recreate_database_with_tables(ctx: &InitContext) -> Result<PgPool, InitError> {
    let db_config = ctx.db_config();
    if let Err(e) = create_database(&db_config).await {
        return Err(InitError::Internal(e));
    }

    let pool = match ensure_database_and_schema(&db_config).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    if let Err(e) = create_tables(&pool).await {
        return Err(InitError::Internal(
            msg("server.init.db.create_tables_failed").with("error", e),
        ));
    }

    // 全新建库也必须核对当前代码要求的列、列宽和非空契约，避免 DDL
    // 漏同步时把残缺结构当作创建成功。
    if let Err(e) = validate_table_columns(&pool).await {
        return Err(InitError::Validation(e));
    }

    Ok(pool)
}

/// POST /api/init/db/create（与 POST /api/init/db/import 为同一处理函数）：
/// 备份现有库后重建并建表（仅 init 模式开放，关闭时 403；验证码失败
/// 400；备份、删库或建表失败 500；响应回传备份文件名，不含目录）。
pub async fn create_database_api(
    State(ctx): State<Arc<InitContext>>,
    Json(req): Json<CreateDatabaseRequest>,
) -> Result<Response, InitError> {
    if !ctx.init_enabled() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }

    if let Err(e) = verify_code(&req.verification) {
        return Err(InitError::Validation(e));
    }

    // 验证码消费后再等待锁：等待期间不持有验证码相关资源；守卫绑定到
    // 函数作用域，覆盖备份、删建库、建表及结构校验，helper 不得提前释放。
    let _database_operation_guard = acquire_database_operation_lock().await;

    let backup_file = backup_and_drop_for_rebuild(&ctx).await?;

    recreate_database_with_tables(&ctx).await?;

    foims_common::log_info!("log.init.db.database_created");
    Ok(ok_json(
        CreateDatabaseResponse {
            backup_file,
            message: "server.init.db.created".to_string(),
        },
        "server.init.db.created",
    ))
}

/// 上传 SQL 临时文件的清理守卫：无论处理成败（含提前返回错误），
/// 作用域结束时删除落盘文件，避免 /tmp/foims_import 无限累积
struct TempSqlFile {
    path: PathBuf,
}

impl Drop for TempSqlFile {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            foims_common::log_warn!("log.init.db.temp_file_remove_failed", error = e);
        }
    }
}

/// POST /api/init/db/import-file：上传 SQL 文件恢复数据库（multipart 含
/// verification 与 sql_file；仅 init 模式开放，关闭时 403；缺字段、超
/// 50MB 上限或验证码失败 400；备份/删库/psql 导入失败 500，导入后必需
/// 列校验不符同样 400）。
pub async fn import_database_from_file(
    State(ctx): State<Arc<InitContext>>,
    mut payload: Multipart,
) -> Result<Response, InitError> {
    if !ctx.init_enabled() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }

    let mut verification_code: Option<String> = None;
    // 守卫先占位：任何提前返回（校验失败/字段缺失）都不遗留临时文件
    let mut temp_file: Option<TempSqlFile> = None;

    tokio::fs::create_dir_all("/tmp/foims_import")
        .await
        .map_err(|e| {
            InitError::Internal(msg("server.init.db.temp_dir_create_failed").with("error", e))
        })?;

    const VERIFICATION_MAX: usize = 10 * 1024 * 1024;
    // 与路由层 DefaultBodyLimit::max(50MB) 及 nginx client_max_body_size 50m
    // 保持一致：常量再放宽也无法到达，反而让用户在上传到 100MB 时才
    // 被中间层以晦涩的 413 拒绝
    const SQL_FILE_MAX: usize = 50 * 1024 * 1024;

    while let Some(mut field) = payload.next_field().await.map_err(|e| {
        InitError::Validation(msg("server.init.db.file_read_failed").with("error", e))
    })? {
        let field_name = field.name().unwrap_or("").to_string();

        if field_name == "verification" {
            let data = field.bytes().await.map_err(|e| {
                InitError::Validation(msg("server.init.db.file_read_failed").with("error", e))
            })?;
            if data.len() > VERIFICATION_MAX {
                return Err(InitError::Validation(msg(
                    "server.init.db.verification_field_too_large",
                )));
            }
            verification_code = Some(String::from_utf8_lossy(&data).to_string());
        } else if field_name == "sql_file" {
            let mut data = Vec::new();
            while let Some(chunk) = field.chunk().await.map_err(|e| {
                InitError::Validation(msg("server.init.db.file_read_failed").with("error", e))
            })? {
                data.extend_from_slice(&chunk);
                if data.len() > SQL_FILE_MAX {
                    return Err(InitError::Validation(msg(
                        "server.init.db.sql_file_too_large",
                    )));
                }
            }
            // 落盘路径使用随机文件名 + create_new 原子创建（0600）：
            // 用户可控的可预测路径可能被本地低权用户以符号链接预置劫持（I-5）
            let filepath =
                PathBuf::from(format!("/tmp/foims_import/import_{}.sql", Uuid::new_v4()));
            let mut opts = tokio::fs::OpenOptions::new();
            opts.mode(0o600).write(true).create_new(true);
            let mut file = opts.open(&filepath).await.map_err(|e| {
                InitError::Internal(msg("server.init.db.write_file_failed").with("error", e))
            })?;
            // 文件一旦创建立即交由守卫接管后续清理：write_all 失败的
            // 提前返回路径同样会删除残留的半成品文件
            temp_file = Some(TempSqlFile { path: filepath });
            use tokio::io::AsyncWriteExt;
            file.write_all(&data).await.map_err(|e| {
                InitError::Internal(msg("server.init.db.write_file_failed").with("error", e))
            })?;
        }
    }

    let Some(verification) = verification_code else {
        return Err(InitError::Validation(msg(
            "server.init.verification.missing",
        )));
    };

    let Some(temp) = temp_file else {
        return Err(InitError::Validation(msg(
            "server.init.db.sql_file_missing",
        )));
    };
    let sql_path = temp.path.clone();

    if let Err(e) = verify_code(&verification) {
        return Err(InitError::Validation(e));
    }

    // 从备份、删库到 psql 导入和导入后校验结束全程互斥；临时文件由
    // 独立守卫清理，数据库锁只在本处理函数返回时释放。
    let _database_operation_guard = acquire_database_operation_lock().await;

    let backup_file = backup_and_drop_for_rebuild(&ctx).await?;

    let db_config = ctx.db_config();
    if let Err(e) = create_database(&db_config).await {
        return Err(InitError::Internal(e));
    }

    // db_config 需在任务闭包外继续使用（建池验证导入结构），
    // 克隆一份交由阻塞任务独占
    let db_config_for_task = db_config.clone();
    let sql_path_clone = sql_path.clone();
    let output = tokio::task::spawn_blocking(move || {
        let pgpass = PgPassFile::create(
            &db_config_for_task.host,
            db_config_for_task.port,
            &db_config_for_task.database,
            &db_config_for_task.username,
            &db_config_for_task.password,
        )
        .map_err(InitError::Internal)?;

        std::process::Command::new("psql")
            .arg("-h")
            .arg(foims_common::db::normalize_postgres_host(
                &db_config_for_task.host,
            ))
            .arg("-p")
            .arg(db_config_for_task.port.to_string())
            .arg("-U")
            .arg(&db_config_for_task.username)
            .arg("-d")
            .arg(&db_config_for_task.database)
            // 语句级失败立即中止并以非零码退出（psql 默认遇错继续且退出码为 0，
            // 半成品恢复会被误报成功）；--single-transaction 将整个脚本包在
            // 单个事务内，任一语句失败整体回滚，避免删库后留下残缺结构
            .arg("-v")
            .arg("ON_ERROR_STOP=1")
            .arg("--single-transaction")
            .arg("-f")
            .arg(&sql_path_clone)
            .env("PGPASSFILE", pgpass.path())
            .output()
            .map_err(|e| {
                InitError::Internal(msg("server.init.db.psql_exec_failed").with("error", e))
            })
    })
    .await
    .map_err(|e| InitError::Internal(msg("server.init.db.psql_task_failed").with("error", e)))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(InitError::Internal(
            msg("server.init.db.sql_import_failed").with("error", stderr),
        ));
    }

    let pool = match ensure_database_and_schema(&db_config).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    if let Err(e) = validate_table_columns(&pool).await {
        return Err(InitError::Validation(e));
    }

    // 临时 SQL 文件由 TempSqlFile 守卫在本函数返回时删除（成功路径同样覆盖）
    drop(temp);

    foims_common::log_info!("log.init.db.imported_from_file");
    Ok(ok_json(
        CreateDatabaseResponse {
            backup_file,
            message: "server.init.db.imported".to_string(),
        },
        "server.init.db.imported",
    ))
}

/// POST /api/init/db/clear：清空库内全部表（仅 init 模式开放，关闭时
/// 403；请求体 verification 字段缺失或校验失败 400；有数据时先自动
/// 备份，备份或删表失败 500）。
pub async fn clear_database(
    State(ctx): State<Arc<InitContext>>,
    Json(req): Json<serde_json::Value>,
) -> Result<Response, InitError> {
    if !ctx.init_enabled() {
        return Err(InitError::Forbidden(msg("server.init.disabled")));
    }

    // 字段名与前端/其他端点统一为 verification（CreateDatabaseRequest
    // 与 import-file 的 multipart 字段同名），避免校验失配
    let verification_code = match req.get("verification") {
        Some(code) => code.as_str().unwrap_or(""),
        None => "",
    };

    if let Err(e) = verify_code(verification_code) {
        return Err(InitError::Validation(e));
    }

    // 备份与 DROP TABLE 期间阻止建库、导入和补表并发修改同一结构。
    let _database_operation_guard = acquire_database_operation_lock().await;

    let db_config = ctx.db_config();
    let pool = match ensure_database_and_schema(&db_config).await {
        Ok(p) => p,
        Err(e) => {
            return Err(InitError::Internal(e));
        }
    };

    // 与其他重建路径（backup_and_drop_for_rebuild）口径一致：
    // 已有业务数据时先自动备份再清空，且查询失败必须中止而非当作
    // "无数据"跳过备份；备份失败同样中止，保留可恢复手段
    let has_data = has_application_data(&pool).await?;
    if has_data {
        foims_common::log_info!("log.init.db.not_empty_backing_up");
        if let Err(e) = backup_database(&db_config).await {
            return Err(InitError::Internal(e));
        }
        foims_common::log_info!("log.init.db.backup_done_dropping");
    }

    foims_common::log_info!("log.init.db.clearing");
    if let Err(e) = drop_all_tables(&pool).await {
        return Err(InitError::Internal(
            msg("server.init.db.clear_failed").with("error", e),
        ));
    }

    foims_common::log_info!("log.init.db.cleared");
    Ok(ok_json((), "server.init.db.cleared"))
}
