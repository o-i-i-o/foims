//! 操作系统平台规则、企业号弱证据与版本描述解析。

use super::super::model::CapsKey;

// 平台域

/// net-snmp 的 IANA 企业号：跨 OS 的 agent 软件，只能证明「装了 net-snmp」，
/// 不能定位平台，但可证明 UCD/LM-SENSORS 可用（随 agent 提供）。
pub const NET_SNMP_ENTERPRISE: u32 = 8072;

/// IANA 企业号在 sysObjectID 中的前缀长度（1.3.6.1.4.1.<enterprise>）。
const ENTERPRISE_PREFIX_LEN: usize = 7;
/// sysDescr 命中的 OS 细分质量基线：高于企业根，低于型号级深前缀。
pub(super) const DESCR_MATCH_MIN_QUALITY: usize = ENTERPRISE_PREFIX_LEN + 1;

/// 平台采集能力声明：probe/采集按此跳过已知缺失的 MIB 族。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformCaps {
    /// UCD-SNMP-MIB 内存标量
    pub ucd_mem: bool,
    /// UCD ssCpuRaw / laTable
    pub ucd_cpu: bool,
    /// HOST-RESOURCES hrStorageTable
    pub hr_storage: bool,
    /// HOST-RESOURCES hrProcessorLoad
    pub hr_processor: bool,
    /// LM-SENSORS-MIB
    pub lm_sensors: bool,
    /// ENTITY-SENSOR-MIB
    pub entity_sensors: bool,
}

impl PlatformCaps {
    /// 全能力：Unknown 平台与识别-only 平台走全链 best-effort（现状等价）。
    pub const ALL: Self = Self {
        ucd_mem: true,
        ucd_cpu: true,
        hr_storage: true,
        hr_processor: true,
        lm_sensors: true,
        entity_sensors: true,
    };

    /// 能力门控判定（候选 require_caps 消费）。
    pub fn has(self, key: CapsKey) -> bool {
        match key {
            CapsKey::UcdMem => self.ucd_mem,
            CapsKey::UcdCpu => self.ucd_cpu,
            CapsKey::HrStorage => self.hr_storage,
            CapsKey::HrProcessor => self.hr_processor,
            CapsKey::LmSensors => self.lm_sensors,
            CapsKey::EntitySensors => self.entity_sensors,
        }
    }
}

/// 平台识别规则（词表吸收，顺序即 sysDescr 识别优先级）。
pub(super) struct PlatformRule {
    pub id: &'static str,
    /// OS 专属 agent 软件企业号（弱证据，仅 sysDescr 缺失时兜底；linux 不填：
    /// net-snmp 跨 OS，不能作为 linux 证据）。
    agent_enterprise_ids: &'static [u32],
    /// sysDescr OS 关键词（强证据，多词按全词命中）。
    descr_keywords: &'static [&'static str],
    caps: PlatformCaps,
    pub version_parser: fn(&str) -> Option<String>,
}

static PLATFORM_RULES: &[PlatformRule] = &[
    // Linux：net-snmp 口径全能力
    PlatformRule {
        id: "linux",
        agent_enterprise_ids: &[],
        descr_keywords: &["linux"],
        caps: PlatformCaps::ALL,
        version_parser: linux_version,
    },
    // Windows：Microsoft SNMP 服务仅实现 hrStorageTable
    PlatformRule {
        id: "windows",
        agent_enterprise_ids: &[311],
        descr_keywords: &["microsoft windows", "windows"],
        caps: PlatformCaps {
            ucd_mem: false,
            ucd_cpu: false,
            hr_storage: true,
            hr_processor: false,
            lm_sensors: false,
            entity_sensors: false,
        },
        version_parser: windows_version,
    },
    // FreeBSD：bsnmpd 保守仅 hrStorage；装 net-snmp 后经 effective_caps 升级
    PlatformRule {
        id: "freebsd",
        agent_enterprise_ids: &[12325],
        descr_keywords: &["freebsd"],
        caps: PlatformCaps {
            ucd_mem: false,
            ucd_cpu: false,
            hr_storage: true,
            hr_processor: false,
            lm_sensors: false,
            entity_sensors: false,
        },
        version_parser: freebsd_version,
    },
    // 以下识别-only：平台名仅展示，能力未实测，按 ALL 走 best-effort 链
    PlatformRule {
        id: "openbsd",
        agent_enterprise_ids: &[30155],
        descr_keywords: &["openbsd"],
        caps: PlatformCaps::ALL,
        version_parser: openbsd_version,
    },
    PlatformRule {
        id: "solaris",
        agent_enterprise_ids: &[42],
        descr_keywords: &["solaris", "sunos"],
        caps: PlatformCaps::ALL,
        version_parser: solaris_version,
    },
    PlatformRule {
        id: "aix",
        agent_enterprise_ids: &[2],
        descr_keywords: &["aix"],
        caps: PlatformCaps::ALL,
        version_parser: aix_version,
    },
    PlatformRule {
        id: "esxi",
        agent_enterprise_ids: &[6876],
        descr_keywords: &["vmware esxi", "esxi", "vmware esx"],
        caps: PlatformCaps::ALL,
        version_parser: esxi_version,
    },
    PlatformRule {
        id: "macos",
        agent_enterprise_ids: &[],
        descr_keywords: &["darwin"],
        caps: PlatformCaps::ALL,
        version_parser: macos_version,
    },
];

