//! 资源表的 walk/get、行索引解析与分块隔离定向 GET。

use std::collections::BTreeMap;

use async_snmp::{Oid, Value};
use futures_util::future::join_all;

use super::cache::{RowMeta, SelectionRows};
use super::protocol::{CandidateFailure, ExecArgs, ExecOutput};
use super::types::RowIndex;
use super::{transform, varbind_value};
use crate::core::{SnmpGetError, SnmpReader};
use crate::vendor::model::Column;

// 共享 IO 原语

/// 单弧索引 walk（容错版）：walk 失败记告警并返回空映射，供辅助列使用
/// （辅助列缺失只降级对应字段，不中止候选）。
pub(crate) async fn walk_indexed_column<R: SnmpReader>(
    reader: &R,
    base: &Oid,
) -> BTreeMap<RowIndex, Value> {
    match walk_indexed_column_checked(reader, base).await {
        Ok(rows) => rows,
        Err(CandidateFailure::Error(e)) => {
            tracing::warn!("SNMP walk 失败，按空结果处理: oid={base}, error={e}");
            BTreeMap::new()
        }
        Err(_) => BTreeMap::new(),
    }
}

/// 单弧索引 walk（校验版）：walk 失败返回 [`CandidateFailure::Error`]，
/// 供主值列使用——区分「空表」与「采集失败」，避免截断/失败被当作空集。
pub(crate) async fn walk_indexed_column_checked<R: SnmpReader>(
    reader: &R,
    base: &Oid,
) -> Result<BTreeMap<RowIndex, Value>, CandidateFailure> {
    let varbinds = reader.walk(base).await.map_err(CandidateFailure::Error)?;
    let mut rows = BTreeMap::new();
    for vb in varbinds {
        let Some(value) = varbind_value(&vb) else {
            continue;
        };
        let Some(index) = index_after(&vb.oid, base) else {
            continue;
        };
        rows.insert(index, value);
    }
    Ok(rows)
}

/// 标量 GET（OID 已含实例后缀）。
pub(crate) async fn get_one<R: SnmpReader>(reader: &R, oid: &Oid) -> Option<Value> {
    let binds = reader.get_many(std::slice::from_ref(oid)).await.ok()?;
    binds.first().and_then(varbind_value)
}

/// 标量 GET（校验版）：传输失败返回 Error；设备明确不返回该 OID 时为 None。
pub(crate) async fn get_one_checked<R: SnmpReader>(
    reader: &R,
    oid: &Oid,
) -> Result<Option<Value>, CandidateFailure> {
    let binds = reader
        .get_many(std::slice::from_ref(oid))
        .await
        .map_err(CandidateFailure::Error)?;
    Ok(binds.first().and_then(varbind_value))
}

