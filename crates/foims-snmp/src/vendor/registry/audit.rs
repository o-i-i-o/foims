//! profile 候选数与 sysObjectID 重复前缀的静态审计。

use std::collections::BTreeMap;

use super::super::model::{ALL_FAMILIES, OsProfile};
use super::source::PROFILE_DIRS;

pub(super) const MAX_CANDIDATES_PER_PROFILE: usize = 16;

/// 现场覆盖来源判定：内置 profile 的 source 是嵌入文件名，现场覆盖为目录路径。
pub(super) fn is_site_source(source: &str) -> bool {
    PROFILE_DIRS.iter().any(|dir| source.starts_with(dir))
}

/// profile 自身声明的候选总数（不含三级继承）。
pub(super) fn declared_candidate_count(profile: &OsProfile) -> usize {
    ALL_FAMILIES
        .iter()
        .map(|f| {
            profile
                .collect
                .family(*f)
                .map_or(0, |fp| fp.candidates.len())
        })
        .sum()
}

/// 完全重复的 sysobjectid 前缀 → 声明它的 profile 列表（注册表顺序）。
///
/// 静态数据审计的单一实现：运行期只用于 debug 与现场覆盖告警，测试
/// （`内置profile_静态审计`）用其对内置数据做门禁。重复系上游 OEM/
/// 同企业号多 OS 变体常态，裁决由 identify 的前缀质量 + 注册表顺序完成，
/// 因此不拒绝加载。
pub(super) fn duplicated_prefix_owners<'a>(
    profiles: impl IntoIterator<Item = &'a OsProfile>,
) -> BTreeMap<String, Vec<&'a OsProfile>> {
    let mut declared: BTreeMap<String, Vec<&OsProfile>> = BTreeMap::new();
    for profile in profiles {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        for prefix in &matcher.sysobjectid {
            let dotted = prefix
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(".");
            declared.entry(dotted).or_default().push(profile);
        }
    }
    declared.retain(|_, owners| owners.len() > 1);
    declared
}
