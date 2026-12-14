//! Profile 运行时模型：识别 matcher、采集族、候选与传感器/单位语义。

use std::collections::BTreeMap;

use async_snmp::Oid;
use regex::Regex;

/// profile 类别：品牌族（不参与识别）与可识别 OS。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    Group,
    Os,
}

/// 族继承模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectMode {
    /// 本层候选在前，父族候选作运行期回退，贯穿到 generic（默认）。
    #[default]
    Inherit,
    /// 仅本层候选，不向父族运行期回退（generic 公共链仍是最后兜底）。
    Replace,
    /// 该族彻底关闭，generic 也不兜底。
    Disable,
}

/// 行聚合（pick 语义）：同一候选内多索引行 → 单读数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pick {
    #[default]
    Max,
    First,
}

/// 识别匹配器（kind=Group 恒为 None）。
#[derive(Debug)]
pub struct Matcher {
    /// sysObjectID 前缀（弧序列）：前缀通道，最长前缀胜出。
    pub sysobjectid: Vec<Vec<u32>>,
    /// sysDescr 词元关键词：描述通道（词边界全词元命中）。
    pub descr_keywords: Vec<String>,
    /// sysDescr 正则（启动期编译，失败即启动失败）：描述通道。
    pub descr_regex: Vec<Regex>,
    /// 主动探测（静态证据全未命中时逐条 GET 比对，多条 AND）。
    pub probes: Vec<Probe>,
}

/// 单条探测检查：GET `oid` 后按 `op` 比对响应值与 `value`。
#[derive(Debug, Clone)]
pub struct Probe {
    pub oid: Oid,
    pub op: ProbeOp,
    pub value: String,
    /// `op=regex` 时启动期编译好的正则（解析期即校验，坏正则启动失败）。
    pub regex: Option<Regex>,
}

/// 探测/行过滤比对方式（LibreNMS snmpget 语义）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOp {
    /// OID 有非异常响应即命中（value 不参与）
    Exists,
    /// 值完全相等
    Eq,
    /// 值不相等
    Ne,
    /// 值包含子串
    Has,
    /// 值以前缀开头
    Starts,
    /// 值匹配正则（Rust regex 语法）
    Regex,
}

impl ProbeOp {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "exists" => Self::Exists,
            "eq" => Self::Eq,
            "ne" => Self::Ne,
            "has" => Self::Has,
            "starts" => Self::Starts,
            "regex" => Self::Regex,
            _ => return None,
        })
    }
}

/// 品牌画像（一条 [[profile]]）。
#[derive(Debug)]
pub struct OsProfile {
    pub id: String,
    pub kind: ProfileKind,
    /// 品牌族 id（仅 kind=Os；不嵌套、不得指向 generic）。
    pub group: Option<String>,
    /// 展示/统计/前端字段（devices.brand）。
    pub brand: String,
    pub display_name: String,
    /// kind=Group 时为 None。
    pub matcher: Option<Matcher>,
    pub collect: CollectPlan,
    /// 厂商设计是否必须配备风扇（缺失即视为故障）。
    /// 无风扇型号或允许风扇不在位的设计保持 false。
    pub fans_required: bool,
    /// 来源文件（仅日志：内置嵌入名或现场覆盖路径）。
    pub source: String,
}

/// 采集计划：五个资源族，`None` 表示本层不表态，继续向 group/generic 找。
#[derive(Debug, Default)]
pub struct CollectPlan {
    pub cpu: Option<FamilyPlan>,
    pub mem: Option<FamilyPlan>,
    pub temp: Option<FamilyPlan>,
    pub storage: Option<FamilyPlan>,
    pub sensors: Option<FamilyPlan>,
}

impl CollectPlan {
    pub fn family(&self, family: Family) -> Option<&FamilyPlan> {
        match family {
            Family::Cpu => self.cpu.as_ref(),
            Family::Mem => self.mem.as_ref(),
            Family::Temp => self.temp.as_ref(),
            Family::Storage => self.storage.as_ref(),
            Family::Sensors => self.sensors.as_ref(),
        }
    }

    pub(super) fn family_mut(&mut self, family: Family) -> &mut Option<FamilyPlan> {
        match family {
            Family::Cpu => &mut self.cpu,
            Family::Mem => &mut self.mem,
            Family::Temp => &mut self.temp,
            Family::Storage => &mut self.storage,
            Family::Sensors => &mut self.sensors,
        }
    }
}

/// 资源族（CollectPlan 的键 + 解释器的调度维度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Cpu,
    Mem,
    Temp,
    Storage,
    Sensors,
}

pub const ALL_FAMILIES: [Family; 5] = [
    Family::Cpu,
    Family::Mem,
    Family::Temp,
    Family::Storage,
    Family::Sensors,
];

