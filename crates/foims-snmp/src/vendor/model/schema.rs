//! profile TOML 反序列化结构；仅描述配置文件字段，不承担语义校验。

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Deserialize)]
pub(in crate::vendor) struct ProfilesFile {
    #[serde(default)]
    pub profile: Vec<ProfileToml>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct ProfileToml {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub brand: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    /// false 在加载后整条删除（现场覆盖停用）。
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(rename = "match")]
    #[serde(default)]
    pub match_: Option<MatchToml>,
    #[serde(default)]
    pub collect: Option<CollectToml>,
    /// 厂商设计必须配备风扇：采集不到风扇读数即视为故障。
    #[serde(default)]
    pub fans_required: bool,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct MatchToml {
    #[serde(default)]
    pub sysobjectid: Vec<String>,
    #[serde(default)]
    pub descr_keywords: Vec<String>,
    #[serde(default)]
    pub descr_regex: Vec<String>,
    #[serde(default)]
    pub probes: Vec<ProbeToml>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct ProbeToml {
    pub oid: String,
    #[serde(default)]
    pub op: Option<String>,
    /// op=exists 时可不带 value。
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct CollectToml {
    #[serde(default)]
    pub cpu: Option<FamilyToml>,
    #[serde(default)]
    pub mem: Option<FamilyToml>,
    #[serde(default)]
    pub temp: Option<FamilyToml>,
    #[serde(default)]
    pub storage: Option<FamilyToml>,
    #[serde(default)]
    pub sensors: Option<FamilyToml>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct FamilyToml {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub pick: Option<String>,
    #[serde(default)]
    pub candidate: Vec<CandidateToml>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct CandidateToml {
    /// 平台能力门控（如 ["ucd_mem"]）。
    #[serde(default)]
    pub require_caps: Vec<String>,
    /// 需要上一轮差值状态。
    #[serde(default)]
    pub require_prev: bool,
    #[serde(default)]
    pub skip: Vec<SkipToml>,
    /// 数值 → 语义（TOML 键为字符串数字）。
    #[serde(default)]
    pub states: Option<BTreeMap<String, String>>,
    /// 形态：pool | entity | percent | storage | entity_sensors | counters。
    #[serde(default)]
    pub kind: Option<String>,
    /// kind=storage 的行类型：ram | fixed_disk。
    #[serde(default)]
    pub hr_type: Option<String>,
    /// kind=entity_sensors 的传感器类型。
    #[serde(default)]
    pub sensor: Option<String>,
    #[serde(default)]
    pub column: Vec<ColumnToml>,
    #[serde(default)]
    pub field: Vec<FieldToml>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct SkipToml {
    pub field: String,
    pub op: String,
    pub value: String,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct ColumnToml {
    pub oid: String,
    /// 默认 true（表列）；false = 标量。
    #[serde(default)]
    pub indexed: Option<bool>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub precision: Option<i32>,
    #[serde(default)]
    pub divisor: Option<u64>,
    #[serde(default)]
    pub multiplier: Option<u64>,
}

#[derive(Deserialize)]
pub(in crate::vendor) struct FieldToml {
    /// 语义角色：name/used/free/total/usage/size_mega/size_bytes/percent。
    pub role: String,
    pub oid: String,
    #[serde(default)]
    pub indexed: Option<bool>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub precision: Option<i32>,
    #[serde(default)]
    pub divisor: Option<u64>,
    #[serde(default)]
    pub multiplier: Option<u64>,
}
