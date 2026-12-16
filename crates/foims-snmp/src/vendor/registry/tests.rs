use super::audit::{
    MAX_CANDIDATES_PER_PROFILE, declared_candidate_count, duplicated_prefix_owners, is_site_source,
};
use super::*;
use crate::vendor::model::{CollectMode, Family};

fn parse_test_profiles(texts: &[(&str, &str)]) -> Vec<OsProfile> {
    let mut profiles = Vec::new();
    for (file, text) in texts {
        let parsed: model::ProfilesFile = toml::from_str(text).unwrap();
        for toml_profile in parsed.profile {
            profiles.push(model::build_profile(file, toml_profile).unwrap());
        }
    }
    profiles
}

fn load_result(texts: &[(&str, &str)]) -> Result<Registry, RegistryError> {
    // 测试直连 build + freeze 流程：内置 generic + 注入条目。
    let mut profiles = parse_test_profiles(texts);
    let generic_text = super::super::profiles::FILES
        .iter()
        .find(|(f, _)| *f == "generic.toml")
        .map(|(_, t)| *t)
        .unwrap();
    let mut generic_toml: model::ProfilesFile = toml::from_str(generic_text).unwrap();
    for profile in generic_toml.profile.drain(..) {
        profiles.push(model::build_profile("generic.toml", profile).unwrap());
    }
    Registry::freeze(profiles)
}

fn load_from(texts: &[(&str, &str)]) -> Registry {
    load_result(texts).unwrap()
}

const OS_TEMPLATE: &str = r#"
[[profile]]
id = "testos"
kind = "os"
group = "testgrp"
brand = "T"
display_name = "T"
[profile.match]
sysobjectid = ["1.3.6.1.4.1.99999"]
[[profile.collect.cpu.candidate]]
[[profile.collect.cpu.candidate.column]]
oid = "1.3.6.1.4.1.99999.1.0"
indexed = false
"#;

const GROUP_TEMPLATE: &str = r#"
[[profile]]
id = "testgrp"
kind = "group"
brand = "T"
[[profile.collect.mem.candidate]]
kind = "pool"
[[profile.collect.mem.candidate.field]]
role = "used"
oid = "1.3.6.1.4.1.99999.2.0"
indexed = false
[[profile.collect.mem.candidate.field]]
role = "free"
oid = "1.3.6.1.4.1.99999.3.0"
indexed = false
"#;

#[test]
fn 语义矩阵_inherit链() {
    let reg = load_from(&[("test.toml", GROUP_TEMPLATE), ("test.toml", OS_TEMPLATE)]);
    let plan = reg.plan("testos").unwrap();
    // 本层 cpu → group（无 cpu）→ generic 公共链
    let cpu = plan.family(Family::Cpu);
    assert!(!cpu.candidates.is_empty());
    assert!(
        cpu.candidates
            .iter()
            .any(|c| matches!(c.kind, super::super::model::CandidateKind::Columns(_))),
        "本层候选在前"
    );
    assert!(
        cpu.candidates
            .iter()
            .any(|c| matches!(c.kind, super::super::model::CandidateKind::UcdCpuCounters)),
        "generic 公共链兜底（UCD 计数器 + hrProcessor）"
    );
    // 本层未声明 mem → 父族 pool → generic
    let mem = plan.family(Family::Mem);
    assert!(
        mem.candidates
            .iter()
            .any(|c| matches!(c.kind, super::super::model::CandidateKind::Pool(_)))
    );
}

#[test]
fn 语义矩阵_replace与disable() {
    let replace_os = r#"
[[profile]]
id = "repl"
kind = "os"
group = "testgrp"
brand = "T"
[profile.collect.cpu]
mode = "replace"
[[profile.collect.cpu.candidate]]
[[profile.collect.cpu.candidate.column]]
oid = "1.3.6.1.4.1.99999.9.0"
indexed = false
[profile.collect.temp]
mode = "disable"
"#;
    let reg = load_from(&[("test.toml", GROUP_TEMPLATE), ("test.toml", replace_os)]);
    let plan = reg.plan("repl").unwrap();
    let cpu = plan.family(Family::Cpu);
    assert_eq!(cpu.mode, CollectMode::Replace);
    // replace：本层候选在前 + generic 公共链最后兜底（不继承父族）
    assert!(
        matches!(
            &cpu.candidates[0].kind,
            super::model::CandidateKind::Columns(c) if c.oid.to_string() == "1.3.6.1.4.1.99999.9.0"
        ),
        "本层候选在前"
    );
    assert!(cpu.candidates.len() > 1, "generic 公共链仍兜底");
    assert_eq!(plan.family(Family::Temp).mode, CollectMode::Disable);
    assert!(plan.family(Family::Temp).candidates.is_empty());
}

