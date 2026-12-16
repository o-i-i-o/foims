//! 内存族执行器：池角色列（used+free /
//! total−free / total−used）、实体表（usage×size）、百分比（+total 缓存）、
//! hrStorage Ram 行兜底。

use crate::vendor::model;
use std::collections::BTreeMap;

use async_snmp::Value;

use super::{
    CandidateFailure, ExecArgs, ExecOutput, RowIndex, RowMeta, SelectionRows, get_one,
    get_one_checked, get_rows, numeric_u64, transform, varbind_text, varbind_value,
    walk_indexed_column, walk_indexed_column_checked,
};
use model::{CandidateKind, Column, EntityFields, PercentFields, PoolFields, StorageType};

pub(crate) async fn exec<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
) -> ExecOutput<super::MemReading> {
    match &args.candidate.kind {
        CandidateKind::Pool(fields) => exec_pool(args, fields).await,
        CandidateKind::Entity(fields) => exec_entity(args, fields).await,
        CandidateKind::Percent(fields) => exec_percent(args, fields).await,
        CandidateKind::HrStorage { storage_type } => {
            if *storage_type == StorageType::Ram {
                super::storage::exec_hr_storage(args, *storage_type).await
            } else {
                Err(CandidateFailure::Unsupported)
            }
        }
        _ => Err(CandidateFailure::Unsupported),
    }
}