impl Family {
    /// 在 [`ALL_FAMILIES`] 中的下标。
    ///
    /// 与枚举判别式解耦的显式映射：`ResolvedCollectPlan` 按此下标存族，
    /// 新增变体时编译器会强制补全分支，不再靠运行期线性查找 + 静默兜底。
    pub const fn index(self) -> usize {
        match self {
            Family::Cpu => 0,
            Family::Mem => 1,
            Family::Temp => 2,
            Family::Storage => 3,
            Family::Sensors => 4,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Family::Cpu => "cpu",
            Family::Mem => "mem",
            Family::Temp => "temp",
            Family::Storage => "storage",
            Family::Sensors => "sensors",
        }
    }
}

/// 单族计划：模式 + 行聚合 + 有序候选（首个 Success 生效）。
#[derive(Debug, Default)]
pub struct FamilyPlan {
    pub mode: CollectMode,
    pub pick: Pick,
    pub candidates: Vec<Candidate>,
}

/// 采集能力门控（由平台域推导 caps）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsKey {
    UcdMem,
    UcdCpu,
    HrStorage,
    HrProcessor,
    LmSensors,
    EntitySensors,
}

impl CapsKey {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ucd_mem" => Self::UcdMem,
            "ucd_cpu" => Self::UcdCpu,
            "hr_storage" => Self::HrStorage,
            "hr_processor" => Self::HrProcessor,
            "lm_sensors" => Self::LmSensors,
            "entity_sensors" => Self::EntitySensors,
            _ => return None,
        })
    }
}

/// 行过滤（字段 + 比较符 + 值）。
#[derive(Debug, Clone)]
pub struct SkipRule {
    pub field: SkipField,
    pub op: SkipOp,
    pub value: String,
}

/// 行过滤目标字段：行名（pool name / 传感器标签）或原始值文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipField {
    Name,
    Value,
}

impl SkipField {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "name" => Self::Name,
            "value" => Self::Value,
            _ => return None,
        })
    }
}

/// 行过滤比较符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipOp {
    Eq,
    Ne,
    Has,
    /// 前缀整词命中：值本身或值后跟 `/`（伪文件系统挂载点子树排除，
    /// `/run` 命中 `/run` 与 `/run/user/1000`，不误伤 `/data/run`）
    Prefix,
}

impl SkipOp {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "eq" => Self::Eq,
            "ne" => Self::Ne,
            "has" => Self::Has,
            "prefix" => Self::Prefix,
            _ => return None,
        })
    }
}

/// 单个采集候选：门控 + 行过滤 + 变换 + 形态。
#[derive(Debug, Clone)]
pub struct Candidate {
    /// 平台能力门控（全部满足才尝试；未声明不受限）。
    pub require_caps: Vec<CapsKey>,
    /// 需要上一轮差值状态（UCD CPU 计数器等；实时路径自动跳过）。
    pub require_prev: bool,
    pub skip: Vec<SkipRule>,
    /// 数值 → 语义映射（风扇/电源/温度状态）。
    pub states: BTreeMap<i64, String>,
    /// 传感器类型标记（sensors 族列候选必填；entity_sensors 缺省 = 全类型）。
    pub sensor: Option<SensorKind>,
    pub kind: CandidateKind,
}

/// 候选形态。标准 MIB 表（hrStorage / ENTITY-SENSOR / UCD 计数器）为
/// 吸收型内建候选，其余走声明式列/角色。
#[derive(Debug, Clone)]
pub enum CandidateKind {
    /// 值列（CPU 百分比 / 温度 / 传感器值），逐列一条候选由 TOML 拆分，
    /// 本枚举恒持单列。
    Columns(Box<Column>),
    /// 内存/存储池：name/used/free/total 角色列，语义按出现角色推导：
    /// used+free → total=used+free；total+free → used=total−free；
    /// total+used → free=total−used。
    Pool(PoolFields),
    /// 实体表：usage 百分比 + size（优先 MB 口径，字节兜底）。
    Entity(EntityFields),
    /// 百分比（+可选 total 缓存）：只报使用率，无总量时 total 为空。
    Percent(PercentFields),
    /// HOST-RESOURCES hrStorageTable 行（Ram/FixedDisk）。
    HrStorage { storage_type: StorageType },
    /// ENTITY-SENSOR-MIB 标准传感器表（内建吸收；sensor=None 读取全部类型）。
    EntitySensors,
    /// UCD ssCpuRaw 计数器差值（需要上一轮状态）。
    UcdCpuCounters,
}

/// 值列定义。
#[derive(Debug, Clone)]
pub struct Column {
    pub oid: Oid,
    /// true = 表列（walk 单弧索引行）；false = 标量（OID 含完整实例）。
    pub indexed: bool,
    /// 单位换算（transform 原语）。
    pub unit: Option<Unit>,
    /// CPU 列：LibreNMS processor_precision 语义（负值 = 上游上报空闲率）。
    /// 内存/存储列：字节乘数（unit 不足表达时使用）。
    pub precision: Option<i32>,
    pub divisor: u64,
    pub multiplier: u64,
}

