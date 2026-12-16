//! 数据库结构与初始化数据状态的运行期校验。

use super::columns::get_table_columns;
use super::contracts::{
    get_required_column_widths, get_required_not_null_columns, get_required_views,
};
use super::indexes::{
    get_required_index_definition_markers, get_required_indexes, missing_index_definition_markers,
};
use super::tables::get_required_tables;

/// 检查全部必需表是否已创建（含必需视图与必需约束性索引）。
pub async fn check_required_tables_exist(pool: &sqlx::PgPool) -> bool {
    for table in get_required_tables() {
        // 表名为服务端常量清单值，经参数绑定传入
        let Ok(exists) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        else {
            return false;
        };

        if !exists {
            return false;
        }
    }

    // 必需索引缺失，或唯一索引退化为普通索引（如按旧版 DDL 建的库）时，
    // 同样视为结构不完整并触发 create_tables 幂等补建。普通索引只校验存在。
    let definition_markers = get_required_index_definition_markers();
    for (index, table, expected_unique) in get_required_indexes() {
        // 索引名/表名为服务端常量清单值，经参数绑定传入。同时读取规范化
        // 索引定义，供同名但表达式过期的索引做关键片段校验。
        let actual_index = sqlx::query_as::<_, (bool, String)>(
            "SELECT x.indisunique, pg_get_indexdef(x.indexrelid) FROM pg_indexes i \
             JOIN pg_index x ON x.indexrelid = to_regclass(format('public.%I', i.indexname)) \
             WHERE i.schemaname = 'public' AND i.tablename = $1 AND i.indexname = $2",
        )
        .bind(table)
        .bind(index)
        .fetch_optional(pool)
        .await;

        let (actual_unique, actual_definition) = match actual_index {
            Ok(Some(actual_index)) => actual_index,
            Ok(None) => {
                tracing::warn!(table, index, "必需索引缺失，数据库结构校验未通过");
                return false;
            }
            Err(error) => {
                tracing::warn!(
                    table,
                    index,
                    %error,
                    "必需索引状态查询失败，数据库结构校验未通过"
                );
                return false;
            }
        };

        if expected_unique && !actual_unique {
            tracing::warn!(
                table,
                index,
                expected_unique,
                actual_unique,
                "必需索引唯一性不符，数据库结构校验未通过"
            );
            return false;
        }

        if let Some(markers) = definition_markers.get(index) {
            let missing_markers = missing_index_definition_markers(&actual_definition, markers);
            if !missing_markers.is_empty() {
                tracing::warn!(
                    table,
                    index,
                    ?missing_markers,
                    "必需索引定义缺少关键表达式（可能为同名旧索引），数据库结构校验未通过；请执行 upgrade/1.0/audit-remediation.sql"
                );
                return false;
            }
        }
    }

    check_required_relationship_rules(pool).await && check_required_views_exist(pool).await
}

/// 检查无法由列/唯一索引清单表达的跨表删除与提交约束。
async fn check_required_relationship_rules(pool: &sqlx::PgPool) -> bool {
    let manager_delete_rule: Option<String> = sqlx::query_scalar(
        "SELECT rc.delete_rule FROM information_schema.referential_constraints rc \
         JOIN information_schema.table_constraints tc \
           ON tc.constraint_catalog = rc.constraint_catalog \
          AND tc.constraint_schema = rc.constraint_schema \
          AND tc.constraint_name = rc.constraint_name \
         JOIN information_schema.key_column_usage kcu \
           ON kcu.constraint_catalog = tc.constraint_catalog \
          AND kcu.constraint_schema = tc.constraint_schema \
          AND kcu.constraint_name = tc.constraint_name \
         WHERE tc.table_schema = 'public' AND tc.table_name = 'workstations' \
           AND tc.constraint_type = 'FOREIGN KEY' \
           AND kcu.column_name = 'manager_employee_id'",
    )
    .fetch_optional(pool)
    .await
    .unwrap_or_default();
    if manager_delete_rule.as_deref() != Some("SET NULL") {
        tracing::warn!("工位管理人外键不是 ON DELETE SET NULL，数据库结构校验未通过");
        return false;
    }

    for trigger in [
        "trg_rooms_require_network",
        "trg_room_networks_require_room_network",
        "trg_cabinets_positions_capacity",
        "trg_positions_capacity_final",
    ] {
        let deferrable: Option<bool> = sqlx::query_scalar(
            "SELECT t.tgdeferrable AND t.tginitdeferred FROM pg_trigger t \
             JOIN pg_class c ON c.oid = t.tgrelid \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = 'public' AND t.tgname = $1 AND NOT t.tgisinternal",
        )
        .bind(trigger)
        .fetch_optional(pool)
        .await
        .unwrap_or_default();
        if deferrable != Some(true) {
            tracing::warn!(
                trigger,
                "必需的房间子网初始延迟触发器缺失或定义不符，数据库结构校验未通过"
            );
            return false;
        }
    }

    true
}

