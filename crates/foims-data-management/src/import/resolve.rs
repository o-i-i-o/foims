//! UUID 引用解析与按业务键的 UPSERT 写入。
//!
//! 解析在事务内进行：引用值为上级记录 UUID；若该 UUID 是本次导入此前
//! 行的导出 UUID，则映射到该行实际落库（沿用旧行或新生成）的主键，否则
//! 校验目标表中存在该 UUID。解析不到即报校验错误并整体回滚。写入按业务
//! 键匹配：已存在则 UPDATE（保留原主键），否则 INSERT（主键 UUID 由数据库
//! 生成）。绑定为文本并附 `::类型` 显式转换，与库内 inet/cidr/jsonb 等
//! 列类型精确对齐。

use crate::spec::{OWN_UUID_COL, Target};
use crate::types::{DataError, DataResult};
use foims_common::msg;
use sqlx::PgConnection;
use std::collections::{BTreeMap, HashMap};

mod key;
mod topology;
mod write;

pub use key::{key_tuple, normalize_row_key};
pub(super) use topology::validate_topology_row;
pub use write::upsert_row;

#[cfg(test)]
mod tests;

/// 一行数据解析后的数据库值：列 → 值（None 表示显式 NULL，
/// 不在映射中的列表示缺省、由数据库默认值填充）。
pub type ResolvedValues = BTreeMap<String, Option<String>>;

/// UUID 引用解析器：跨表共享导出 UUID → 实际主键映射与存在性缓存。
#[derive(Default)]
pub struct Resolver {
    /// 本次导入已落库行的导出 UUID（CSV `uuid` 列）→ 实际数据库主键。
    aliases: HashMap<String, String>,
    /// 目标表已校验存在的 UUID 缓存（键：(表, UUID)）。
    exists_cache: HashMap<(String, String), bool>,
}

/// 解析本级 `uuid` 列：空串表示未提供（仅用于批内引用别名），非空必须是 UUID。
pub fn parse_own_uuid(
    cells: &HashMap<String, String>,
    table: &str,
    row_no: usize,
) -> DataResult<Option<String>> {
    let raw = cells.get(OWN_UUID_COL).cloned().unwrap_or_default();
    if raw.is_empty() {
        return Ok(None);
    }
    let parsed = uuid::Uuid::parse_str(&raw).map_err(|_| {
        DataError::Validation(
            msg("server.import_export.invalid_ref_format")
                .with("table", table)
                .with("row", row_no)
                .with("column", OWN_UUID_COL)
                .with("value", &raw),
        )
    })?;
    Ok(Some(parsed.to_string()))
}

/// 引用解析失败：区分"格式错误"与"目标不存在"，均带表/行/列上下文。
fn ref_error(
    kind: &'static str,
    table: &str,
    row_no: usize,
    column: &str,
    value: &str,
) -> DataError {
    DataError::Validation(
        msg(kind)
            .with("table", table)
            .with("row", row_no)
            .with("column", column)
            .with("value", value),
    )
}

impl Resolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记本次导入行：导出 UUID → 实际落库主键（支持整包跨实例迁移）。
    pub fn register_alias(&mut self, exported_uuid: &str, actual_id: &str) {
        if exported_uuid == actual_id {
            return;
        }
        self.aliases
            .insert(exported_uuid.to_string(), actual_id.to_string());
    }

    /// 查询导出 UUID 已登记的映射（仅供测试与诊断）。
    pub fn registered_alias(&self, exported_uuid: &str) -> Option<String> {
        self.aliases.get(exported_uuid).cloned()
    }

    /// 解析引用列：返回目标表主键 UUID。空值处理（可空列写 NULL）由调用方完成。
    pub async fn resolve(
        &mut self,
        conn: &mut PgConnection,
        target: &Target,
        cells: &HashMap<String, String>,
        own_col: &str,
        table: &str,
        row_no: usize,
    ) -> DataResult<String> {
        let value = cells.get(own_col).cloned().unwrap_or_default();
        let bad = || {
            ref_error(
                "server.import_export.invalid_ref_format",
                table,
                row_no,
                own_col,
                &value,
            )
        };
        let miss = || {
            ref_error(
                "server.import_export.ref_not_found",
                table,
                row_no,
                own_col,
                &value,
            )
        };
        let parsed = uuid::Uuid::parse_str(&value).map_err(|_| bad())?;
        let normalized = parsed.to_string();
        if let Some(mapped) = self.aliases.get(&normalized) {
            return Ok(mapped.clone());
        }
        let target_table = match target {
            Target::Table(target_table) => *target_table,
            Target::Endpoint { type_col } => {
                let kind = cells.get(*type_col).map(String::as_str).unwrap_or_default();
                match kind {
                    "device_interface" => "device_interfaces",
                    "net_outlet" => "net_outlets",
                    "patch_panel" => "patch_panels",
                    other => {
                        return Err(DataError::Validation(
                            msg("server.import_export.unknown_endpoint_type").with("type", other),
                        ));
                    }
                }
            }
        };
        if !self.target_exists(conn, target_table, &normalized).await? {
            return Err(miss());
        }
        Ok(normalized)
    }

    /// 判断目标表是否存在指定主键（按 (表, UUID) 缓存）。
    async fn target_exists(
        &mut self,
        conn: &mut PgConnection,
        table: &'static str,
        id: &str,
    ) -> DataResult<bool> {
        let key = (table.to_string(), id.to_string());
        if let Some(exists) = self.exists_cache.get(&key) {
            return Ok(*exists);
        }
        // 表名来自静态规格白名单，UUID 以绑定参数传入
        let found: Option<i32> = sqlx::QueryBuilder::<sqlx::Postgres>::new("SELECT 1 FROM ")
            .push(table)
            .push(" WHERE id = $1::uuid")
            .build_query_scalar::<i32>()
            .persistent(false)
            .bind(id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(DataError::from)?;
        let exists = found.is_some();
        self.exists_cache.insert(key, exists);
        Ok(exists)
    }
}
