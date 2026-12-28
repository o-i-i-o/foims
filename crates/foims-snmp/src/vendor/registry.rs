//! Profile 注册表：加载（内置 include_str! + 现场覆盖）、校验、三级解析与冻结。
//!
//! 加载语义（硬规则）：不做字段级合并；同 id 整条替换、enabled=false 删除、
//! 新 id 追加。所有读取、解析、构建和语义错误均以 [`RegistryError`] 返回，
//! 由主程序启动预检处理；采集路径不得回退到空注册表。

mod audit;
mod error;
mod resolve;
mod source;
mod validate;

pub use error::RegistryError;
pub use resolve::{ResolvedCollectPlan, ResolvedFamily};

use std::collections::HashMap;
use std::sync::LazyLock;

use async_snmp::Oid;

use super::model::{self, OsProfile, ProfileKind, ProfilesFile};
use super::profiles::FILES;
use source::load_site_files;

/// generic 为保留 id：常驻兜底 profile，现场文件不得覆盖/停用。
pub const GENERIC_ID: &str = "generic";

// 注册表

/// 冻结的全量注册表：profiles 顺序 = 描述通道识别优先级
///（内置 FILES 顺序 + 文件内声明顺序；现场覆盖同 id 保持原位、新 id 追加）。
#[derive(Debug)]
pub struct Registry {
    profiles: Vec<OsProfile>,
    /// 解析后的采集计划（按 profile id 索引）。
    plans: HashMap<String, ResolvedCollectPlan>,
    generic_index: usize,
    /// 全部探测 OID（去重，识别预取用）。
    probe_oids: Vec<Oid>,
}

/// 进程级冻结注册表；加载失败以结构化错误返回，不再由 `LazyLock` 触发 panic。
///
/// 需要严格保证启动期失败可见的主程序必须显式调用 [`preflight`]；采集路径
/// 使用本函数传播错误，不得自行回退到空注册表。
pub fn registry() -> Result<&'static Registry, RegistryError> {
    static REGISTRY: LazyLock<Result<Registry, RegistryError>> = LazyLock::new(|| {
        let result = Registry::load();
        if let Err(error) = &result {
            tracing::error!("SNMP profile 注册表加载失败: {error}");
        }
        result
    });
    REGISTRY.as_ref().map_err(Clone::clone)
}

/// 启动预检：加载并校验全部内置/现场 profile。
pub fn preflight() -> Result<(), RegistryError> {
    registry().map(|_| ())
}

impl Registry {
    /// 按 id 查 profile。
    pub fn get(&self, id: &str) -> Option<&OsProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// 通用兜底 profile（加载校验保证存在；识别未命中时使用）。
    pub fn generic(&self) -> &OsProfile {
        &self.profiles[self.generic_index]
    }

    /// 测试按 id 直接检查解析计划；生产路径使用 [`Self::plan_for`]。
    #[cfg(test)]
    pub fn plan(&self, id: &str) -> Option<&ResolvedCollectPlan> {
        self.plans.get(id)
    }

    /// 识别结果对应的采集计划。缺失不得回退 generic：profile 与计划必须
    /// 一一对应，否则继续采集会使用与识别结果无关的 OID 链。
    pub fn plan_for(&self, id: &str) -> Result<&ResolvedCollectPlan, RegistryError> {
        self.plans
            .get(id)
            .ok_or_else(|| RegistryError::MissingPlan {
                profile: id.to_string(),
            })
    }

    /// 全部 profile（描述通道顺序）。
    pub fn iter(&self) -> impl Iterator<Item = &OsProfile> {
        self.profiles.iter()
    }

    /// 全部探测 OID（去重；识别层预取 GET 用）。
    pub fn probe_oids(&self) -> &[Oid] {
        &self.probe_oids
    }

    // ── 加载 ──

    pub fn load() -> Result<Self, RegistryError> {
        // 1. 内置文件（include_str! 嵌入；解析失败仍作为结构化数据错误上报）
        let mut entries: Vec<(String, model::ProfileToml)> = Vec::new();
        for (file, text) in FILES {
            let parsed: ProfilesFile = toml::from_str(text)
                .map_err(|source| RegistryError::ParseBuiltin { file, source })?;
            for profile in parsed.profile {
                entries.push(((*file).to_string(), profile));
            }
        }

        // 2. 现场覆盖：同 id 整条替换（保持原位）/ enabled=false 删除 / 新 id 追加
        for site_file in load_site_files()? {
            let path = site_file.path.display().to_string();
            let parsed: ProfilesFile =
                toml::from_str(&site_file.text).map_err(|source| RegistryError::ParseSite {
                    path: site_file.path.clone(),
                    source,
                })?;
            for toml_profile in parsed.profile {
                let id = toml_profile.id.clone();
                let enabled = toml_profile.enabled.unwrap_or(true);
                let pos = entries.iter().position(|(_, p)| p.id == id);
                match (pos, enabled) {
                    (Some(idx), true) => {
                        entries[idx] = (path.clone(), toml_profile);
                        tracing::info!("SNMP profile {id}: source={path} action=replaced");
                    }
                    (Some(idx), false) => {
                        entries.remove(idx);
                        tracing::info!("SNMP profile {id}: source={path} action=disabled");
                    }
                    (None, true) => {
                        entries.push((path.clone(), toml_profile));
                        tracing::info!("SNMP profile {id}: source={path} action=added");
                    }
                    (None, false) => {
                        tracing::info!("SNMP profile {id}: source={path} action=skipped(不存在)");
                    }
                }
            }
        }

        // 3. schema → model 转换（错误携带来源与字段路径）
        let mut profiles: Vec<OsProfile> = Vec::with_capacity(entries.len());
        for (file, toml_profile) in entries {
            let id = toml_profile.id.clone();
            let profile = model::build_profile(&file, toml_profile).map_err(|source| {
                tracing::error!("SNMP profile 配置错误（{file}）: {id}: {}", source.detail());
                RegistryError::Build {
                    profile: id,
                    source,
                }
            })?;
            profiles.push(profile);
        }

        // 4. 语义校验 + 继承解析 + 冻结
        let registry = Self::freeze(profiles)?;
        tracing::info!(
            "SNMP profile 注册表加载完成: {} 条 profile（generic 兜底）",
            registry.profiles.len()
        );
        Ok(registry)
    }

    /// 校验已构建 profile 并建立全部派生索引；生产加载与测试共用。
    pub(super) fn freeze(profiles: Vec<OsProfile>) -> Result<Self, RegistryError> {
        let generic_index = profiles
            .iter()
            .position(|p| p.id == GENERIC_ID)
            .ok_or(RegistryError::MissingGeneric)?;
        validate::validate(&profiles)?;
        let groups: HashMap<&str, &OsProfile> = profiles
            .iter()
            .filter(|profile| profile.kind == ProfileKind::Group)
            .map(|profile| (profile.id.as_str(), profile))
            .collect();
        let plans = resolve::resolve_all(&profiles, &groups)?;
        let probe_oids = resolve::collect_probe_oids(&profiles);
        Ok(Self {
            profiles,
            plans,
            generic_index,
            probe_oids,
        })
    }
}

#[cfg(test)]
mod tests;