/// 池候选：name/used/free/total 角色列按索引对齐，语义按出现角色推导
///（used+free → total=used+free；total+free → used=total−free；
/// total+used → free=total−used）。行选择：skip 过滤后优先含
/// "processor" 的行，否则首行（CISCO 池口径）。
async fn exec_pool<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    fields: &PoolFields,
) -> ExecOutput<super::MemReading> {
    let roles: [(&str, &Option<Column>); 4] = [
        ("name", &fields.name),
        ("used", &fields.used),
        ("free", &fields.free),
        ("total", &fields.total),
    ];
    let value_cols: Vec<&Column> = [&fields.used, &fields.free, &fields.total]
        .into_iter()
        .flatten()
        .collect();
    let name_col = fields.name.as_ref();

    // 定向采样：对已选行 GET 值列（表列取子实例，标量列直取）
    // values 与 roles 等长对齐，未声明角色占位 None（compute_pool 按角色下标取值）
    if let Some(selection) = args.selection {
        let Some(index) = selection.rows.keys().next() else {
            return Err(CandidateFailure::Empty);
        };
        // 角色列一次批量 GET（≤4 个 OID），避免逐角色串行 RTT
        let mut oids = Vec::with_capacity(roles.len());
        let mut positions = Vec::with_capacity(roles.len());
        for (pos, (_, col)) in roles.iter().enumerate() {
            let Some(col) = col else {
                continue;
            };
            oids.push(if col.indexed {
                super::child_oid(&col.oid, index)
            } else {
                col.oid.clone()
            });
            positions.push(pos);
        }
        let binds = if oids.is_empty() {
            Vec::new()
        } else {
            args.reader
                .get_many(&oids)
                .await
                .map_err(CandidateFailure::Error)?
        };
        // 按响应 OID 反查角色位置：角色列 OID 各不相同且顺序不保证与
        // 响应一致，位置 zip 会在代理重排时把 used/free/total 错配
        let mut values: Vec<Option<Value>> = vec![None; roles.len()];
        for vb in binds {
            if let Some(pos_idx) = oids.iter().position(|oid| oid == &vb.oid) {
                values[positions[pos_idx]] = varbind_value(&vb);
            }
        }
        let value_refs: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        return match compute_pool(&roles, &value_refs) {
            Some(reading) => Ok((vec![reading], None)),
            None => Err(CandidateFailure::Empty),
        };
    }

    // 全量发现：walk 全部表列 + 标量列直取，按索引对齐
    if value_cols.iter().all(|c| !c.indexed) && name_col.is_none_or(|c| !c.indexed) {
        // 标量池：无行选择、无缓存；values 与 roles 等长对齐
        let mut values: Vec<Option<Value>> = Vec::with_capacity(roles.len());
        for (role, col) in roles.iter() {
            let Some(col) = col else {
                values.push(None);
                continue;
            };
            // 主值列失败不得按缺失 OID 静默尝试后续内存候选。
            let value = if *role == "name" {
                get_one(args.reader, &col.oid).await
            } else {
                get_one_checked(args.reader, &col.oid).await?
            };
            values.push(value);
        }
        let value_refs: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        return match compute_pool(&roles, &value_refs) {
            Some(mut reading) => {
                reading.index = "scalar".to_string();
                Ok((vec![reading], None))
            }
            None => Err(CandidateFailure::Invalid),
        };
    }
    let mut maps: Vec<(&str, BTreeMap<RowIndex, Value>)> = Vec::new();
    let mut scalars: Vec<(&str, Value)> = Vec::new();
    let mut any_indexed = false;
    for (role, col) in roles
        .iter()
        .filter_map(|(r, c)| c.as_ref().map(|col| (*r, col)))
    {
        if col.indexed {
            // 主值列失败是采集错误，不能按空列继续拼出别的池或回退候选；
            // 仅 name 属于辅助列，允许缺失降级。
            let rows = if role == "name" {
                walk_indexed_column(args.reader, &col.oid).await
            } else {
                walk_indexed_column_checked(args.reader, &col.oid).await?
            };
            any_indexed = any_indexed || !rows.is_empty();
            maps.push((role, rows));
        } else if let Some(value) = if role == "name" {
            get_one(args.reader, &col.oid).await
        } else {
            get_one_checked(args.reader, &col.oid).await?
        } {
            scalars.push((role, value));
        }
    }
    if !any_indexed {
        return Err(CandidateFailure::Empty);
    }
    // 行索引并集
    let mut indexes: Vec<RowIndex> = Vec::new();
    for (_, rows) in &maps {
        indexes.extend(rows.keys().cloned());
    }
    indexes.sort_unstable();
    indexes.dedup();

    let mut chosen: Option<(RowIndex, super::MemReading)> = None;
    for index in indexes {
        // values 与 roles 等长对齐，未声明角色占位 None
        let mut values: Vec<Option<&Value>> = Vec::with_capacity(roles.len());
        let mut name: Option<String> = None;
        for (role, col) in roles.iter() {
            let Some(col) = col else {
                values.push(None);
                continue;
            };
            let value = if col.indexed {
                maps.iter()
                    .find(|(r, _)| r == role)
                    .and_then(|(_, rows)| rows.get(&index))
            } else {
                scalars
                    .iter()
                    .find(|(r, _)| r == role)
                    .map(|(_, value)| value)
            };
            if *role == "name" {
                name = value.and_then(varbind_text);
            }
            values.push(value);
        }
        // skip 过滤（行名/原始值）
        let raw_text = values
            .get(1)
            .and_then(|v| v.as_ref())
            .map(|v| v.to_string());
        if transform::skip_hit(&args.candidate.skip, name.as_deref(), raw_text.as_deref()) {
            continue;
        }
        let Some(mut reading) = compute_pool(&roles, &values) else {
            continue;
        };
        // processor 行优先（Cisco 池多行时取 Processor 池，否则首行）
        let processor_row = name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains("processor"));
        reading.name = name;
        if processor_row {
            return Ok((
                vec![reading],
                Some(SelectionRows::from([(index, RowMeta::Plain)])),
            ));
        }
        if chosen.is_none() {
            chosen = Some((index, reading));
        }
    }
    match chosen {
        Some((index, reading)) => Ok((
            vec![reading],
            Some(SelectionRows::from([(index, RowMeta::Plain)])),
        )),
        None => Err(CandidateFailure::Invalid),
    }
}

/// 由角色值合成池读数（发现与定向采样共用）：`values` 必须与 `roles` 等长
/// 且下标一一对应，未声明角色占位 `None`。
fn compute_pool(
    roles: &[(&str, &Option<Column>); 4],
    values: &[Option<&Value>],
) -> Option<super::MemReading> {
    let get = |role: &str| -> Option<u64> {
        let pos = roles.iter().position(|(r, _)| *r == role)?;
        let value = (*values.get(pos)?)?;
        let col = roles[pos].1.as_ref()?;
        Some(transform::to_bytes(
            numeric_u64(value)?,
            col.unit,
            col.precision,
        ))
    };
    let used = get("used");
    let free = get("free");
    let total = get("total");
    let (used, free, total) = match (used, free, total) {
        (Some(u), Some(f), None) => (u, f, u.checked_add(f)?),
        (None, Some(f), Some(t)) => (t.checked_sub(f)?, f, t),
        (Some(u), None, Some(t)) => (u, t.checked_sub(u)?, t),
        _ => return None,
    };
    if total == 0 {
        return None;
    }
    Some(super::MemReading {
        index: String::new(),
        name: None,
        used: Some(used),
        free: Some(free),
        total: Some(total),
        usage_percent: Some(100.0 * used as f64 / total as f64),
    })
}

