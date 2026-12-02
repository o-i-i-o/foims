//! SNMP 协议参数层：设备凭据解密、参数构造、鉴权组装、目标地址与错误文案。

pub mod config;
pub mod oids;
pub mod reader;

pub use reader::{SnmpReader, get_many_tolerant, probe_oid_values};

use std::sync::RwLock;
use std::time::Duration;

use async_snmp::{
    Auth, Client, Error, MAX_RETRIES, Retry, UsmConfig,
    v3::{AuthProtocol, PrivProtocol},
};
use thiserror::Error;
use tracing::debug;
use uuid::Uuid;

use foims_common::AppError;
use foims_common::AppMessage;
use foims_common::crypto::decrypt_credential_async;
use foims_common::log_info;
use foims_common::msg;

pub use config::{SwitchConfigError, get_device_snmp_config};

/// SNMP 默认端口（161，RFC 3411）。
pub const DEFAULT_PORT: i32 = 161;
/// SNMP 默认版本（v2c：兼容性与可用性的工程默认）。
pub const DEFAULT_VERSION: &str = "v2c";
/// 连通性探测固定超时（秒）：不沿用设备侧周期采集的超时配置。
pub const PROBE_TIMEOUT_SECS: u64 = 5;

/// SNMP 运行期可调参数，与 `[snmp]` 配置段同源。
///
/// 进程启动时从配置初始化、配置落盘成功后同步刷新（见
/// [`set_snmp_tuning`]），使设备参数构造、采集会话与实时轮询共用同一份
/// 超时/重试口径，避免各调用点各写一份常量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnmpTuning {
    /// 单次请求超时（秒）
    pub timeout_secs: u64,
    /// 最大重传次数（0 = 只发一次）
    pub retries: u32,
    /// LLDP 邻居采集超时（秒）
    pub lldp_timeout_secs: u64,
    /// MAC/ARP 表采集超时（秒）
    pub mac_scan_timeout_secs: u64,
}

impl SnmpTuning {
    /// 缺省值，与 [`foims_common::config::SnmpConfig`] 的默认值保持一致。
    pub const DEFAULT: Self = Self {
        timeout_secs: 5,
        retries: 3,
        lldp_timeout_secs: 30,
        mac_scan_timeout_secs: 10,
    };

    /// 从配置段构造：超时下限 1 秒（0 秒会让请求必然超时），重传次数
    /// 上限按 async-snmp 的 [`MAX_RETRIES`] 收敛。
    #[must_use]
    pub fn from_config(config: &foims_common::config::SnmpConfig) -> Self {
        Self {
            timeout_secs: config.timeout_secs.max(1),
            retries: config.retries.min(MAX_RETRIES),
            lldp_timeout_secs: config.lldp_timeout_secs.max(1),
            mac_scan_timeout_secs: config.mac_scan_timeout_secs.max(1),
        }
    }

    /// 常规请求超时。
    #[must_use]
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }

    /// 常规请求的重试策略：固定间隔等于单次请求超时（经典 SNMP 重传节奏）。
    #[must_use]
    pub fn retry(&self) -> Retry {
        build_retry(self.retries, self.timeout())
    }

    /// 自定义超时场景的重试策略（如实时采集的短超时）。
    #[must_use]
    pub fn retry_with_timeout(&self, timeout: Duration) -> Retry {
        build_retry(self.retries, timeout)
    }
}

/// 进程级 SNMP 参数：启动时初始化，配置热更新后由 [`set_snmp_tuning`] 刷新。
static SNMP_TUNING: RwLock<SnmpTuning> = RwLock::new(SnmpTuning::DEFAULT);

/// 刷新进程级 SNMP 参数（启动与配置落盘后调用）。
pub fn set_snmp_tuning(tuning: SnmpTuning) {
    match SNMP_TUNING.write() {
        Ok(mut guard) => *guard = tuning,
        // 写锁中毒说明此前持锁线程 panic：沿用内部值继续刷新，避免配置失效
        Err(poisoned) => *poisoned.into_inner() = tuning,
    }
}

/// 读取当前进程级 SNMP 参数。
#[must_use]
pub fn snmp_tuning() -> SnmpTuning {
    match SNMP_TUNING.read() {
        Ok(guard) => *guard,
        Err(poisoned) => *poisoned.into_inner(),
    }
}

