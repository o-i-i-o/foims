//! 导入子模块共享的规格、行类型、错误转换与依赖。

pub(super) use super::resolve::{
    ResolvedValues, Resolver, key_tuple, normalize_row_key, parse_own_uuid, upsert_row,
    validate_topology_row,
};
pub(super) use super::rows::{
    CsvRow, TableBundle, TableMeta, detect_by_header, ensure_header_matches, fetch_table_meta,
    parse_csv, validate_value,
};
pub(super) use crate::spec::{self, Col, DEVICE_SECRET_COLUMNS, OWN_UUID_COL, TableSpec, Target};
pub(super) use crate::types::{DataError, DataProvider, DataResult};
pub(super) use foims_common::msg;
pub(super) use sqlx::PgConnection;
pub(super) use std::collections::{HashMap, HashSet};

/// 资源域错误转换：用户输入/冲突保留原分类并补充定位；数据库和内部故障
/// 原样传播，不能伪装成某一行的 400 校验失败。
pub(super) fn contextual_data_error(
    error: foims_common::AppError,
    table: &str,
    row_no: usize,
) -> DataError {
    let context =
        |message: foims_common::AppMessage| message.with("table", table).with("row", row_no);
    match error {
        foims_common::AppError::Validation(message)
        | foims_common::AppError::Unauthorized(message)
        | foims_common::AppError::Forbidden(message)
        | foims_common::AppError::Snmp(message)
        | foims_common::AppError::Ipmi(message) => DataError::Validation(context(message)),
        foims_common::AppError::Conflict(message) => DataError::Conflict(context(message)),
        foims_common::AppError::NotFound(message) => DataError::NotFound(context(message)),
        foims_common::AppError::Database(message) => DataError::Database(message),
        foims_common::AppError::Internal(message) => DataError::Internal(message),
    }
}

/// AppError 消息提取，仅供设备锁等已有明确校验语义的路径使用。
pub(super) fn error_message(error: foims_common::AppError) -> foims_common::AppMessage {
    match error {
        foims_common::AppError::Validation(message)
        | foims_common::AppError::Conflict(message)
        | foims_common::AppError::NotFound(message)
        | foims_common::AppError::Database(message)
        | foims_common::AppError::Internal(message) => message,
        foims_common::AppError::Unauthorized(message)
        | foims_common::AppError::Forbidden(message)
        | foims_common::AppError::Snmp(message)
        | foims_common::AppError::Ipmi(message) => message,
    }
}