/// 实体候选：usage（0-100）+ size（MB 优先、字节兜底），多行求和
///（多 DIMM 累计口径）。
async fn exec_entity<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    fields: &EntityFields,
) -> ExecOutput<super::MemReading> {
    // 定向采样：usage 列 + 缓存 total（标量列直取原始 OID，表列拼子实例）
    if let Some(selection) = args.selection {
        let values = get_rows(
            args.reader,
            &[(&fields.usage.oid, fields.usage.indexed)],
            selection.rows.keys().cloned(),
        )
        .await?;
        let mut total = 0u64;
        let mut used = 0u64;
        for ((_, index), value) in values {
            let Some(RowMeta::Total(bytes)) = selection.rows.get(&index) else {
                continue;
            };
            let Some(pct) = value.as_u64().map(|v| v as f64) else {
                continue;
            };
            if !(0.0..=100.0).contains(&pct) {
                continue;
            }
            total += bytes;
            used += (pct / 100.0 * *bytes as f64) as u64;
        }
        return finish_sum(total, used);
    }

    // 全量发现：walk usage + size 列，join 后过滤。usage 为标量列时
    // 直接 GET 并以索引 0 落表（与 size/percent 的标量处理一致）
    let usage_rows = if fields.usage.indexed {
        walk_indexed_column_checked(args.reader, &fields.usage.oid).await?
    } else {
        let mut map = BTreeMap::new();
        if let Some(value) = get_one(args.reader, &fields.usage.oid).await {
            map.insert(vec![0], value);
        }
        map
    };
    if usage_rows.is_empty() {
        return Err(CandidateFailure::Empty);
    }
    let (size_col, size_unit) = match (fields.size_mega.as_ref(), fields.size_bytes.as_ref()) {
        (Some(c), _) => (c, 1024u64 * 1024),
        (None, Some(c)) => (c, 1),
        (None, None) => return Err(CandidateFailure::Unsupported),
    };
    let sizes = if size_col.indexed {
        walk_indexed_column(args.reader, &size_col.oid).await
    } else {
        let mut map = BTreeMap::new();
        if let Some(value) = get_one(args.reader, &size_col.oid).await {
            map.insert(vec![0], value);
        }
        map
    };
    let mut cached = SelectionRows::new();
    let mut total = 0u64;
    let mut used = 0u64;
    for (index, value) in usage_rows {
        let Some(pct) = value.as_u64().map(|v| v as f64) else {
            continue;
        };
        if !(0.0..=100.0).contains(&pct) {
            continue;
        }
        let Some(size_raw) = sizes.get(&index).and_then(numeric_u64) else {
            continue;
        };
        let bytes = size_raw.saturating_mul(size_unit);
        if bytes == 0 {
            continue;
        }
        cached.insert(index, RowMeta::Total(bytes));
        total += bytes;
        used += (pct / 100.0 * bytes as f64) as u64;
    }
    if total == 0 {
        return Err(CandidateFailure::Invalid);
    }
    Ok((vec![summed(total, used)], Some(cached)))
}

