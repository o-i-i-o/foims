//! sysObjectID 前缀、sysDescr 描述与主动探测通道的 profile 裁决。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use async_snmp::Oid;

use super::super::model::{OsProfile, Probe, ProbeOp};
use super::super::registry::Registry;
use super::platform::{DESCR_MATCH_MIN_QUALITY, is_platform_agent};

/// 描述通道结果缓存：注册表冻结后映射确定；容量上限防止异常长尾描述撑大内存。
pub(super) static DESCR_PROFILE_CACHE: LazyLock<
    Mutex<HashMap<String, Option<&'static OsProfile>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));
const DESCR_PROFILE_CACHE_MAX: usize = 512;

/// brand 字符串静态化：Registry 冻结于 static（LazyLock），经其取得的
/// 内部借用即 'static，无需任何不安全代码。
pub(super) fn brand_of(profile: &'static OsProfile) -> &'static str {
    profile.brand.as_str()
}

/// 同品牌描述命中中选规则字面约束最长者，同长度再比较 OID 深度；
/// 不改动无 OID 或跨品牌时的既有「注册表首个命中」语义。
pub(super) fn best_same_brand_descr(
    registry: &'static Registry,
    descr: &str,
    brand: &str,
) -> Option<&'static OsProfile> {
    let tokens = vendor_tokens(&descr.to_lowercase());
    let mut best: Option<(&'static OsProfile, usize, usize)> = None;
    for profile in registry.iter() {
        if profile.brand != brand {
            continue;
        }
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        let keyword_quality = matcher
            .descr_keywords
            .iter()
            .filter(|k| keyword_hit(&tokens, k))
            .map(|k| k.chars().filter(|c| c.is_ascii_alphanumeric()).count())
            .max();
        let regex_quality = matcher
            .descr_regex
            .iter()
            .filter(|re| re.is_match(descr))
            .map(|re| re.as_str().chars().filter(|c| c.is_alphanumeric()).count())
            .max();
        let Some(rule_quality) = keyword_quality.max(regex_quality) else {
            continue;
        };
        let depth = profile_depth(profile);
        let replace = best.is_none_or(|(_, old_rule, old_depth)| {
            rule_quality > old_rule || (rule_quality == old_rule && depth > old_depth)
        });
        if replace {
            best = Some((profile, rule_quality, depth));
        }
    }
    best.map(|(profile, _, _)| profile)
}

/// 同品牌聚合时描述 profile 的匹配质量：优先采用其声明的 OID 深度；纯
/// sysDescr 命中没有 OID 深度，但其 OS 规则至少比企业根/品牌前缀具体一级，
/// 避免 0 让粗前缀截胡。型号级深前缀仍可凭更长 OID 胜出。
pub(super) fn descr_profile_quality(profile: &'static OsProfile) -> usize {
    profile_depth(profile).max(DESCR_MATCH_MIN_QUALITY)
}

/// profile 的识别具体度：声明的最长 sysObjectID 前缀弧长（无前缀为 0）。
fn profile_depth(profile: &'static OsProfile) -> usize {
    profile
        .matcher
        .as_ref()
        .and_then(|m| m.sysobjectid.iter().map(Vec::len).max())
        .unwrap_or(0)
}

/// sysObjectID → IANA 企业号（第 7 弧，须位于 1.3.6.1.4.1 之下）。
pub(super) fn enterprise_of(object_id: &Oid) -> Option<u32> {
    let arcs = object_id.arcs();
    (arcs.len() >= 7 && arcs.starts_with(&[1, 3, 6, 1, 4, 1])).then(|| arcs[6])
}

/// 前缀通道：全部 kind=os profile 中找 sysobjectid 前缀命中者。
/// 最长前缀胜出；同长并列 → descr_keywords 命中词数多者 → 注册表顺序
///（先声明者优先，见 tie_break）。
pub(super) fn prefix_profile(
    registry: &'static Registry,
    object_id: &Oid,
    descr: Option<&str>,
) -> Option<(&'static OsProfile, &'static [u32])> {
    let arcs = object_id.arcs();
    if arcs.len() < 7 || !arcs.starts_with(&[1, 3, 6, 1, 4, 1]) {
        return None;
    }
    if is_platform_agent(arcs[6]) {
        return None;
    }
    let tokens = descr.map(vendor_tokens);
    let mut best: Option<(&'static OsProfile, &'static [u32], usize)> = None;
    for profile in registry.iter() {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        // 同一 profile 可能声明企业根与多个型号级包含前缀，必须取最长命中项；
        // 用 find 取首个会让深层 OID 仍按企业根长度参与跨 profile 比较。
        let Some(prefix) = matcher
            .sysobjectid
            .iter()
            .filter(|prefix| arcs.starts_with(prefix))
            .max_by_key(|prefix| prefix.len())
        else {
            continue;
        };
        let keyword_hits = tokens
            .as_ref()
            .map(|tk| {
                matcher
                    .descr_keywords
                    .iter()
                    .filter(|k| keyword_hit(tk, k))
                    .count()
            })
            .unwrap_or(0);
        let candidate = (profile, prefix.as_slice(), keyword_hits);
        best = Some(match best {
            None => candidate,
            Some(current) => tie_break(current, candidate),
        });
    }
    best.map(|(profile, prefix, _)| (profile, prefix))
}

/// 同长并列裁决：关键词命中数多者 → 注册表顺序先声明者优先。
/// 注册表顺序与旧 identify() 遍历序一致（内置品牌文件在前、社区文件按名序），
/// 精确吸收旧「同长时先遍历者保留」语义（一次性导入数据存在 30 组重复前缀，
/// 旧代码中同长死规则不生效，此处保持同一裁决）。
fn tie_break(
    current: (&'static OsProfile, &'static [u32], usize),
    candidate: (&'static OsProfile, &'static [u32], usize),
) -> (&'static OsProfile, &'static [u32], usize) {
    match current.1.len().cmp(&candidate.1.len()) {
        std::cmp::Ordering::Greater => current,
        std::cmp::Ordering::Less => candidate,
        std::cmp::Ordering::Equal => match current.2.cmp(&candidate.2) {
            std::cmp::Ordering::Greater => current,
            std::cmp::Ordering::Less => candidate,
            // 并列保持先声明者（注册表顺序确定性，替代旧内置优先语义）
            std::cmp::Ordering::Equal => current,
        },
    }
}

/// 描述通道：注册表顺序首个命中者（词元关键词全词命中或正则命中）。
///
/// 结果按 sysDescr 缓存（注册表冻结 ⇒ 结果确定），命中缓存跳过全表扫描。
pub(super) fn descr_profile(
    registry: &'static Registry,
    descr: &str,
) -> Option<&'static OsProfile> {
    {
        let cache = DESCR_PROFILE_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(hit) = cache.get(descr) {
            return *hit;
        }
    }
    let result = descr_profile_uncached(registry, descr);
    let mut cache = DESCR_PROFILE_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if cache.len() < DESCR_PROFILE_CACHE_MAX {
        cache.insert(descr.to_string(), result);
    }
    result
}

