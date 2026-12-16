//! profile 继承关系、必需候选与现场覆盖的运行期语义校验。

use std::collections::HashMap;

use super::super::model::{ALL_FAMILIES, CollectMode, OsProfile, ProfileKind};
use super::audit::{
    MAX_CANDIDATES_PER_PROFILE, declared_candidate_count, duplicated_prefix_owners, is_site_source,
};
use super::error::RegistryError;
use super::GENERIC_ID;

pub(super) fn validate(profiles: &[OsProfile]) -> Result<(), RegistryError> {
    validate_body(profiles)
}

/// 语义校验 + 三级解析。所有非法继承与空 replace 均返回带 profile 的错误。
fn validate_body(profiles: &[OsProfile]) -> Result<(), RegistryError> {
    // generic 保留 id 校验
    for profile in profiles.iter() {
        if profile.id == GENERIC_ID && profile.kind != ProfileKind::Group {
            return Err(RegistryError::GenericNotGroup);
        }
    }
    // group 归属合法性
    let groups: HashMap<&str, &OsProfile> = profiles
        .iter()
        .filter(|p| p.kind == ProfileKind::Group)
        .map(|p| (p.id.as_str(), p))
        .collect();
    let mut oversized_site = 0usize;
    for profile in profiles.iter() {
        match (&profile.group, profile.kind) {
            (Some(_), ProfileKind::Group) => {
                return Err(RegistryError::GroupNested {
                    profile: profile.id.clone(),
                });
            }
            (Some(group_id), ProfileKind::Os) => {
                if group_id == GENERIC_ID {
                    return Err(RegistryError::GroupPointsGeneric {
                        profile: profile.id.clone(),
                    });
                }
                if !groups.contains_key(group_id.as_str()) {
                    return Err(RegistryError::UnknownGroup {
                        profile: profile.id.clone(),
                        group: group_id.clone(),
                    });
                }
            }
            (None, ProfileKind::Os) if profile.brand.is_empty() => {
                return Err(RegistryError::MissingBrand {
                    profile: profile.id.clone(),
                });
            }
            _ => {}
        }
        // replace 族无候选 = 隔离意图与空声明矛盾
        for family in ALL_FAMILIES {
            let Some(family_plan) = profile.collect.family(family) else {
                continue;
            };
            if family_plan.mode == CollectMode::Replace && family_plan.candidates.is_empty() {
                return Err(RegistryError::EmptyReplace {
                    profile: profile.id.clone(),
                    family: family.key(),
                });
            }
        }
        // 候选数审计：内置数据门禁见测试 `内置profile_静态审计`；
        // 运行期仅现场覆盖引入的超限告警。
        let count = declared_candidate_count(profile);
        if count > MAX_CANDIDATES_PER_PROFILE {
            tracing::debug!(
                "SNMP profile {} 候选数 {count} 超过 {MAX_CANDIDATES_PER_PROFILE}（探测成本随候选数线性增长）",
                profile.id
            );
            if is_site_source(&profile.source) {
                oversized_site += 1;
            }
        }
    }
    if oversized_site > 0 {
        tracing::warn!(
            "现场覆盖 SNMP profile 候选数超过 {MAX_CANDIDATES_PER_PROFILE} 的有 {oversized_site} 条（探测成本随候选数线性增长；明细见 debug 日志）"
        );
    }

    // sysobjectid 前缀审计：完全重复属上游 OEM/同企业号多 OS 变体常态，
    // 内置数据门禁见测试 `内置profile_静态审计`；运行期仅现场覆盖引入的
    // 重复告警。包含关系（正常层级匹配）仅 debug 留痕。
    let duplicated = duplicated_prefix_owners(profiles.iter());
    let mut duplicate_site = 0usize;
    for (prefix, owners) in &duplicated {
        let Some((first, rest)) = owners.split_first() else {
            continue;
        };
        for &profile in rest {
            tracing::debug!(
                "SNMP profile 前缀重复: {} 与 {} 完全重复于 {prefix}（注册表序在前者胜出）",
                profile.id,
                first.id
            );
            if is_site_source(&profile.source) || is_site_source(&first.source) {
                duplicate_site += 1;
            }
        }
    }
    if duplicate_site > 0 {
        tracing::warn!(
            "现场覆盖 SNMP profile 引入 {duplicate_site} 处前缀完全重复（与内置或其他现场 profile 冲突；明细见 debug 日志）"
        );
    }

    // 前缀包含关系（正常层级匹配）：仅 debug 留痕
    let mut declared: Vec<(Vec<u32>, &str)> = Vec::new();
    for profile in profiles.iter() {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        for prefix in &matcher.sysobjectid {
            for (other, other_owner) in &declared {
                let contained =
                    prefix.starts_with(other.as_slice()) || other.starts_with(prefix.as_slice());
                if contained {
                    tracing::debug!(
                        "SNMP profile 前缀层级: {} 与 {other_owner} 存在包含关系（正常层级匹配）",
                        profile.id
                    );
                }
            }
            declared.push((prefix.clone(), profile.id.as_str()));
        }
    }

    Ok(())
}