/// 百分比候选：percent（0-100）+ 可选 total（缓存），多行求和；total 缺失
/// 时退化为仅百分比口径（31 个 profile 的内存链不再整链失效）：
/// 读数只有 usage_percent（多行取算术平均），used/free/total 为 None，
/// 消费侧在 total 缺失时只展示百分比、不推算字节。
async fn exec_percent<R: crate::core::SnmpReader>(
    args: ExecArgs<'_, '_, R>,
    fields: &PercentFields,
) -> ExecOutput<super::MemReading> {
    // 定向采样：Total 行元数据按 pct×total 合成，Plain 行（仅百分比口径）
    // 按算术平均合成
    if let Some(selection) = args.selection {
        let values = get_rows(
            args.reader,
            &[(&fields.percent.oid, fields.percent.indexed)],
            selection.rows.keys().cloned(),
        )
        .await?;
        let mut total = 0u64;
        let mut used = 0u64;
        let mut pcts = Vec::new();
        for ((_, index), value) in values {
            let Some(pct) = value.as_u64().map(|v| v as f64) else {
                continue;
            };
            if !(0.0..=100.0).contains(&pct) {
                continue;
            }
            match selection.rows.get(&index) {
                Some(RowMeta::Total(bytes)) => {
                    total += bytes;
                    used += (pct / 100.0 * *bytes as f64) as u64;
                }
                Some(RowMeta::Plain) => pcts.push(pct),
                _ => {}
            }
        }
        if total > 0 {
            return finish_sum(total, used);
        }
        return finish_percent_only(&pcts);
    }

    // 全量发现：walk percent 列 + 可选 total 列（表列 walk、标量 GET 共用索引 0）
    let percent_rows = if fields.percent.indexed {
        walk_indexed_column_checked(args.reader, &fields.percent.oid).await?
    } else {
        let mut map = BTreeMap::new();
        if let Some(value) = get_one(args.reader, &fields.percent.oid).await {
            map.insert(vec![0], value);
        }
        map
    };
    if percent_rows.is_empty() {
        return Err(CandidateFailure::Empty);
    }
    let totals = match fields.total.as_ref() {
        Some(total_col) if total_col.indexed => {
            walk_indexed_column(args.reader, &total_col.oid).await
        }
        Some(total_col) => {
            let mut map = BTreeMap::new();
            if let Some(value) = get_one(args.reader, &total_col.oid).await {
                map.insert(vec![0], value);
            }
            map
        }
        // 仅百分比口径：无 total 列，不采
        None => BTreeMap::new(),
    };
    let mut cached = SelectionRows::new();
    let mut pcts = Vec::new();
    let mut sum_total = 0u64;
    let mut sum_used = 0u64;
    for (index, value) in percent_rows {
        let Some(pct) = value.as_u64().map(|v| v as f64) else {
            continue;
        };
        if !(0.0..=100.0).contains(&pct) {
            continue;
        }
        match fields.total.as_ref() {
            Some(total_col) => {
                let Some(raw) = totals.get(&index).and_then(numeric_u64) else {
                    continue;
                };
                let bytes = transform::to_bytes(raw, total_col.unit, total_col.precision);
                if bytes == 0 {
                    continue;
                }
                cached.insert(index, RowMeta::Total(bytes));
                sum_total += bytes;
                sum_used += (pct / 100.0 * bytes as f64) as u64;
            }
            None => {
                cached.insert(index, RowMeta::Plain);
                pcts.push(pct);
            }
        }
    }
    if sum_total > 0 {
        return Ok((vec![summed(sum_total, sum_used)], Some(cached)));
    }
    if pcts.is_empty() {
        return Err(CandidateFailure::Invalid);
    }
    Ok((vec![percent_only_reading(&pcts)], Some(cached)))
}

/// 仅百分比读数（无 total 口径）：usage_percent 取算术平均。
fn percent_only_reading(pcts: &[f64]) -> super::MemReading {
    let avg = pcts.iter().sum::<f64>() / pcts.len() as f64;
    super::MemReading {
        index: String::new(),
        name: None,
        used: None,
        free: None,
        total: None,
        usage_percent: Some(avg.clamp(0.0, 100.0)),
    }
}

/// 定向采样仅百分比分支的收口：无有效行即 Invalid。
fn finish_percent_only(pcts: &[f64]) -> ExecOutput<super::MemReading> {
    if pcts.is_empty() {
        return Err(CandidateFailure::Invalid);
    }
    Ok((vec![percent_only_reading(pcts)], None))
}

fn summed(total: u64, used: u64) -> super::MemReading {
    super::MemReading {
        index: String::new(),
        name: None,
        used: Some(used),
        free: Some(total.saturating_sub(used)),
        total: Some(total),
        usage_percent: Some(100.0 * used as f64 / total as f64),
    }
}

