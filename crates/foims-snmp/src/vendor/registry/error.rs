//! profile 注册表结构化加载与解析错误。

use std::io;
use std::sync::Arc;

use thiserror::Error;

use super::super::model::BuildError;

/// profile 注册表加载、校验与运行期查找错误。
///
/// 加载错误保留内置文件名或现场路径；语义错误保留 profile、group 或族名。
/// 主程序应在启动阶段通过 [`preflight`] 处理该错误，而不是等到首次采集。
#[derive(Debug, Error, Clone)]
pub enum RegistryError {
    #[error("读取 SNMP profile 目录失败（{}）: {source}", path.display())]
    ReadDir {
        path: std::path::PathBuf,
        #[source]
        source: Arc<io::Error>,
    },
    #[error("读取 SNMP profile 现场配置失败（{}）: {source}", path.display())]
    ReadFile {
        path: std::path::PathBuf,
        #[source]
        source: Arc<io::Error>,
    },
    #[error("内置 SNMP profile 数据损坏（{file}）: {source}")]
    ParseBuiltin {
        file: &'static str,
        #[source]
        source: toml::de::Error,
    },
    #[error("SNMP profile 现场配置解析失败（{}）: {source}", path.display())]
    ParseSite {
        path: std::path::PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("SNMP profile 构建失败（profile={profile}）: {source}")]
    Build {
        profile: String,
        #[source]
        source: BuildError,
    },
    #[error("SNMP profile 配置错误: generic 为保留 id，必须为 group 类别")]
    GenericNotGroup,
    #[error("SNMP profile 配置错误: {profile}（kind=group 声明了 group 字段，group 不嵌套）")]
    GroupNested { profile: String },
    #[error("SNMP profile 配置错误: {profile}（group 不得指向 generic 保留层）")]
    GroupPointsGeneric { profile: String },
    #[error("SNMP profile 配置错误: {profile}（group {group} 不存在或非 group 类别）")]
    UnknownGroup { profile: String, group: String },
    #[error("SNMP profile 配置错误: {profile}（kind=os 必须声明 group 或 brand）")]
    MissingBrand { profile: String },
    #[error("SNMP profile 配置错误: {profile}（collect.{family} mode=replace 但未声明候选）")]
    EmptyReplace {
        profile: String,
        family: &'static str,
    },
    #[error("SNMP profile 注册表缺少 generic 兜底 profile（不变量破坏）")]
    MissingGeneric,
    #[error("SNMP profile {profile} 采集计划缺失（注册表不变量破坏）")]
    MissingPlan { profile: String },
}