#[test]
fn 语义矩阵_父族disable向未声明子profile继承() {
    let group = r#"
[[profile]]
id = "testgrp"
kind = "group"
brand = "T"
[profile.collect.temp]
mode = "disable"
"#;
    let reg = load_from(&[("test.toml", group), ("test.toml", OS_TEMPLATE)]);
    let plan = reg.plan("testos").unwrap();
    let temp = plan.family(Family::Temp);
    assert_eq!(temp.mode, CollectMode::Disable);
    assert!(temp.candidates.is_empty(), "不得再追加 generic 候选");
    // 未禁用的族仍按原继承链解析
    assert!(!plan.family(Family::Cpu).candidates.is_empty());
}

#[test]
fn 校验_group嵌套拒绝() {
    let bad = r#"
[[profile]]
id = "nested"
kind = "group"
brand = "T"
group = "testgrp"
"#;
    let error = load_result(&[("test.toml", GROUP_TEMPLATE), ("test.toml", bad)])
        .expect_err("嵌套 group 必须返回配置错误");
    assert!(matches!(
        &error,
        RegistryError::GroupNested { profile } if profile == "nested"
    ));
    assert!(error.to_string().contains("nested"));
}

#[test]
fn 校验_group指向generic拒绝() {
    let bad = r#"
[[profile]]
id = "bados"
kind = "os"
group = "generic"
brand = "T"
"#;
    let error =
        load_result(&[("test.toml", bad)]).expect_err("group 指向 generic 必须返回配置错误");
    assert!(matches!(
        &error,
        RegistryError::GroupPointsGeneric { profile } if profile == "bados"
    ));
    assert!(error.to_string().contains("bados"));
}

#[test]
fn 校验_replace空候选拒绝() {
    let bad = r#"
[[profile]]
id = "badreplace"
kind = "os"
group = "testgrp"
brand = "T"
[profile.collect.cpu]
mode = "replace"
"#;
    let error = load_result(&[("test.toml", GROUP_TEMPLATE), ("test.toml", bad)])
        .expect_err("空 replace 必须返回配置错误");
    assert!(matches!(
        &error,
        RegistryError::EmptyReplace { profile, family: "cpu" }
            if profile == "badreplace"
    ));
    assert!(error.to_string().contains("badreplace"));
    assert!(error.to_string().contains("collect.cpu"));
}

#[test]
fn 校验_缺少generic拒绝且保留profile上下文() {
    let profiles = parse_test_profiles(&[(
        "test.toml",
        r#"
[[profile]]
id = "orphan"
kind = "os"
brand = "T"
"#,
    )]);
    let error = Registry::freeze(profiles).expect_err("缺少 generic 必须拒绝");
    assert!(matches!(error, RegistryError::MissingGeneric));
    assert!(error.to_string().contains("generic"));
}

#[test]
fn 查找_缺失计划不回退generic() {
    let mut registry = load_from(&[("test.toml", GROUP_TEMPLATE), ("test.toml", OS_TEMPLATE)]);
    registry.plans.remove("testos");
    let error = registry
        .plan_for("testos")
        .expect_err("计划缺失必须显式报错");
    assert!(matches!(
        &error,
        RegistryError::MissingPlan { profile } if profile == "testos"
    ));
    assert!(error.to_string().contains("testos"));
}

#[test]
fn 校验_未知group返回结构化原因() {
    let bad = r#"
[[profile]]
id = "orphan"
kind = "os"
group = "missing-group"
brand = "T"
"#;
    let error = load_result(&[("test.toml", bad)]).expect_err("不存在的 group 必须返回配置错误");
    assert!(matches!(
        &error,
        RegistryError::UnknownGroup { profile, group }
            if profile == "orphan" && group == "missing-group"
    ));
    assert!(error.to_string().contains("missing-group"));
}

#[test]
fn 校验_前缀完全重复告警不拒绝() {
    // 一次性导入的 LibreNMS 数据存在重复前缀（上游常态）：不拒绝加载，
    // 仅 debug 留痕；裁决由 identify 注册表顺序兜底（先声明者优先）
    let dup = r#"
[[profile]]
id = "dupos"
kind = "os"
group = "testgrp"
brand = "T"
[profile.match]
sysobjectid = ["1.3.6.1.4.1.99999"]
"#;
    let result = load_result(&[
        ("test.toml", GROUP_TEMPLATE),
        ("test.toml", OS_TEMPLATE),
        ("test.toml", dup),
    ]);
    assert!(result.is_ok(), "重复前缀只告警，不应拒绝加载");
}

