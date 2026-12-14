//! 三级采集计划解析与探测 OID 冻结。

use std::collections::HashMap;

use async_snmp::Oid;

use super::super::model::{ALL_FAMILIES, Candidate, CollectMode, Family, OsProfile, Pick};
use super::GENERIC_ID;
use super::error::RegistryError;

// 三级解析产物

/// 解析后的单族候选链：本层在前，父族次之，generic 最后（disable 为空）。
#[derive(Debug, Default)]
pub struct ResolvedFamily {
    pub mode: CollectMode,
    pub pick: Pick,
    pub candidates: Vec<Candidate>,
}

/// 解析后的采集计划（运行期消费的唯一入口；`replace`/`disable` 已在
/// 解析期裁剪链）。
#[derive(Debug, Default)]
pub struct ResolvedCollectPlan {
    families: [ResolvedFamily; ALL_FAMILIES.len()],
}

impl ResolvedCollectPlan {
    pub fn family(&self, family: Family) -> &ResolvedFamily {
        &self.families[family.index()]
    }
}

/// 三级解析入口：generic 必须存在，group 已由 validate 校验。
pub(super) fn resolve_all(
    profiles: &[OsProfile],
    groups: &HashMap<&str, &OsProfile>,
) -> Result<HashMap<String, ResolvedCollectPlan>, RegistryError> {
    let generic = groups
        .get(GENERIC_ID)
        .copied()
        .ok_or(RegistryError::MissingGeneric)?;
    let mut plans = HashMap::new();
    for profile in profiles {
        plans.insert(
            profile.id.clone(),
            resolve_profile(profile, groups, generic),
        );
    }
    Ok(plans)
}

/// 单 profile 三级解析。generic 自身不再向自己回退（防环）。
fn resolve_profile(
    profile: &OsProfile,
    groups: &HashMap<&str, &OsProfile>,
    generic: &OsProfile,
) -> ResolvedCollectPlan {
    let is_generic = profile.id == GENERIC_ID;
    let parent = profile
        .group
        .as_deref()
        .and_then(|g| groups.get(g))
        .copied();

    let mut out = ResolvedCollectPlan::default();
    for (idx, family) in ALL_FAMILIES.iter().enumerate() {
        let own = profile.collect.family(*family);
        let parent_plan: Option<&super::model::FamilyPlan> =
            parent.and_then(|p| p.collect.family(*family));
        let generic_plan = generic.collect.family(*family);

        let (mode, pick, mut candidates) = match own {
            Some(own) if own.mode == CollectMode::Disable => {
                out.families[idx] = ResolvedFamily {
                    mode: CollectMode::Disable,
                    pick: own.pick,
                    candidates: Vec::new(),
                };
                continue;
            }
            Some(own) => {
                let mut candidates = own.candidates.clone();
                if own.mode == CollectMode::Inherit
                    && let Some(p) = parent_plan
                {
                    candidates.extend(p.candidates.iter().cloned());
                }
                (own.mode, own.pick, candidates)
            }
            None => {
                // 父族显式禁用是继承语义的一部分：子 profile 未声明该族时
                // 必须继承 disable，且不得再追加 generic 公共链。
                if let Some(parent) = parent_plan
                    && parent.mode == CollectMode::Disable
                {
                    out.families[idx] = ResolvedFamily {
                        mode: CollectMode::Disable,
                        pick: parent.pick,
                        candidates: Vec::new(),
                    };
                    continue;
                }
                let (pick, base) = match parent_plan {
                    Some(p) => (p.pick, p.candidates.clone()),
                    None => (generic_plan.map_or(Pick::Max, |g| g.pick), Vec::new()),
                };
                (CollectMode::Inherit, pick, base)
            }
        };
        // generic 公共链始终是最后兜底（disable 已提前返回；generic 自身除外）
        if !is_generic && let Some(g) = generic_plan {
            candidates.extend(g.candidates.iter().cloned());
        }
        out.families[idx] = ResolvedFamily {
            mode,
            pick,
            candidates,
        };
    }
    out
}

/// 收集全部探测 OID（去重，保序）。
pub(super) fn collect_probe_oids(profiles: &[OsProfile]) -> Vec<Oid> {
    let mut oids = Vec::new();
    for profile in profiles {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        for probe in &matcher.probes {
            if !oids.contains(&probe.oid) {
                oids.push(probe.oid.clone());
            }
        }
    }
    oids
}