/// 行索引的稳定展示形式：单索引仍为 "1"，复合索引为 "30.1"。
pub(crate) fn row_index_text(index: &[u32]) -> String {
    index
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// base + 完整行索引 → 实例 OID。
pub(crate) fn child_oid(base: &Oid, index: &[u32]) -> Oid {
    let mut arcs = base.arcs().to_vec();
    arcs.extend_from_slice(index);
    Oid::new(arcs)
}

/// 响应 OID 相对 base 的完整索引后缀；复合索引保留全部弧。
pub(crate) fn index_after(response: &Oid, base: &Oid) -> Option<RowIndex> {
    let base_arcs = base.arcs();
    let arcs = response.arcs();
    (arcs.len() > base_arcs.len() && arcs.starts_with(base_arcs))
        .then(|| arcs[base_arcs.len()..].to_vec())
}

/// 单块隔离 GET：块内任一 OID 触发代理错误状态时二分重试定位并剔除该
/// OID（v1 设备单行缺失不再中止整族）；剔除以 debug
/// 留痕。返回（响应 varbind，剔除数）。
async fn get_many_isolated<R: SnmpReader>(
    reader: &R,
    oids: &[Oid],
) -> Result<(Vec<async_snmp::VarBind>, usize), CandidateFailure> {
    match reader.get_many_classified(oids).await {
        Ok(binds) => Ok((binds, 0)),
        Err(SnmpGetError::Transport(detail)) => Err(CandidateFailure::Error(detail)),
        Err(SnmpGetError::Protocol(detail)) => {
            if let [oid] = oids {
                tracing::debug!(oid = %oid, error = %detail, "SNMP 定向 GET 单 OID 被代理拒绝，剔除该行");
                return Ok((Vec::new(), 1));
            }
            let (left, right) = oids.split_at(oids.len() / 2);
            // 递归 async fn 需装箱定尺寸
            let left = Box::pin(get_many_isolated(reader, left));
            let right = Box::pin(get_many_isolated(reader, right));
            let (mut binds, mut skipped) = left.await?;
            let (right_binds, right_skipped) = right.await?;
            binds.extend(right_binds);
            skipped += right_skipped;
            Ok((binds, skipped))
        }
    }
}

/// 批量定向 GET：列（OID + 是否表列）× 行索引 → 实例值表（键为
/// (列下标, 行索引)）。表列拼子实例 OID；标量列（`indexed = false`）直取
/// 原始 OID——标量 OID 被拼上行索引会采到不存在的实例。
///
/// 全部实例都被代理拒绝时返回 Empty（该候选无数据，交后续候选），
/// 传输失败返回 Error。
pub(crate) async fn get_rows<R: SnmpReader>(
    reader: &R,
    columns: &[(&Oid, bool)],
    indexes: impl Iterator<Item = RowIndex>,
) -> Result<BTreeMap<(usize, RowIndex), Value>, CandidateFailure> {
    // 直接按分块收集（oids 与 keys 下标一一对应），每个 Oid 只创建一次并随块 move 进任务，
    // 避免先存全量 pairs 再为每个分块 clone 出第二份 Oid。
    let max_oids = crate::live::MAX_OIDS_PER_REQUEST.max(1);
    type OidChunk = (Vec<Oid>, Vec<(usize, RowIndex)>);
    let mut chunks: Vec<OidChunk> = Vec::new();
    let mut cur_oids: Vec<Oid> = Vec::with_capacity(max_oids);
    let mut cur_keys: Vec<(usize, RowIndex)> = Vec::with_capacity(max_oids);
    for index in indexes {
        for (ci, (base, indexed)) in columns.iter().enumerate() {
            let oid = if *indexed {
                child_oid(base, &index)
            } else {
                (*base).clone()
            };
            cur_keys.push((ci, index.clone()));
            cur_oids.push(oid);
            if cur_oids.len() >= max_oids {
                chunks.push((
                    std::mem::replace(&mut cur_oids, Vec::with_capacity(max_oids)),
                    std::mem::replace(&mut cur_keys, Vec::with_capacity(max_oids)),
                ));
            }
        }
    }
    if !cur_oids.is_empty() {
        chunks.push((cur_oids, cur_keys));
    }
    // 分块并发：库层 get_many 会按单请求上限把 OID 串行切片，行数多时
    // 单轮采样被拖到秒级。按实时采集同口径分块并并发下发（各块不相交）。
    let batches = join_all(chunks.into_iter().map(|(oids, keys)| async move {
        let (binds, skipped) = get_many_isolated(reader, &oids).await?;
        if skipped > 0 {
            tracing::debug!(
                skipped,
                total = oids.len(),
                "SNMP 定向采样剔除被代理拒绝的 OID"
            );
        }
        // 按响应 OID 反查实例键：async-snmp 明确不保证响应与
        // 请求的位置对应（只保留收到顺序），位置 zip 会在多列
        // 或代理重排时把值错配到其他列/行。
        let pos_by_oid: std::collections::HashMap<&Oid, usize> =
            oids.iter().enumerate().map(|(i, o)| (o, i)).collect();
        let mut out = Vec::with_capacity(binds.len());
        for vb in binds {
            if let Some(&i) = pos_by_oid.get(&vb.oid) {
                out.push((keys[i].clone(), vb));
            }
        }
        Ok::<_, CandidateFailure>((out, skipped, oids.len()))
    }))
    .await;
    let mut out = BTreeMap::new();
    let mut total = 0usize;
    let mut skipped = 0usize;
    for batch in batches {
        let (batch_out, batch_skipped, batch_total) = batch?;
        total += batch_total;
        skipped += batch_skipped;
        for (key, vb) in batch_out {
            if let Some(value) = varbind_value(&vb) {
                out.insert(key, value);
            }
        }
    }
    if out.is_empty() && skipped == total {
        return Err(CandidateFailure::Empty);
    }
    Ok(out)
}

/// 值列执行骨架：定向 GET 缓存行 → 全量 walk / 标量 GET，产出读数。
///
/// cpu / temp / sensors 共用同一骨架，`to_reading` 只负责列语义变换
///（百分比/摄氏度/传感器换算）。skip 过滤按值文本维度（值列无行名）。
pub(crate) async fn exec_value_column<R, T, F>(
    args: ExecArgs<'_, '_, R>,
    col: &Column,
    to_reading: F,
) -> ExecOutput<T>
where
    R: SnmpReader,
    F: Fn(RowIndex, Value) -> Option<T>,
{
    // 定向采样：缓存行索引 GET（行名不重采）
    if let Some(selection) = args.selection {
        let values = get_rows(
            args.reader,
            &[(&col.oid, col.indexed)],
            selection.rows.keys().cloned(),
        )
        .await?;
        let readings: Vec<_> = values
            .into_iter()
            .filter_map(|((_, index), value)| to_reading(index, value))
            .collect();
        if readings.is_empty() {
            return Err(CandidateFailure::Empty);
        }
        return Ok((readings, None));
    }

    if col.indexed {
        let rows = walk_indexed_column_checked(args.reader, &col.oid).await?;
        if rows.is_empty() {
            return Err(CandidateFailure::Empty);
        }
        let mut readings = Vec::new();
        let mut cached = SelectionRows::new();
        for (index, value) in rows {
            // skip 过滤（value 维度，值列无行名）
            if transform::skip_hit(
                &args.candidate.skip,
                None,
                Some(value.to_string()).as_deref(),
            ) {
                continue;
            }
            cached.insert(index.clone(), RowMeta::Plain);
            if let Some(reading) = to_reading(index, value) {
                readings.push(reading);
            }
        }
        if readings.is_empty() {
            return Err(CandidateFailure::Invalid);
        }
        Ok((readings, Some(cached)))
    } else {
        let Some(value) = get_one(args.reader, &col.oid).await else {
            return Err(CandidateFailure::Unsupported);
        };
        let Some(reading) = to_reading(vec![0], value) else {
            return Err(CandidateFailure::Invalid);
        };
        Ok((vec![reading], None))
    }
}