/// 平台识别：sysDescr OS 词优先（强证据）；sysDescr 缺失时以 OS 专属
/// agent 企业号弱证据兜底（net-snmp 8072 跨 OS，不作平台证据）。
pub(super) fn detect_platform(
    descr: Option<&str>,
    agent_enterprise: Option<u32>,
) -> Option<(&'static PlatformRule, bool)> {
    if let Some(descr) = descr {
        for rule in PLATFORM_RULES {
            if rule
                .descr_keywords
                .iter()
                .any(|k| descr_has_words(descr, k))
            {
                return Some((rule, true));
            }
        }
    }
    let enterprise = agent_enterprise?;
    PLATFORM_RULES
        .iter()
        .find(|r| r.agent_enterprise_ids.contains(&enterprise))
        .map(|rule| (rule, false))
}

/// 平台有效能力：规则声明 + net-snmp 修正（UCD/LM-SENSORS 随 agent 提供）。
/// Unknown 平台 → 全能力（现状等价，不因识别不出而砍采集）。
pub(super) fn effective_caps(
    rule: Option<&PlatformRule>,
    agent_enterprise: Option<u32>,
) -> PlatformCaps {
    let Some(rule) = rule else {
        return PlatformCaps::ALL;
    };
    let mut caps = rule.caps;
    if agent_enterprise == Some(NET_SNMP_ENTERPRISE) {
        caps.ucd_mem = true;
        caps.ucd_cpu = true;
        caps.lm_sensors = true;
    }
    caps
}

/// 该企业号是否属于纯平台 agent（不作为硬件厂商证据）。
///
/// 仅 net-snmp 与 bsnmpd 这类跨厂商 agent 软件企业号；Microsoft/IBM/Oracle/
/// VMware 等企业号同时登记硬件设备，不能整体屏蔽（否则其 sysObjectID
/// profile 永不命中）。
pub(super) fn is_platform_agent(enterprise: u32) -> bool {
    matches!(enterprise, NET_SNMP_ENTERPRISE | 12325)
}

// 版本解析（无正则依赖，示例格式需实测校准）

/// Linux sysDescr：`Linux <host> <内核版本> …`
fn linux_version(descr: &str) -> Option<String> {
    token_after(descr, "linux")
}

/// Windows sysDescr 两种格式：新版 `Microsoft Windows Version 10.0
/// (Build 19045)`、旧版 `Hardware: … Software: Windows Version 6.3 (Build 9600)`
fn windows_version(descr: &str) -> Option<String> {
    let tokens: Vec<&str> = descr.split_whitespace().collect();
    let idx = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case("version"))?;
    let version = *tokens.get(idx + 1)?;
    if !version.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut out = version.to_string();
    if tokens
        .get(idx + 2)
        .is_some_and(|t| t.eq_ignore_ascii_case("(build"))
        && let Some(build) = tokens.get(idx + 3)
        && build.chars().any(|c| c.is_ascii_digit())
    {
        out.push_str(" (Build ");
        out.push_str(build.trim_end_matches(')'));
        out.push(')');
    }
    Some(out)
}

fn freebsd_version(descr: &str) -> Option<String> {
    token_after(descr, "freebsd")
}

fn openbsd_version(descr: &str) -> Option<String> {
    token_after(descr, "openbsd")
}

/// Solaris sysDescr 以 `SunOS <host> <版本>` 居多
fn solaris_version(descr: &str) -> Option<String> {
    token_after(descr, "sunos").or_else(|| token_after(descr, "solaris"))
}

/// AIX sysDescr 常见 `IBM AIX Version 7.2.0.0`
fn aix_version(descr: &str) -> Option<String> {
    token_after(descr, "aix").or_else(|| token_after(descr, "version"))
}

fn esxi_version(descr: &str) -> Option<String> {
    token_after(descr, "esxi").or_else(|| token_after(descr, "esx"))
}

/// macOS（net-snmp）sysDescr：`Darwin <host> <版本> Darwin Kernel …`
fn macos_version(descr: &str) -> Option<String> {
    token_after(descr, "darwin")
}

/// 关键词词元之后首个「数字开头且含小数点」的词元——天然跳过主机名
///（web01 / gw.example.com）。
fn token_after(descr: &str, keyword: &str) -> Option<String> {
    let tokens: Vec<&str> = descr.split_whitespace().collect();
    let idx = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case(keyword))?;
    tokens[idx + 1..]
        .iter()
        .find(|t| t.starts_with(|c: char| c.is_ascii_digit()) && t.contains('.'))
        .map(|t| t.to_string())
}

/// sysDescr 多词关键词命中：所有词均按空白词元出现（大小写不敏感）。
fn descr_has_words(descr: &str, keyword: &str) -> bool {
    keyword.split_whitespace().all(|k| {
        descr
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case(k))
    })
}