/// 检查全部必需视图是否已创建。
pub async fn check_required_views_exist(pool: &sqlx::PgPool) -> bool {
    for view in get_required_views() {
        // 视图名为服务端常量清单值，经参数绑定传入
        let Ok(exists) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM information_schema.views WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(view)
        .fetch_one(pool)
        .await
        else {
            return false;
        };

        if !exists {
            return false;
        }
    }

    true
}

/// 逐表逐列校验必需列完整性，首个缺失项以错误消息返回。
pub async fn validate_table_columns(pool: &sqlx::PgPool) -> Result<(), foims_common::AppMessage> {
    for (table, columns) in get_table_columns() {
        let table_exists: bool = match sqlx::query_scalar(
            // 表名为服务端常量清单值，经参数绑定传入
            "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        {
            Ok(exists) => exists,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.table_check_failed")
                    .with("table", table)
                    .with("error", e))
            }
        };

        if !table_exists {
            return Err(foims_common::msg("server.init.db.table_missing").with("table", table));
        }

        for column in columns {
            let column_exists: bool = match sqlx::query_scalar(
                // 表名/列名为服务端常量清单值，经参数绑定传入
                "SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
            )
            .bind(table)
            .bind(column)
            .fetch_one(pool)
            .await
            {
                Ok(exists) => exists,
                Err(e) => {
                    return Err(foims_common::msg("server.init.db.column_check_failed")
                        .with("table", table)
                        .with("column", column)
                        .with("error", e))
                }
            };

            if !column_exists {
                return Err(foims_common::msg("server.init.db.column_missing")
                    .with("table", table)
                    .with("column", column));
            }
        }
    }

    // 列宽契约：密文落库的凭据列宽度不符说明库结构落后于当前 DDL
    //（本项目无迁移框架，需按 AGENTS.md 手工执行 ALTER 后重试）。
    // 独立于逐表循环执行一次，避免随表数量重复扫描
    for (width_table, width_column, expected) in get_required_column_widths() {
        let actual: Option<Option<i32>> = match sqlx::query_scalar(
            // 表名/列名为服务端常量清单值，经参数绑定传入
            "SELECT character_maximum_length FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
        )
        .bind(width_table)
        .bind(width_column)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", width_table)
                    .with("column", width_column)
                    .with("error", e))
            }
        };

        match actual {
            // 列不存在交由上方必需列清单报告，此处跳过
            None | Some(None) => {}
            Some(Some(len)) if len == expected => {}
            Some(Some(len)) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", width_table)
                    .with("column", width_column)
                    .with("error", format!("列宽不符：期望 {expected}，实际 {len}")));
            }
        }
    }

    // 非空约束契约：归属关系列漂移为可空说明库结构落后于当前 DDL
    //（本项目无迁移框架，需按 AGENTS.md 手工执行 ALTER 后重试）。
    // 与列宽契约同口径独立执行一次，避免随表数量重复扫描
    for (nn_table, nn_column) in get_required_not_null_columns() {
        let nullable: Option<String> = match sqlx::query_scalar(
            // 表名/列名为服务端常量清单值，经参数绑定传入
            "SELECT is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2",
        )
        .bind(nn_table)
        .bind(nn_column)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(e) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", nn_table)
                    .with("column", nn_column)
                    .with("error", e))
            }
        };

        match nullable.as_deref() {
            // 列不存在交由上方必需列清单报告，此处跳过
            None => {}
            Some("NO") => {}
            Some(actual) => {
                return Err(foims_common::msg("server.init.db.column_check_failed")
                    .with("table", nn_table)
                    .with("column", nn_column)
                    .with(
                        "error",
                        format!("非空约束不符：期望 NOT NULL，实际 {actual}"),
                    ));
            }
        }
    }

    Ok(())
}

/// 判断目标库是否存在需要备份的应用结构或数据。
///
/// 不能用 `COUNT(users)>0` 代替：users 为空但设备/IP/日志等表仍有数据，
/// 或 users 表缺失而其他业务表存在时，重建/清库同样必须先备份。查询覆盖
/// 所有用户 schema，忽略系统目录与临时 schema，宁可多备份也不漏掉非 public
/// 业务对象。
pub async fn has_application_data(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
              AND n.nspname NOT LIKE 'pg_toast%'
              AND n.nspname NOT LIKE 'pg_temp_%'
              AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
        )
        "#,
    )
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

/// 检查是否已有初始管理员（以 users 表是否非空为准）。
///
/// 该结果只表达初始化状态，不能用于判断删库前是否需要备份；后者使用
/// [`has_application_data`]，避免空 users 掩盖其他业务数据。
pub async fn check_has_data(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    let users_table_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'users')",
    )
    .fetch_one(pool)
    .await?;
    if !users_table_exists {
        return Ok(false);
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await?;
    Ok(count > 0)
}