/// 内置 profile 静态审计（运行期不再逐条告警，门禁前移到测试）。
///
/// 完全重复前缀与候选数超限均属上游数据常态，但必须与显式清单一致：
/// 新增/删除重复或超限 profile 时测试失败，强制人工确认后更新清单。
/// 现场覆盖 profile 不参与（运行期单独告警）。
#[test]
fn 内置profile_静态审计() {
    let builtin: Vec<&OsProfile> = registry()
        .unwrap()
        .iter()
        .filter(|p| !is_site_source(&p.source))
        .collect();

    // 已知共享前缀：同一企业号由多个 OEM/同厂商 OS 变体声明，靠
    // descr_keywords + 注册表顺序裁决（LibreNMS 上游常态）。
    const KNOWN_SHARED_PREFIXES: &[&str] = &[
        "1.3.6.1.4.1.10002",
        "1.3.6.1.4.1.10002.1",
        "1.3.6.1.4.1.1230.2.7.1.1",
        "1.3.6.1.4.1.14823",
        "1.3.6.1.4.1.161.19",
        "1.3.6.1.4.1.1916.2",
        "1.3.6.1.4.1.193.81.1.1.3",
        "1.3.6.1.4.1.2021.250.10",
        "1.3.6.1.4.1.207",
        "1.3.6.1.4.1.21796.4.1",
        "1.3.6.1.4.1.21796.4.9",
        "1.3.6.1.4.1.2272",
        "1.3.6.1.4.1.2468.1.2.1",
        "1.3.6.1.4.1.25506",
        "1.3.6.1.4.1.2606.7",
        "1.3.6.1.4.1.2636",
        "1.3.6.1.4.1.33333",
        "1.3.6.1.4.1.3373.1103",
        "1.3.6.1.4.1.41112",
        "1.3.6.1.4.1.41112.1.5",
        "1.3.6.1.4.1.4413",
        "1.3.6.1.4.1.50536.3",
        "1.3.6.1.4.1.534.1",
        "1.3.6.1.4.1.674",
        "1.3.6.1.4.1.705.1",
        "1.3.6.1.4.1.8886",
        "1.3.6.1.4.1.890",
        "1.3.6.1.4.1.890.1.15",
        "1.3.6.1.4.1.890.1.6",
        "1.3.6.1.4.1.935",
    ];
    let duplicated = duplicated_prefix_owners(builtin.iter().copied());
    let actual: Vec<&str> = duplicated.keys().map(String::as_str).collect();
    assert_eq!(
        actual.as_slice(),
        KNOWN_SHARED_PREFIXES,
        "内置 profile 前缀重复清单变化，请人工确认"
    );

    // 已知候选数超限 profile：阈值仅提示探测成本，非错误。
    const KNOWN_OVERSIZED: &[&str] = &[
        "alaxala",
        "apc",
        "avtech",
        "gude-epc",
        "morningstar-mppt",
        "moxa-etherdevice",
        "pcoweb",
    ];
    let mut oversized: Vec<&str> = builtin
        .iter()
        .copied()
        .filter(|p| declared_candidate_count(p) > MAX_CANDIDATES_PER_PROFILE)
        .map(|p| p.id.as_str())
        .collect();
    oversized.sort_unstable();
    assert_eq!(
        oversized.as_slice(),
        KNOWN_OVERSIZED,
        "内置 profile 候选数超限清单变化，请人工确认"
    );
}

#[test]
fn 启动预检_内置注册表可用() {
    preflight().expect("内置 profile 必须通过启动预检");
}

#[test]
fn 内置注册表_加载与兜底() {
    let reg = registry().unwrap();
    assert!(reg.iter().count() > 700, "存量导入后应有 700+ 条 profile");
    // generic 兜底 profile
    assert_eq!(reg.generic().id, GENERIC_ID);
    assert!(reg.get("generic").is_some());
    assert!(reg.get("cisco").is_some(), "品牌族常驻");
    assert!(reg.get("iosxe").is_some());
    assert!(reg.get("fortigate").is_some());
    assert!(reg.get("__not_an_os__").is_none());
    // 内置三家采集计划就位
    for id in ["cisco", "huawei", "h3c"] {
        let plan = reg.plan(id).unwrap_or_else(|| panic!("{id} 采集计划缺失"));
        assert!(
            !plan.family(Family::Cpu).candidates.is_empty(),
            "{id} cpu 链"
        );
        assert!(
            !plan.family(Family::Mem).candidates.is_empty(),
            "{id} mem 链"
        );
        assert!(
            !plan.family(Family::Temp).candidates.is_empty(),
            "{id} temp 链"
        );
    }
    // generic 公共链：cpu/mem/temp/storage/sensors 均有候选
    let g = reg.plan(GENERIC_ID).unwrap();
    for family in [
        Family::Cpu,
        Family::Mem,
        Family::Temp,
        Family::Storage,
        Family::Sensors,
    ] {
        assert!(
            !g.family(family).candidates.is_empty(),
            "generic {family:?} 链缺失"
        );
    }
}

#[test]
fn 内置注册表_探测oid去重收集() {
    let reg = registry().unwrap();
    let oids = reg.probe_oids();
    assert!(!oids.is_empty(), "存量导入含 31 条探测检查");
    let unique: std::collections::HashSet<_> = oids.iter().collect();
    assert_eq!(unique.len(), oids.len(), "探测 OID 应去重");
}
