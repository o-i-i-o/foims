//! 识别编排：聚合平台、前缀、描述与探测证据，返回冻结 profile 和采集计划。
//!
//! 无 IO：探测 GET 由采集层执行，值经闭包注入；未命中由 generic 兜底。

mod matching;
mod platform;

pub use platform::{NET_SNMP_ENTERPRISE, PlatformCaps};

use async_snmp::Oid;

use super::model::OsProfile;
use super::registry::{RegistryError, registry};
use matching::{
    ProbeValues, best_same_brand_descr, brand_of, descr_profile, descr_profile_quality,
    enterprise_of, prefix_profile, probe_profile,
};
use platform::{detect_platform, effective_caps};

// 识别结果

/// 识别结果：`profile` 直接进采集（未命中任何规则 = generic 兜底），
/// `brand` / `platform` / `os_version` 用于展示与日志，
/// `caps` 供采集链按平台能力裁剪。
#[derive(Debug)]
pub struct Identity {
    pub profile: &'static OsProfile,
    /// 识别结果的解析后采集计划（注册表冻结数据，直接进解释器）。
    pub plan: &'static super::registry::ResolvedCollectPlan,
    pub brand: &'static str,
    /// 平台规则 id（linux/windows/…，Unknown 为 None）
    pub platform: Option<&'static str>,
    /// 内核/系统版本（展示用，示例格式需实测校准）
    pub os_version: Option<String>,
    pub caps: PlatformCaps,
}

/// 识别入口：输入 sysObjectID 与 sysDescr（均可缺失）。
///
/// `probe_values` 为探测取值闭包（oid → 响应值文本）：静态证据（前缀/
/// 关键词/正则）全部未命中且注册表存在探测规则时由调用方预取 GET 值后
/// 注入；传 `None` 跳过探测通道（仅静态识别的调用方，如台账采集）。
pub fn identify(
    object_id: Option<&Oid>,
    descr: Option<&str>,
    probe_values: Option<ProbeValues<'_>>,
) -> Result<Identity, RegistryError> {
    let registry = registry()?;
    let descr = descr.map(str::trim).filter(|s| !s.is_empty());
    let agent = object_id.and_then(enterprise_of);

    // —— 平台（吸收代码）：sysDescr OS 词强证据；agent 企业号弱证据 ——
    let platform_match = detect_platform(descr, agent);
    if let Some((rule, strong)) = &platform_match {
        if !*strong {
            tracing::debug!("SNMP 平台识别（弱证据）: agent 企业号命中 {}", rule.id);
        }
    } else if agent == Some(NET_SNMP_ENTERPRISE) {
        tracing::debug!("SNMP 平台识别: agent 为 net-snmp，跨 OS，不能定位平台");
    }
    let os_version =
        platform_match.and_then(|(rule, _)| descr.and_then(|d| (rule.version_parser)(d)));

    // —— 前缀通道：最长前缀胜出；同长并列按关键词计数 → 注册表顺序 ——
    let prefix_match = object_id.and_then(|oid| prefix_profile(registry, oid, descr));
    if let Some((profile, prefix)) = &prefix_match {
        let dotted = prefix
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".");
        tracing::debug!("SNMP 识别前缀通道: {dotted} 命中 {}", profile.id);
    }

    // —— 描述通道：注册表顺序首个命中（词元关键词或正则）——
    let descr_match = descr.and_then(|text| descr_profile(registry, text));
    // 品牌短词可能先于 OS 规则命中粗级 profile。仅当前缀已确认同品牌时，
    // 在该品牌的描述命中中改选约束更具体者；跨品牌 OEM 冲突不变。
    let descr_match = match (&prefix_match, descr_match) {
        (Some((a, _)), Some(first)) if a.brand == first.brand => descr
            .and_then(|text| best_same_brand_descr(registry, text, &a.brand))
            .or(Some(first)),
        _ => descr_match,
    };

    // —— 聚合：双通道一致 → 该 profile；
    //   同品牌（前缀命中父族/品牌级、描述词命中其 OS 级细分或反之）
    //   视为包含关系而非冲突，比较具体度（已命中前缀弧长 vs 描述词
    //   profile 声明的最长前缀弧长）取更具体者；
    //   跨品牌才是真冲突 → 描述词胜出（OEM 设备 sysObjectID 不可信，
    //   沿用 11 + comware → H3C 语义）——
    let matched = match (prefix_match, descr_match) {
        (Some((a, _)), Some(b)) if a.id == b.id => Some(a),
        (Some((a, prefix)), Some(b)) if a.brand == b.brand => {
            // 比较 profile 匹配质量，而不是只读 b 声明的 OID 深度：纯
            // sysDescr 命中的 OS 细分没有 OID 深度，也应压过企业根粗前缀；
            // 型号级深前缀仍凭更长的 OID 质量胜出。
            let descr_quality = descr_profile_quality(b);
            if descr_quality > prefix.len() {
                tracing::debug!(
                    "SNMP 识别同品牌细化: 前缀 {} 质量 {}，描述词命中 {} 质量 {descr_quality}",
                    a.id,
                    prefix.len(),
                    b.id
                );
                Some(b)
            } else {
                Some(a)
            }
        }
        (Some((a, _)), Some(b)) => {
            tracing::info!(
                "SNMP 识别冲突: 前缀指向 {}（{}），描述词指向 {}（{}），描述词胜出",
                a.id,
                a.brand,
                b.id,
                b.brand
            );
            Some(b)
        }
        (Some((a, _)), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    // —— 探测通道：静态证据全未命中时按声明顺序逐规则裁决（多条 AND）——
    let matched = matched.or_else(|| probe_profile(registry, probe_values));

    let profile = matched.unwrap_or_else(|| {
        tracing::debug!("SNMP 识别未命中，回落 generic 兜底 profile");
        registry.generic()
    });
    // 采集计划必须与识别 profile 一一对应；缺失时返回错误，不能改用
    // generic 计划继续采集无关 OID。
    let plan = registry.plan_for(&profile.id)?;
    let brand = brand_of(profile);
    let caps = effective_caps(platform_match.map(|(rule, _)| rule), agent);
    Ok(Identity {
        profile,
        plan,
        brand,
        platform: platform_match.map(|(rule, _)| rule.id),
        os_version,
        caps,
    })
}

#[cfg(test)]
mod tests;