fn finish_sum(total: u64, used: u64) -> ExecOutput<super::MemReading> {
    if total == 0 {
        return Err(CandidateFailure::Empty);
    }
    Ok((vec![summed(total, used)], None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_snmp::{Oid, Value};

    fn col() -> Column {
        Column {
            oid: Oid::new(vec![1]),
            indexed: false,
            unit: None,
            precision: None,
            divisor: 1,
            multiplier: 1,
        }
    }

    /// 池角色取值必须与 roles 下标对齐：未声明角色占位 None 也不能让
    /// 已声明角色错位。
    #[test]
    fn 池角色取值_三种形状不错位() {
        let name: Option<Column> = None;
        // used+free → total = used + free
        let used = Some(col());
        let free = Some(col());
        let total: Option<Column> = None;
        let roles = [
            ("name", &name),
            ("used", &used),
            ("free", &free),
            ("total", &total),
        ];
        let values = vec![
            None,
            Some(Value::Integer(60)),
            Some(Value::Integer(40)),
            None,
        ];
        let values: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        let reading = compute_pool(&roles, &values).unwrap();
        assert_eq!(
            (reading.used, reading.free, reading.total),
            (Some(60), Some(40), Some(100))
        );

        // total+free → used = total − free
        let used: Option<Column> = None;
        let total = Some(col());
        let roles = [
            ("name", &name),
            ("used", &used),
            ("free", &free),
            ("total", &total),
        ];
        let values = vec![
            None,
            None,
            Some(Value::Integer(40)),
            Some(Value::Integer(100)),
        ];
        let values: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        let reading = compute_pool(&roles, &values).unwrap();
        assert_eq!(
            (reading.used, reading.free, reading.total),
            (Some(60), Some(40), Some(100))
        );

        // total+used → free = total − used
        let used = Some(col());
        let free: Option<Column> = None;
        let roles = [
            ("name", &name),
            ("used", &used),
            ("free", &free),
            ("total", &total),
        ];
        let values = vec![
            None,
            Some(Value::Integer(60)),
            None,
            Some(Value::Integer(100)),
        ];
        let values: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        let reading = compute_pool(&roles, &values).unwrap();
        assert_eq!(
            (reading.used, reading.free, reading.total),
            (Some(60), Some(40), Some(100))
        );
    }

    #[test]
    fn 池角色取值_含名称时仍按角色对齐() {
        let name = Some(col());
        let used = Some(col());
        let free = Some(col());
        let total: Option<Column> = None;
        let roles = [
            ("name", &name),
            ("used", &used),
            ("free", &free),
            ("total", &total),
        ];
        let values = vec![
            Some(Value::OctetString(b"Processor".to_vec().into())),
            Some(Value::Integer(60)),
            Some(Value::Integer(40)),
            None,
        ];
        let values: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        let reading = compute_pool(&roles, &values).unwrap();
        assert_eq!(
            (reading.used, reading.free, reading.total),
            (Some(60), Some(40), Some(100))
        );
    }

    #[test]
    fn 池角色取值_零总量视为无效() {
        let name: Option<Column> = None;
        let used = Some(col());
        let free = Some(col());
        let total: Option<Column> = None;
        let roles = [
            ("name", &name),
            ("used", &used),
            ("free", &free),
            ("total", &total),
        ];
        let values = vec![None, Some(Value::Integer(0)), Some(Value::Integer(0)), None];
        let values: Vec<Option<&Value>> = values.iter().map(Option::as_ref).collect();
        assert!(compute_pool(&roles, &values).is_none());
    }

    /// 仅百分比口径（C2）：多行取算术平均、钳制 0-100，字节口径为 None。
    #[test]
    fn 仅百分比读数_平均与钳制() {
        let reading = percent_only_reading(&[30.0, 90.0]);
        assert_eq!(reading.usage_percent, Some(60.0));
        assert_eq!(
            (reading.used, reading.free, reading.total),
            (None, None, None),
            "仅百分比口径不得推算字节"
        );
        // 均值超界兜底钳制（入参本应已在 0-100 内过滤）
        let reading = percent_only_reading(&[200.0, 40.0]);
        assert_eq!(reading.usage_percent, Some(100.0));
        assert_eq!(
            finish_percent_only(&[]).unwrap_err(),
            CandidateFailure::Invalid
        );
    }
}
