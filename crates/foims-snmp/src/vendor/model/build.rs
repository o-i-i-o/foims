//! TOML schema → 运行时 profile 的转换与字段级错误。

use std::collections::BTreeMap;

use async_snmp::Oid;
use regex::Regex;
use thiserror::Error;

use super::runtime::*;
use super::schema::*;

/// 转换错误：携带来源与字段路径，供注册表加载错误保留完整上下文。
#[derive(Debug, Error, Clone)]
#[error("{0}")]
pub struct BuildError(String);

impl BuildError {
    fn new(context: &str, path: &str, msg: impl std::fmt::Display) -> Self {
        Self(format!("{context}: {path}: {msg}"))
    }

    pub(in crate::vendor) fn detail(&self) -> &str {
        &self.0
    }

    fn missing_role(context: &str, path: &str, role: &str) -> Self {
        Self::new(context, path, format!("缺少 role={role} 列"))
    }
}

type BuildResult<T> = Result<T, BuildError>;

/// 点分 OID 字符串 → Oid。
fn parse_oid(context: &str, path: &str, s: &str) -> BuildResult<Oid> {
    let arcs: Vec<u32> = s
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| {
            p.parse::<u32>()
                .map_err(|_| BuildError::new(context, path, format!("OID 段非法: {s}")))
        })
        .collect::<BuildResult<_>>()?;
    if arcs.is_empty() {
        return Err(BuildError::new(context, path, format!("OID 为空: {s}")));
    }
    Ok(Oid::new(arcs))
}

fn parse_probe(context: &str, path: &str, p: ProbeToml) -> BuildResult<Probe> {
    let oid = parse_oid(context, &format!("{path}.oid"), &p.oid)?;
    let op = match p.op.as_deref() {
        None => ProbeOp::Exists,
        Some(s) => ProbeOp::parse(s).ok_or_else(|| {
            BuildError::new(context, &format!("{path}.op"), format!("未知 op: {s}"))
        })?,
    };
    let value = p.value.unwrap_or_default();
    if op != ProbeOp::Exists && value.is_empty() {
        return Err(BuildError::new(
            context,
            &format!("{path}.value"),
            "该 op 需要 value",
        ));
    }
    // 正则启动期编译：写错即构建失败，避免运行期每轮重编译且静默不命中
    let regex = if op == ProbeOp::Regex {
        Some(Regex::new(&value).map_err(|e| {
            BuildError::new(
                context,
                &format!("{path}.value"),
                format!("探测正则编译失败: {e}"),
            )
        })?)
    } else {
        None
    };
    Ok(Probe {
        oid,
        op,
        value,
        regex,
    })
}

pub(in crate::vendor) fn build_matcher(context: &str, m: MatchToml) -> BuildResult<Matcher> {
    let mut sysobjectid = Vec::new();
    for (i, s) in m.sysobjectid.iter().enumerate() {
        sysobjectid.push(
            parse_oid(context, &format!("match.sysobjectid[{i}]"), s)?
                .arcs()
                .to_vec(),
        );
    }
    let mut descr_regex = Vec::new();
    for (i, s) in m.descr_regex.iter().enumerate() {
        descr_regex.push(Regex::new(s).map_err(|e| {
            BuildError::new(
                context,
                &format!("match.descr_regex[{i}]"),
                format!("正则编译失败: {e}"),
            )
        })?);
    }
    let mut probes = Vec::new();
    for (i, p) in m.probes.into_iter().enumerate() {
        probes.push(parse_probe(context, &format!("match.probes[{i}]"), p)?);
    }
    Ok(Matcher {
        sysobjectid,
        descr_keywords: m.descr_keywords,
        descr_regex,
        probes,
    })
}

fn build_column(context: &str, path: &str, c: ColumnToml) -> BuildResult<Column> {
    let unit = match &c.unit {
        None => None,
        Some(s) => Some(Unit::parse(s).ok_or_else(|| {
            BuildError::new(context, &format!("{path}.unit"), format!("未知单位: {s}"))
        })?),
    };
    Ok(Column {
        oid: parse_oid(context, &format!("{path}.oid"), &c.oid)?,
        indexed: c.indexed.unwrap_or(true),
        unit,
        precision: c.precision,
        divisor: c.divisor.unwrap_or(1),
        multiplier: c.multiplier.unwrap_or(1),
    })
}