/// 池角色列。
#[derive(Debug, Default, Clone)]
pub struct PoolFields {
    pub name: Option<Column>,
    pub used: Option<Column>,
    pub free: Option<Column>,
    pub total: Option<Column>,
}

/// 实体表内存列。
#[derive(Debug, Clone)]
pub struct EntityFields {
    pub usage: Column,
    pub size_mega: Option<Column>,
    pub size_bytes: Option<Column>,
}

/// 百分比列（+可选总量列缓存）。
#[derive(Debug, Clone)]
pub struct PercentFields {
    pub percent: Column,
    pub total: Option<Column>,
}

/// hrStorage 行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageType {
    /// 物理内存行（实时内存兜底口径）。
    Ram,
    /// 本地固定磁盘行（5 分钟磁盘采集）。
    FixedDisk,
}

impl StorageType {
    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ram" => Self::Ram,
            "fixed_disk" => Self::FixedDisk,
            _ => return None,
        })
    }

    /// hrStorageType OID 末弧（Ram=2 / FixedDisk=4）。
    pub fn type_arc(self) -> u32 {
        match self {
            StorageType::Ram => 2,
            StorageType::FixedDisk => 4,
        }
    }
}

/// 传感器类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SensorKind {
    Temperature,
    Voltage,
    Current,
    Power,
    Fan,
    Status,
    Percent,
    Frequency,
    Load,
}

impl SensorKind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "temperature" => Self::Temperature,
            "voltage" => Self::Voltage,
            "current" => Self::Current,
            "power" => Self::Power,
            "fan" => Self::Fan,
            "status" => Self::Status,
            "percent" => Self::Percent,
            "frequency" => Self::Frequency,
            "load" => Self::Load,
            _ => return None,
        })
    }

    pub fn key(self) -> &'static str {
        match self {
            SensorKind::Temperature => "temperature",
            SensorKind::Voltage => "voltage",
            SensorKind::Current => "current",
            SensorKind::Power => "power",
            SensorKind::Fan => "fan",
            SensorKind::Status => "status",
            SensorKind::Percent => "percent",
            SensorKind::Frequency => "frequency",
            SensorKind::Load => "load",
        }
    }

    /// 未由候选显式声明单位时的展示单位。厂商风扇表可能上报百分比，
    /// 此时必须由 Column.unit = "percent" 覆盖，不能一律按 RPM。
    pub fn default_unit(self) -> &'static str {
        match self {
            SensorKind::Temperature => "℃",
            SensorKind::Voltage => "V",
            SensorKind::Current => "A",
            SensorKind::Power => "W",
            SensorKind::Fan => "rpm",
            SensorKind::Percent | SensorKind::Load => "%",
            SensorKind::Frequency => "Hz",
            SensorKind::Status => "",
        }
    }
}

/// 数值单位换算（transform 原语内部统一换算到基准单位：字节/摄氏度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Bytes,
    Kb,
    Mb,
    Blocks,
    Celsius,
    Milli,
    Micro,
    Fahrenheit,
    /// 风扇转速占全速的百分比（展示单位，不做数值换算）。
    Percent,
    /// 每分钟转数（展示单位，不做数值换算）。
    Rpm,
}

impl Column {
    /// 读数展示单位：候选显式 percent/rpm 优先，否则按传感器类型取默认值。
    pub fn display_unit(&self, kind: SensorKind) -> &'static str {
        self.unit
            .and_then(Unit::display)
            .unwrap_or_else(|| kind.default_unit())
    }
}

impl Unit {
    /// 仅展示、无需数值换算的单位；其他单位由数值变换处理。
    pub fn display(self) -> Option<&'static str> {
        match self {
            Self::Percent => Some("%"),
            Self::Rpm => Some("rpm"),
            _ => None,
        }
    }

    pub(super) fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "bytes" => Self::Bytes,
            "kb" => Self::Kb,
            "mb" => Self::Mb,
            "blocks" => Self::Blocks,
            "celsius" => Self::Celsius,
            "milli" => Self::Milli,
            "micro" => Self::Micro,
            "fahrenheit" => Self::Fahrenheit,
            "percent" => Self::Percent,
            "rpm" => Self::Rpm,
            _ => return None,
        })
    }

    /// 换算到基准单位（字节：×factor；摄氏度：温度换算在 transform 内）。
    pub fn byte_factor(self) -> u64 {
        match self {
            Unit::Bytes | Unit::Blocks => 1,
            Unit::Kb => 1024,
            Unit::Mb => 1024 * 1024,
            _ => 1,
        }
    }
}