/// 按「最大重传次数 + 固定重传间隔」构造重试策略。
///
/// 次数为 0 时显式关闭重传；间隔至少 1ms，避免零延迟循环占用 worker。
#[must_use]
pub fn build_retry(retries: u32, delay: Duration) -> Retry {
    if retries == 0 {
        return Retry::none();
    }
    Retry::fixed(
        retries.min(MAX_RETRIES),
        delay.max(Duration::from_millis(1)),
    )
    .unwrap_or_else(|_error| Retry::none())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceForSnmp {
    pub id: Uuid,
    pub name: String,
    // snmp_version/snmp_port 数据库列可空（仅带 DEFAULT），按可空声明（M-1）
    pub snmp_version: Option<String>,
    pub snmp_community: Option<String>,
    pub snmp_username: Option<String>,
    pub snmp_auth_protocol: Option<String>,
    pub snmp_auth_password: Option<String>,
    pub snmp_priv_protocol: Option<String>,
    pub snmp_priv_password: Option<String>,
    pub snmp_port: Option<i32>,
}

impl DeviceForSnmp {
    /// 设备行转 SNMP 连接参数：community 类凭据解密后注入，`snmp_port`
    /// 缺省 161、`snmp_version` 缺省 v2c。
    pub async fn to_snmp_params_async(&self, ip_address: &str) -> Result<SnmpParams, AppError> {
        let creds = DecryptedSnmpCredentials::from_device_snmp_async(self).await?;
        // 超时/重试统一取进程级配置，设备侧不再各写常量
        let tuning = snmp_tuning();
        Ok(SnmpParams {
            ip: ip_address.to_string(),
            port: self.snmp_port.unwrap_or(DEFAULT_PORT),
            version: self
                .snmp_version
                .clone()
                .unwrap_or_else(|| DEFAULT_VERSION.to_string()),
            community: creds.community,
            username: self.snmp_username.clone(),
            auth_proto: self.snmp_auth_protocol.clone(),
            auth_pass: creds.auth_password,
            priv_proto: self.snmp_priv_protocol.clone(),
            priv_pass: creds.priv_password,
            timeout_secs: tuning.timeout_secs,
            retries: tuning.retries,
        })
    }
}

/// 探测参数组装：请求字段优先、设备行兜底，凭据解密与版本/端口默认值
/// 与 [`DeviceForSnmp::to_snmp_params_async`] 同源；探测超时固定
/// [`PROBE_TIMEOUT_SECS`]、重试沿用全局 `[snmp].retries`。
///
/// `device` 为 `None` 时按请求字段直连（缺失凭据即匿名）；目标 IP 由调用方
/// 校验后使用。返回的 `ip` 可能为空串，由调用方给出「IP 必填」错误。
pub async fn build_probe_params(
    req: &foims_models::SnmpTestRequest,
    device: Option<&(DeviceForSnmp, Option<String>)>,
) -> Result<SnmpParams, AppError> {
    let mut ip = req.ip_address.clone();
    let mut version = req.snmp_version.clone();
    let mut community = req.snmp_community.clone();
    let mut username = req.snmp_username.clone();
    let mut auth_proto = req.snmp_auth_protocol.clone();
    let mut auth_pass = req.snmp_auth_password.clone();
    let mut priv_proto = req.snmp_priv_protocol.clone();
    let mut priv_pass = req.snmp_priv_password.clone();
    let mut port = req.snmp_port;

    if let Some((switch, db_ip)) = device {
        let creds = DecryptedSnmpCredentials::from_device_snmp_async(switch).await?;
        if ip.is_none() {
            ip = db_ip.clone();
        }
        if version.is_none() {
            version = switch.snmp_version.clone();
        }
        if community.is_none() {
            community = creds.community;
        }
        if username.is_none() {
            username = switch.snmp_username.clone();
        }
        if auth_proto.is_none() {
            auth_proto = switch.snmp_auth_protocol.clone();
        }
        if auth_pass.is_none() {
            auth_pass = creds.auth_password;
        }
        if priv_proto.is_none() {
            priv_proto = switch.snmp_priv_protocol.clone();
        }
        if priv_pass.is_none() {
            priv_pass = creds.priv_password;
        }
        if port.is_none() {
            port = switch.snmp_port;
        }
    }

    Ok(SnmpParams {
        ip: ip.unwrap_or_default(),
        port: port.unwrap_or(DEFAULT_PORT),
        version: version.unwrap_or_else(|| DEFAULT_VERSION.to_string()),
        community,
        username,
        auth_proto,
        auth_pass,
        priv_proto,
        priv_pass,
        timeout_secs: PROBE_TIMEOUT_SECS,
        retries: snmp_tuning().retries,
    })
}

#[derive(Debug, Clone)]
pub struct DecryptedSnmpCredentials {
    pub community: Option<String>,
    pub auth_password: Option<String>,
    pub priv_password: Option<String>,
}

/// 空白凭据归一：空串/全空白视为未配置（None）。
///
/// devices 表的密文列历史上可能被写入空串，解密后得到 "" 会被
/// v1/v2c 分支当作合法 community 直接发包（空团体名绕过鉴权语义），
/// 统一归一后由「未配置」显式报错，不静默降级。
fn normalize_blank(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

impl DecryptedSnmpCredentials {
    pub async fn from_device_snmp_async(switch: &DeviceForSnmp) -> Result<Self, AppError> {
        let community =
            normalize_blank(decrypt_credential_async(switch.snmp_community.as_deref()).await?);
        let auth_password =
            normalize_blank(decrypt_credential_async(switch.snmp_auth_password.as_deref()).await?);
        let priv_password =
            normalize_blank(decrypt_credential_async(switch.snmp_priv_password.as_deref()).await?);
        Ok(Self {
            community,
            auth_password,
            priv_password,
        })
    }
}

/// SNMP 域错误：内层 [`AppMessage`]（i18n key + 参数），Display 仅输出 key。
///
/// 严禁以中文字符串构造本类型——面向用户文案一律由前端按 key 渲染，
/// 服务端日志诊断用 [`AppMessage::log_string`]。
#[derive(Error, Debug)]
pub enum SnmpError {
    #[error("{0}")]
    Message(AppMessage),
}

impl SnmpError {
    /// 取内层 i18n 消息（handler 注入 `error` 参数与日志诊断统一入口）。
    pub fn message(&self) -> &AppMessage {
        match self {
            SnmpError::Message(m) => m,
        }
    }
}

impl From<AppError> for SnmpError {
    fn from(e: AppError) -> Self {
        // 保留原 AppError 内的 AppMessage（key + 参数），不降级为字符串
        SnmpError::Message(e.message().clone())
    }
}

/// 把 `async_snmp` 错误包装为「主 key + detail 诊断串」的 SNMP 错误。
///
/// detail 取 [`format_snmp_error`] 结果的 `log_string()`（key(k=v) 形式），
/// 属诊断串而非文案，与会话/请求失败键的参数口径保持一致。
pub(crate) fn wrap_snmp_error(key: &'static str, e: Box<Error>) -> SnmpError {
    SnmpError::Message(msg(key).with("detail", format_snmp_error(e).log_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpParams {
    pub ip: String,
    pub port: i32,
    pub version: String,
    pub community: Option<String>,
    pub username: Option<String>,
    pub auth_proto: Option<String>,
    pub auth_pass: Option<String>,
    pub priv_proto: Option<String>,
    pub priv_pass: Option<String>,
    pub timeout_secs: u64,
    /// 最大重传次数（0 = 只发一次）；由 [`SnmpTuning`] 注入
    pub retries: u32,
}

impl SnmpParams {
    /// 本参数的会话重试策略：固定间隔与单次请求超时一致。
    #[must_use]
    pub fn retry(&self) -> Retry {
        build_retry(self.retries, Duration::from_secs(self.timeout_secs))
    }
}

/// 解析 SNMPv3 认证协议（复用库内 FromStr 别名表，错误为 i18n key）。
/// SNMP 域内唯一定义，agent-service 的 trap 接收器 USM 用户构建同样复用
pub fn parse_auth_protocol(proto: &str) -> Result<AuthProtocol, AppMessage> {
    proto
        .parse()
        .map_err(|_| msg("server.snmp.auth.unsupported_protocol").with("proto", proto))
}

/// 解析 SNMPv3 隐私协议。
///
/// 0.18 起 AES-192/256 需显式选择密钥扩展（Blumenthal/Reeder）；
/// 旧别名 AES-192/AES192、AES-256/AES256 沿用 0.17 的 Blumenthal 扩展
/// 语义，保证存量配置行为不变；新别名（如 AES-256-CISCO）交给库解析。
/// SNMP 域内唯一定义，agent-service 的 trap 接收器 USM 用户构建同样复用
pub fn parse_priv_protocol(proto: &str) -> Result<PrivProtocol, AppMessage> {
    match proto.to_ascii_uppercase().as_str() {
        "AES-192" | "AES192" => Ok(PrivProtocol::Aes192Blumenthal),
        "AES-256" | "AES256" => Ok(PrivProtocol::Aes256Blumenthal),
        _ => proto
            .parse()
            .map_err(|_| msg("server.snmp.priv.unsupported_protocol").with("proto", proto)),
    }
}

/// 按 `params` 构造并建立 SNMP 会话（统一超时/重试/错误文案口径）。
///
/// 所有采集/探测入口共用本函数，禁止各自拼 `Client::builder`（审计二 B-1）。
pub async fn open_session(
    params: &SnmpParams,
) -> Result<Client<async_snmp::transport::UdpHandle>, SnmpError> {
    open_session_with(params, Duration::from_secs(params.timeout_secs), None).await
}

/// [`open_session`] 的可调版本：用于实时采集等自定义超时/分块上限的场景。
///
/// `max_oids_per_request` 为 `None` 时沿用客户端默认；重试间隔与本次超时
/// 对齐，避免实时短超时路径沿用周期采集的长重试间隔。
pub async fn open_session_with(
    params: &SnmpParams,
    timeout: Duration,
    max_oids_per_request: Option<usize>,
) -> Result<Client<async_snmp::transport::UdpHandle>, SnmpError> {
    let addr = snmp_target(&params.ip, params.port);
    let auth = build_auth(params).map_err(SnmpError::Message)?;
    let mut builder = Client::builder(&addr, auth)
        .construction_timeout(timeout)
        .request_timeout(timeout)
        .retry(build_retry(params.retries, timeout));
    if let Some(max) = max_oids_per_request {
        builder = builder.max_oids_per_request(max);
    }
    builder
        .connect()
        .await
        .map_err(|e| wrap_snmp_error("server.snmp.error.session_create_failed", e))
}

/// 按 `params.version` 构造 v1/v2c/v3 鉴权配置，错误为 i18n key。
/// v3 凭据半配置组合（协议与密码缺一）显式报错，不静默降级安全级别。
pub fn build_auth(params: &SnmpParams) -> Result<Auth, AppMessage> {
    match params.version.as_str() {
        "v1" => {
            let community = params
                .community
                .as_deref()
                .ok_or_else(|| msg("server.snmp.auth.community_required"))?;
            // v1 必须用 Auth::v1 构造，复用 v2c 会让 v1 选项形同虚设（S-4）
            Ok(Auth::v1(community))
        }
        "v2c" => {
            let community = params
                .community
                .as_deref()
                .ok_or_else(|| msg("server.snmp.auth.community_required"))?;
            Ok(Auth::v2c(community))
        }
        "v3" => {
            let username = params
                .username
                .as_deref()
                .ok_or_else(|| msg("server.snmp.auth.username_required"))?;
            // 0.18 起 UsmConfig 的 auth/auth_priv 在构造时即校验协议
            // 支持性与密码长度
            let usm = UsmConfig::new(username.to_string());

            // 协议在而密码缺失多为解密失败/存量脏数据，降级发包会以明文
            // 绕过设备侧 USM；noAuthNoPriv 仅限四项全缺省
            match (params.auth_proto.as_deref(), params.auth_pass.as_deref()) {
                (Some(_), None) => return Err(msg("server.snmp.auth.auth_proto_without_password")),
                (None, Some(_)) => return Err(msg("server.snmp.auth.password_without_auth_proto")),
                _ => {}
            }
            match (params.priv_proto.as_deref(), params.priv_pass.as_deref()) {
                (Some(_), None) => return Err(msg("server.snmp.auth.priv_proto_without_password")),
                (None, Some(_)) => return Err(msg("server.snmp.auth.password_without_priv_proto")),
                _ => {}
            }

            let usm = match (params.auth_proto.as_deref(), params.auth_pass.as_deref()) {
                (Some(proto), Some(auth_pass)) => {
                    let auth_protocol = parse_auth_protocol(proto)?;

                    if let (Some(priv_proto), Some(priv_pass)) =
                        (params.priv_proto.as_deref(), params.priv_pass.as_deref())
                    {
                        usm.auth_priv(
                            auth_protocol,
                            auth_pass,
                            parse_priv_protocol(priv_proto)?,
                            priv_pass,
                        )
                        .map_err(|e| msg("server.snmp.auth.usm_priv_invalid").with("detail", e))?
                    } else {
                        usm.auth(auth_protocol, auth_pass).map_err(|e| {
                            msg("server.snmp.auth.usm_auth_invalid").with("detail", e)
                        })?
                    }
                }
                // 隐私已配置而认证整体缺省：authPriv 必须建立在认证
                // 之上，禁止静默丢弃隐私配置降级 noAuthNoPriv（B1）
                (None, None) if params.priv_proto.is_some() => {
                    return Err(msg("server.snmp.auth.priv_without_auth"));
                }
                // 四项全缺省：noAuthNoPriv（显式配置的空密文已被
                // normalize_blank 归一为缺失，进入本分支即真实未配置）
                _ => usm,
            };

            Ok(Auth::from(usm))
        }
        _ => Err(msg("server.snmp.auth.unsupported_version").with("version", &params.version)),
    }
}

/// `async_snmp` 错误 → i18n 消息（未列出的变体归 `unknown` 兜底，
/// 原始调试信息进 `detail` 参数，不生成用户可见文案）。
#[must_use]
pub fn format_snmp_error(e: Box<Error>) -> AppMessage {
    match *e {
        Error::Timeout { .. } => msg("server.snmp.error.timeout"),
        Error::Network { target, source } => {
            msg("server.snmp.error.network").with("detail", format!("{target}: {source}"))
        }
        Error::Snmp { target, status, .. } => {
            msg("server.snmp.error.protocol").with("detail", format!("{target}: {status:?}"))
        }
        Error::Auth { .. } => msg("server.snmp.error.auth_failed"),
        Error::MalformedResponse { .. } => msg("server.snmp.error.response_malformed"),
        Error::WalkAborted { reason, .. } => {
            msg("server.snmp.error.walk_aborted").with("detail", format!("{reason:?}"))
        }
        Error::Config(detail) => msg("server.snmp.error.config").with("detail", detail),
        Error::InvalidOid(oid) => msg("server.snmp.error.invalid_oid").with("detail", oid),
        _ => msg("server.snmp.error.unknown").with("detail", format!("{e:?}")),
    }
}

/// 构造 SNMP 目标地址串：IPv6 必须包裹方括号（如 `[2001:db8::1]:161`），
/// 直接 `ip:port` 拼接对 IPv6 无效（security-review S-2）
#[must_use]
pub fn snmp_target(ip: &str, port: i32) -> String {
    if ip.contains(':') && !ip.starts_with('[') {
        format!("[{ip}]:{port}")
    } else {
        format!("{ip}:{port}")
    }
}

/// 按字符数把文本截断到列宽以内，超宽时输出 warn 日志。
///
/// SNMP 采集的 ifName/local_port 可能超过库列宽（interface/local_port
/// 均为 VARCHAR(50)）：截断入库比整条拒绝更贴合采集场景
///（整条拒绝会让该行计入失败并丢失其余有效字段）。
#[must_use]
pub fn truncate_to_column_width(value: &str, max_chars: usize) -> String {
    let char_count = value.chars().count();
    if char_count <= max_chars {
        return value.to_string();
    }
    tracing::warn!(
        "SNMP 采集文本超列宽已截断: 原长度 {} 字符，保留前 {} 字符",
        char_count,
        max_chars
    );
    value.chars().take(max_chars).collect()
}

/// 可选文本按列宽截断（入库前统一口径，None 透传）。
#[must_use]
pub fn truncate_opt_to_column_width(value: Option<&str>, max_chars: usize) -> Option<String> {
    value.map(|v| truncate_to_column_width(v, max_chars))
}

/// 异常语义字面量（B3）：部分 v1/劣质固件会把异常语义写成
/// DisplayString 文本而非 BER exception 标签，逃过 is_exception
/// 类型判断后会以真实名称入库，字符串采集入口统一按此丢弃。
#[must_use]
pub fn is_exception_literal(text: &str) -> bool {
    matches!(
        text.trim()
            .to_ascii_lowercase()
            .replace(['_', '-'], "")
            .as_str(),
        "nosuchobject" | "nosuchinstance" | "nosuchname" | "endofmibview"
    )
}

/// SNMP 字符串字段归一（B3）：trim + 空串/异常字面量视为缺失。
#[must_use]
pub fn clean_snmp_text(value: Option<&str>) -> Option<String> {
    let text = value.map(str::trim).filter(|s| !is_exception_literal(s))?;
    (!text.is_empty()).then(|| text.to_string())
}

/// 连通性探测：GET sysDescr，超时取 `params.timeout_secs`（单一超时口径，
/// 禁止调用侧再传第二超时参数造成双源）。
///
/// 返回 `Some(sysDescr)` 为正常响应；连接成功但设备不支持/实例缺失/视图
/// 结束时返回 `None`（由调用方用消息 key 表达，不拼接面向用户的文案）。
pub async fn test_snmp(params: &SnmpParams) -> Result<Option<String>, SnmpError> {
    log_info!(
        "log.device.snmp.test_connecting",
        addr = snmp_target(&params.ip, params.port),
        timeout = params.timeout_secs
    );

    let client = open_session(params).await?;

    debug!("连接SNMP设备: {} (版本: {})", params.ip, params.version);

    let result = client
        .get(&oids::sys_descr())
        .await
        .map_err(|e| wrap_snmp_error("server.snmp.error.request_failed", e))?;

    // 0.18 起单 OID GET 返回变量绑定列表
    let value = result
        .varbinds
        .first()
        .map(|vb| &vb.value)
        .ok_or_else(|| SnmpError::Message(msg("server.snmp.error.empty_response")))?;

    if value.is_exception() {
        match value {
            async_snmp::Value::NoSuchObject => {
                debug!("SNMP响应: NoSuchObject (OID存在但无值)");
                Ok(None)
            }
            async_snmp::Value::NoSuchInstance => {
                debug!("SNMP响应: NoSuchInstance (实例不存在)");
                Ok(None)
            }
            async_snmp::Value::EndOfMibView => {
                debug!("SNMP响应: EndOfMibView (MIB视图末尾)");
                Ok(None)
            }
            _ => Err(SnmpError::Message(
                msg("server.snmp.error.abnormal_value").with("detail", format!("{value:?}")),
            )),
        }
    } else if let Some(s) = value.as_str() {
        Ok(Some(s.to_string()))
    } else {
        Err(SnmpError::Message(msg(
            "server.snmp.error.response_malformed",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_snmp::ResponseMetadata;
    use async_snmp::message::SecurityLevel;
    use async_snmp::{CommunityVersion, ErrorStatus, WalkAbortReason};
    use std::net::SocketAddr;

    fn v2c_params(community: Option<&str>) -> SnmpParams {
        SnmpParams {
            ip: "192.0.2.1".to_string(),
            port: 161,
            version: "v2c".to_string(),
            community: community.map(str::to_string),
            username: None,
            auth_proto: None,
            auth_pass: None,
            priv_proto: None,
            priv_pass: None,
            timeout_secs: 1,
            retries: 0,
        }
    }

    fn v3_params(
        username: Option<&str>,
        auth_proto: Option<&str>,
        priv_proto: Option<&str>,
    ) -> SnmpParams {
        SnmpParams {
            ip: "192.0.2.1".to_string(),
            port: 161,
            version: "v3".to_string(),
            community: None,
            username: username.map(str::to_string),
            auth_proto: auth_proto.map(str::to_string),
            // 密码跟随协议联动：协议缺省则密码也缺省（否则与 B1
            // 半配置凭据校验矛盾，无法构造 authOnly/noAuth 等组合）
            auth_pass: auth_proto.map(|_| "auth-pass".to_string()),
            priv_proto: priv_proto.map(str::to_string),
            priv_pass: priv_proto.map(|_| "priv-pass".to_string()),
            timeout_secs: 1,
            retries: 0,
        }
    }

    #[test]
    fn test_build_auth_v2c() {
        let auth =
            build_auth(&v2c_params(Some("public"))).unwrap_or_else(|e| panic!("v2c 构造失败: {e}"));
        let Auth::Community { version, community } = auth else {
            panic!("v2c 应构造 Community 配置");
        };
        assert_eq!(version, CommunityVersion::V2c);
        assert!(community.matches(b"public"));
    }

    #[test]
    fn test_build_auth_v1_uses_v1_protocol() {
        let mut params = v2c_params(Some("private"));
        params.version = "v1".to_string();
        let auth = build_auth(&params).unwrap_or_else(|e| panic!("v1 构造失败: {e}"));
        let Auth::Community { version, community } = auth else {
            panic!("v1 应构造 Community 配置");
        };
        assert_eq!(version, CommunityVersion::V1, "v1 应使用 v1 协议构造");
        assert!(community.matches(b"private"));
    }

    #[test]
    fn test_snmp_target_wraps_ipv6_in_brackets() {
        assert_eq!(snmp_target("192.0.2.1", 161), "192.0.2.1:161");
        assert_eq!(snmp_target("2001:db8::1", 161), "[2001:db8::1]:161");
        assert_eq!(snmp_target("fe80::1%25eth0", 161), "[fe80::1%25eth0]:161");
        assert_eq!(snmp_target("[2001:db8::1]", 161), "[2001:db8::1]:161");
    }

    #[test]
    fn test_build_auth_v2c_requires_community() {
        let err = build_auth(&v2c_params(None))
            .err()
            .unwrap_or_else(|| panic!("缺 community 应报错"));
        assert_eq!(err.key(), "server.snmp.auth.community_required");
    }

    #[test]
    fn test_build_auth_unknown_version_rejected() {
        let mut params = v2c_params(Some("public"));
        params.version = "v4".to_string();
        let err = build_auth(&params)
            .err()
            .unwrap_or_else(|| panic!("未知版本应报错"));
        assert_eq!(err.key(), "server.snmp.auth.unsupported_version");
        assert_eq!(
            err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("version", "v4"))
        );
    }

    #[test]
    fn test_build_auth_v3_requires_username() {
        let err = build_auth(&v3_params(None, None, None))
            .err()
            .unwrap_or_else(|| panic!("缺用户名应报错"));
        assert_eq!(err.key(), "server.snmp.auth.username_required");
    }

    #[test]
    fn test_build_auth_v3_no_auth_level() {
        let auth = build_auth(&v3_params(Some("readonly"), None, None))
            .unwrap_or_else(|e| panic!("v3 无认证构造失败: {e}"));
        let Auth::Usm(usm) = auth else {
            panic!("v3 无认证应构造 USM 配置");
        };
        assert_eq!(usm.username().as_ref(), "readonly".as_bytes());
        assert_eq!(usm.security_level(), SecurityLevel::NoAuthNoPriv);
    }

    #[test]
    fn test_build_auth_v3_auth_only() {
        let auth = build_auth(&v3_params(Some("admin"), Some("SHA-256"), None))
            .unwrap_or_else(|e| panic!("v3 authNoPriv 构造失败: {e}"));
        let Auth::Usm(usm) = auth else {
            panic!("v3 authNoPriv 应构造 USM 配置");
        };
        assert_eq!(usm.auth_protocol(), Some(AuthProtocol::Sha256));
        assert_eq!(usm.security_level(), SecurityLevel::AuthNoPriv);
    }

    #[test]
    fn test_build_auth_v3_auth_priv_all_protocols() {
        for auth_proto in [
            "MD5", "SHA", "SHA-1", "SHA1", "SHA-224", "SHA-256", "SHA-384", "SHA-512",
        ] {
            let params = v3_params(Some("admin"), Some(auth_proto), Some("DES"));
            assert!(
                build_auth(&params).is_ok(),
                "认证协议 {auth_proto} 应被支持"
            );
        }
        for priv_proto in [
            "DES", "3DES", "DES3", "AES", "AES-128", "AES128", "AES-192", "AES192", "AES-256",
            "AES256",
        ] {
            let params = v3_params(Some("admin"), Some("SHA"), Some(priv_proto));
            assert!(
                build_auth(&params).is_ok(),
                "隐私协议 {priv_proto} 应被支持"
            );
        }
        // 完整组合字段校验（0.18 起 Auth 不再实现 PartialEq，逐字段断言）
        let auth = build_auth(&v3_params(Some("admin"), Some("MD5"), Some("AES-128")))
            .unwrap_or_else(|e| panic!("v3 authPriv 构造失败: {e}"));
        let Auth::Usm(usm) = auth else {
            panic!("v3 authPriv 应构造 USM 配置");
        };
        assert_eq!(usm.auth_protocol(), Some(AuthProtocol::Md5));
        assert_eq!(usm.priv_protocol(), Some(PrivProtocol::Aes128));
        assert_eq!(usm.security_level(), SecurityLevel::AuthPriv);

        for (alias, expected) in [
            ("AES-192", PrivProtocol::Aes192Blumenthal),
            ("AES256", PrivProtocol::Aes256Blumenthal),
            ("AES-256-CISCO", PrivProtocol::Aes256Reeder),
        ] {
            let auth = build_auth(&v3_params(Some("admin"), Some("SHA"), Some(alias)))
                .unwrap_or_else(|e| panic!("别名 {alias} 构造失败: {e}"));
            let Auth::Usm(usm) = auth else {
                panic!("别名 {alias} 应构造 USM 配置");
            };
            assert_eq!(usm.priv_protocol(), Some(expected), "别名 {alias}");
        }
    }

    #[test]
    fn test_build_auth_v3_rejects_unsupported_protocols() {
        let err = build_auth(&v3_params(Some("admin"), Some("RC4"), None))
            .err()
            .unwrap_or_else(|| panic!("不支持的认证协议应报错"));
        assert_eq!(err.key(), "server.snmp.auth.unsupported_protocol");
        assert_eq!(
            err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("proto", "RC4"))
        );
        // 不支持的隐私协议（需同时给出认证协议与密码才进入隐私分支）
        let err = build_auth(&v3_params(Some("admin"), Some("SHA"), Some("RC4")))
            .err()
            .unwrap_or_else(|| panic!("不支持的隐私协议应报错"));
        assert_eq!(err.key(), "server.snmp.priv.unsupported_protocol");
        assert_eq!(
            err.params().first().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("proto", "RC4"))
        );
    }

    #[test]
    fn test_build_auth_v3_rejects_partial_credentials() {
        // 认证协议在而密码缺失
        let mut params = v3_params(Some("admin"), Some("SHA-256"), None);
        params.auth_pass = None;
        let err = build_auth(&params)
            .err()
            .unwrap_or_else(|| panic!("认证密码缺失应报错"));
        assert_eq!(err.key(), "server.snmp.auth.auth_proto_without_password");
        // 隐私协议在而隐私密码缺失
        let mut params = v3_params(Some("admin"), Some("SHA-256"), Some("AES-128"));
        params.priv_pass = None;
        let err = build_auth(&params)
            .err()
            .unwrap_or_else(|| panic!("隐私密码缺失应报错"));
        assert_eq!(err.key(), "server.snmp.auth.priv_proto_without_password");
        // 隐私两项齐但认证两项齐缺：不支持的降级组合报错
        let mut params = v3_params(Some("admin"), None, Some("AES-128"));
        params.auth_pass = None;
        let err = build_auth(&params)
            .err()
            .unwrap_or_else(|| panic!("隐私已配置而认证缺省应报错"));
        assert_eq!(err.key(), "server.snmp.auth.priv_without_auth");
    }

    #[test]
    fn test_normalize_blank_treats_whitespace_as_unset() {
        assert_eq!(normalize_blank(Some("".to_string())), None);
        assert_eq!(normalize_blank(Some("   ".to_string())), None);
        assert_eq!(normalize_blank(None), None);
        assert_eq!(
            normalize_blank(Some("public".to_string())).as_deref(),
            Some("public")
        );
    }

    #[test]
    fn test_clean_snmp_text_rejects_exception_literals() {
        assert!(is_exception_literal("noSuchObject"));
        assert!(is_exception_literal(" NoSuch_Instance "));
        assert!(is_exception_literal("no-such-name"));
        assert!(is_exception_literal("endOfMibView"));
        assert!(!is_exception_literal("GigabitEthernet0/1"));
        assert_eq!(
            clean_snmp_text(Some("  ge0/0/1 ")).as_deref(),
            Some("ge0/0/1")
        );
        assert_eq!(clean_snmp_text(Some("   ")), None);
        assert_eq!(clean_snmp_text(Some("noSuchObject")), None);
        assert_eq!(clean_snmp_text(None), None);
    }

    fn test_target() -> SocketAddr {
        "192.0.2.10:161"
            .parse()
            .unwrap_or_else(|e| panic!("测试地址解析失败: {e}"))
    }

    #[test]
    fn test_format_snmp_error_variants() {
        let timeout = Error::Timeout {
            target: test_target(),
            elapsed: Duration::from_secs(5),
            retries: 3,
        };
        let m = format_snmp_error(Box::new(timeout));
        assert_eq!(m.key(), "server.snmp.error.timeout");
        assert!(m.params().is_empty(), "timeout 无参数");

        let network = Error::Network {
            target: test_target(),
            source: std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "refused"),
        };
        let m = format_snmp_error(Box::new(network));
        assert_eq!(m.key(), "server.snmp.error.network");
        assert!(
            m.log_string().contains("192.0.2.10:161"),
            "detail 应含目标地址: {m:?}"
        );

        let snmp_err = Error::Snmp {
            target: test_target(),
            status: ErrorStatus::NoSuchName,
            index: 2,
            oid: None,
            metadata: Box::new(ResponseMetadata::default()),
        };
        let m = format_snmp_error(Box::new(snmp_err));
        assert_eq!(m.key(), "server.snmp.error.protocol");
        assert!(
            m.log_string().contains("NoSuchName"),
            "detail 应含错误状态: {m:?}"
        );

        let auth_err = Error::Auth {
            target: test_target(),
        };
        assert_eq!(
            format_snmp_error(Box::new(auth_err)).key(),
            "server.snmp.error.auth_failed"
        );

        let malformed = Error::MalformedResponse {
            target: test_target(),
        };
        assert_eq!(
            format_snmp_error(Box::new(malformed)).key(),
            "server.snmp.error.response_malformed"
        );

        let aborted = Error::WalkAborted {
            target: test_target(),
            reason: WalkAbortReason::Cycle,
        };
        let m = format_snmp_error(Box::new(aborted));
        assert_eq!(m.key(), "server.snmp.error.walk_aborted");
        assert!(
            m.log_string().contains("Cycle"),
            "detail 应含中断原因: {m:?}"
        );

        let config = Error::Config("bad config".into());
        let m = format_snmp_error(Box::new(config));
        assert_eq!(m.key(), "server.snmp.error.config");
        assert_eq!(
            m.params().first().map(|(_, v)| v.as_str()),
            Some("bad config")
        );

        let invalid_oid = Error::InvalidOid("1.2.x".into());
        let m = format_snmp_error(Box::new(invalid_oid));
        assert_eq!(m.key(), "server.snmp.error.invalid_oid");
        assert_eq!(m.params().first().map(|(_, v)| v.as_str()), Some("1.2.x"));

        let closed = Error::Closed {
            target: test_target(),
        };
        assert_eq!(
            format_snmp_error(Box::new(closed)).key(),
            "server.snmp.error.unknown"
        );
    }
}