fn descr_profile_uncached(registry: &'static Registry, descr: &str) -> Option<&'static OsProfile> {
    let lowered = descr.to_lowercase();
    let tokens: Vec<String> = vendor_tokens(&lowered);
    for profile in registry.iter() {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        let keyword_hit = matcher
            .descr_keywords
            .iter()
            .any(|k| keyword_hit(&tokens, k));
        if keyword_hit {
            return Some(profile);
        }
        let regex_hit = matcher.descr_regex.iter().any(|re| re.is_match(descr));
        if regex_hit {
            return Some(profile);
        }
    }
    None
}

/// 探测取值闭包（oid → 响应值文本）：GET 执行在采集层完成，识别层只做
/// 给定结果后的裁决（vendor 无 IO）。
pub(super) type ProbeValues<'a> = &'a dyn Fn(&Oid) -> Option<String>;

/// 探测通道：按注册表顺序逐条评估带探测规则的 profile（多条 AND），
/// 首个全命中者生效。
pub(super) fn probe_profile(
    registry: &'static Registry,
    probe_values: Option<ProbeValues<'_>>,
) -> Option<&'static OsProfile> {
    let get_value = probe_values?;
    for profile in registry.iter() {
        let Some(matcher) = &profile.matcher else {
            continue;
        };
        if matcher.probes.is_empty() {
            continue;
        }
        let hit = matcher
            .probes
            .iter()
            .all(|probe| probe_hit(probe, get_value));
        if hit {
            tracing::debug!(
                "SNMP 识别探测通道命中 {}（{} 项检查）",
                profile.id,
                matcher.probes.len()
            );
            return Some(profile);
        }
    }
    None
}

/// 单条探测比对：Exists 只看有值，其余按值文本比对（响应值文本化由
/// 采集层闭包完成）。
fn probe_hit(probe: &Probe, get_value: ProbeValues<'_>) -> bool {
    let value = match get_value(&probe.oid) {
        Some(v) => v,
        None => return false,
    };
    match probe.op {
        ProbeOp::Exists => true,
        ProbeOp::Eq => value == probe.value,
        ProbeOp::Ne => value != probe.value,
        ProbeOp::Has => value.contains(&probe.value),
        ProbeOp::Starts => value.starts_with(&probe.value),
        ProbeOp::Regex => probe.regex.as_ref().is_some_and(|re| re.is_match(&value)),
    }
}

/// sysDescr 词边界分词（小写，非字母数字切分）：子串匹配会被
/// "ship"/"Sharp" 之类无关词误命中。
fn vendor_tokens(descr: &str) -> Vec<String> {
    descr
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// 厂商关键词命中：关键词按同规则分词后全词元出现——单词词即词边界
/// 精确匹配；连字符/多词品牌（tp-link、versatile routing platform）
/// 按全词元命中。
fn keyword_hit(tokens: &[String], keyword: &str) -> bool {
    keyword
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|k| !k.is_empty())
        .all(|k| tokens.iter().any(|t| t == k))
}