fn build_fields(
    context: &str,
    path: &str,
    fields: Vec<FieldToml>,
) -> BuildResult<Vec<(String, Column)>> {
    fields
        .into_iter()
        .enumerate()
        .map(|(i, f)| {
            let path = format!("{path}.field[{i}]({})", f.role);
            Ok((
                f.role,
                build_column(
                    context,
                    &path,
                    ColumnToml {
                        oid: f.oid,
                        indexed: f.indexed,
                        unit: f.unit,
                        precision: f.precision,
                        divisor: f.divisor,
                        multiplier: f.multiplier,
                    },
                )?,
            ))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum RoleRequirement {
    Optional,
    Required,
}

fn take_role(
    context: &str,
    fields: &mut Vec<(String, Column)>,
    role: &str,
    path: &str,
    requirement: RoleRequirement,
) -> BuildResult<Option<Column>> {
    let idx = fields.iter().position(|(r, _)| r == role);
    match idx {
        Some(i) => Ok(Some(fields.remove(i).1)),
        None => match requirement {
            RoleRequirement::Required => Err(BuildError::missing_role(context, path, role)),
            RoleRequirement::Optional => Ok(None),
        },
    }
}

/// 取必需角色列：缺失即构建失败，返回非 Option 值。
fn take_required_role(
    context: &str,
    fields: &mut Vec<(String, Column)>,
    role: &str,
    path: &str,
) -> BuildResult<Column> {
    take_role(context, fields, role, path, RoleRequirement::Required)?
        .ok_or_else(|| BuildError::missing_role(context, path, role))
}

pub(in crate::vendor) fn build_candidate(
    context: &str,
    family: Family,
    c: CandidateToml,
) -> BuildResult<Candidate> {
    let path = format!("{context}:collect.{}.candidate", family.key());
    let mut require_caps = Vec::new();
    for (i, s) in c.require_caps.iter().enumerate() {
        require_caps.push(CapsKey::parse(s).ok_or_else(|| {
            BuildError::new(
                context,
                &format!("{path}.require_caps[{i}]"),
                format!("未知能力: {s}"),
            )
        })?);
    }
    let mut skip = Vec::new();
    for (i, s) in c.skip.into_iter().enumerate() {
        let field = SkipField::parse(&s.field).ok_or_else(|| {
            BuildError::new(
                context,
                &format!("{path}.skip[{i}].field"),
                format!("未知字段: {}", s.field),
            )
        })?;
        let op = SkipOp::parse(&s.op).ok_or_else(|| {
            BuildError::new(
                context,
                &format!("{path}.skip[{i}].op"),
                format!("未知比较符: {}", s.op),
            )
        })?;
        skip.push(SkipRule {
            field,
            op,
            value: s.value,
        });
    }
    let mut states = BTreeMap::new();
    if let Some(map) = c.states {
        for (k, v) in map {
            let key = k.parse::<i64>().map_err(|_| {
                BuildError::new(context, &format!("{path}.states.{k}"), "状态键必须为整数")
            })?;
            states.insert(key, v);
        }
    }

    let kind = match c.kind.as_deref() {
        None => {
            let mut columns = c.column.into_iter();
            let first = columns.next();
            if columns.next().is_some() {
                return Err(BuildError::new(
                    context,
                    &path,
                    "值列候选需要恰好 1 个 column",
                ));
            }
            match first {
                Some(col) => CandidateKind::Columns(Box::new(build_column(
                    context,
                    &format!("{path}.column[0]"),
                    col,
                )?)),
                None => {
                    return Err(BuildError::new(context, &path, "值列候选缺少 column"));
                }
            }
        }
        Some("pool") => {
            let mut fields = build_fields(context, &path, c.field)?;
            CandidateKind::Pool(PoolFields {
                name: take_role(
                    context,
                    &mut fields,
                    "name",
                    &path,
                    RoleRequirement::Optional,
                )?,
                used: take_role(
                    context,
                    &mut fields,
                    "used",
                    &path,
                    RoleRequirement::Optional,
                )?,
                free: take_role(
                    context,
                    &mut fields,
                    "free",
                    &path,
                    RoleRequirement::Optional,
                )?,
                total: take_role(
                    context,
                    &mut fields,
                    "total",
                    &path,
                    RoleRequirement::Optional,
                )?,
            })
        }
        Some("entity") => {
            let mut fields = build_fields(context, &path, c.field)?;
            let usage = take_required_role(context, &mut fields, "usage", &path)?;
            CandidateKind::Entity(EntityFields {
                usage,
                size_mega: take_role(
                    context,
                    &mut fields,
                    "size_mega",
                    &path,
                    RoleRequirement::Optional,
                )?,
                size_bytes: take_role(
                    context,
                    &mut fields,
                    "size_bytes",
                    &path,
                    RoleRequirement::Optional,
                )?,
            })
        }
        Some("percent") => {
            let mut fields = build_fields(context, &path, c.field)?;
            let percent = take_required_role(context, &mut fields, "percent", &path)?;
            CandidateKind::Percent(PercentFields {
                percent,
                total: take_role(
                    context,
                    &mut fields,
                    "total",
                    &path,
                    RoleRequirement::Optional,
                )?,
            })
        }
        Some("storage") => CandidateKind::HrStorage {
            storage_type: StorageType::parse(c.hr_type.as_deref().unwrap_or("ram")).ok_or_else(
                || {
                    BuildError::new(
                        context,
                        &format!("{path}.hr_type"),
                        "行类型须为 ram|fixed_disk",
                    )
                },
            )?,
        },
        Some("entity_sensors") => CandidateKind::EntitySensors,
        Some("counters") => CandidateKind::UcdCpuCounters,
        Some(other) => {
            return Err(BuildError::new(
                context,
                &format!("{path}.kind"),
                format!("未知候选形态: {other}"),
            ));
        }
    };
    let sensor = match c.sensor.as_deref() {
        None => None,
        Some(s) => Some(SensorKind::parse(s).ok_or_else(|| {
            BuildError::new(
                context,
                &format!("{path}.sensor"),
                format!("未知传感器类型: {s}"),
            )
        })?),
    };
    if matches!(kind, CandidateKind::Columns(_)) && family == Family::Sensors && sensor.is_none() {
        return Err(BuildError::new(
            context,
            &format!("{path}.sensor"),
            "传感器列候选必须声明 sensor 类型",
        ));
    }

    Ok(Candidate {
        require_caps,
        require_prev: c.require_prev,
        skip,
        states,
        sensor,
        kind,
    })
}

pub(in crate::vendor) fn build_family(
    context: &str,
    family: Family,
    f: FamilyToml,
) -> BuildResult<FamilyPlan> {
    let mode = match f.mode.as_deref() {
        None => CollectMode::Inherit,
        Some("inherit") => CollectMode::Inherit,
        Some("replace") => CollectMode::Replace,
        Some("disable") => CollectMode::Disable,
        Some(other) => {
            return Err(BuildError::new(
                context,
                &format!("collect.{}.mode", family.key()),
                format!("未知模式: {other}"),
            ));
        }
    };
    let pick = match f.pick.as_deref() {
        None => Pick::Max,
        Some("max") => Pick::Max,
        Some("first") => Pick::First,
        Some(other) => {
            return Err(BuildError::new(
                context,
                &format!("collect.{}.pick", family.key()),
                format!("未知行聚合: {other}"),
            ));
        }
    };
    let mut candidates = Vec::new();
    for c in f.candidate {
        candidates.push(build_candidate(context, family, c)?);
    }
    Ok(FamilyPlan {
        mode,
        pick,
        candidates,
    })
}

pub(in crate::vendor) fn build_collect(context: &str, c: CollectToml) -> BuildResult<CollectPlan> {
    let mut plan = CollectPlan::default();
    let entries = [
        (Family::Cpu, c.cpu),
        (Family::Mem, c.mem),
        (Family::Temp, c.temp),
        (Family::Storage, c.storage),
        (Family::Sensors, c.sensors),
    ];
    for (family, toml) in entries {
        if let Some(f) = toml {
            let built = build_family(context, family, f)?;
            *plan.family_mut(family) = Some(built);
        }
    }
    Ok(plan)
}

pub(in crate::vendor) fn build_profile(context: &str, p: ProfileToml) -> BuildResult<OsProfile> {
    let kind = match p.kind.as_str() {
        "group" => ProfileKind::Group,
        "os" => ProfileKind::Os,
        other => {
            return Err(BuildError::new(
                context,
                "kind",
                format!("未知类别: {other}"),
            ));
        }
    };
    let matcher = match p.match_ {
        None => None,
        Some(m) => Some(build_matcher(context, m)?),
    };
    let collect = match p.collect {
        None => CollectPlan::default(),
        Some(c) => build_collect(context, c)?,
    };
    let display_name = p.display_name.clone().unwrap_or_else(|| p.id.clone());
    Ok(OsProfile {
        id: p.id,
        kind,
        group: p.group,
        brand: p.brand.unwrap_or_default(),
        display_name,
        matcher,
        collect,
        fans_required: p.fans_required,
        source: context.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Family::index 必须与 ALL_FAMILIES 的声明顺序一致：ResolvedCollectPlan
    /// 按 index() 存取族，两者漂移会导致族数据错位（曾用运行期线性查找兜底）。
    #[test]
    fn family_index_与_all_families_对齐() {
        for (idx, family) in ALL_FAMILIES.iter().enumerate() {
            assert_eq!(family.index(), idx);
        }
    }

    #[test]
    fn schema_列候选解析() {
        let text = r#"
[[profile]]
id = "t"
kind = "os"
brand = "T"
[profile.match]
sysobjectid = ["1.3.6.1.4.1.9"]
descr_keywords = ["t"]
[profile.collect.cpu]
pick = "max"
[[profile.collect.cpu.candidate]]
[[profile.collect.cpu.candidate.column]]
oid = "1.3.6.1.4.1.9.9.1"
precision = -1
"#;
        let file: ProfilesFile = toml::from_str(text).unwrap();
        let profile = build_profile("test", file.profile.into_iter().next().unwrap()).unwrap();
        let cpu = profile.collect.cpu.unwrap();
        assert_eq!(cpu.pick, Pick::Max);
        assert_eq!(cpu.candidates.len(), 1);
        assert!(matches!(cpu.candidates[0].kind, CandidateKind::Columns(_)));
    }

    #[test]
    fn schema_非法oid报错带路径() {
        let text = r#"
[[profile]]
id = "t"
kind = "os"
brand = "T"
[[profile.collect.cpu.candidate]]
[[profile.collect.cpu.candidate.column]]
oid = "1.x.3"
"#;
        let file: ProfilesFile = toml::from_str(text).unwrap();
        let err = build_profile("test", file.profile.into_iter().next().unwrap()).unwrap_err();
        assert!(
            err.0.contains("collect.cpu.candidate.column[0].oid"),
            "{}",
            err.0
        );
    }

    #[test]
    fn schema_正则编译失败报错() {
        let text = r#"
[[profile]]
id = "t"
kind = "os"
brand = "T"
[profile.match]
descr_regex = ["([a"]
"#;
        let file: ProfilesFile = toml::from_str(text).unwrap();
        let err = build_profile("test", file.profile.into_iter().next().unwrap()).unwrap_err();
        assert!(err.0.contains("descr_regex"), "{}", err.0);
    }

    /// 内置/社区 profile 正则自检：注册表加载即编译全部
    /// descr_regex（不可编译会启动失败）；此处额外断言无双重反斜杠
    /// （TOML 转义错误会把 `\w` 变成字面量 `\\w`，导致规则永不命中）。
    #[test]
    fn 内置profile正则_可编译且无双重转义() {
        for profile in crate::vendor::registry().unwrap().iter() {
            let Some(matcher) = &profile.matcher else {
                continue;
            };
            for pattern in &matcher.descr_regex {
                assert!(
                    !pattern.as_str().contains("\\\\"),
                    "profile {} 正则疑似双重转义: {}",
                    profile.id,
                    pattern.as_str()
                );
            }
        }
    }
}
