//! SNMPv3 协议与 USM 鉴权、会话建立、错误文案和连通性探测。

use std::time::Duration;

use async_snmp::{
    Auth, Client, Error, UsmConfig,
    v3::{AuthProtocol, PrivProtocol},
};
use tracing::debug;

use foims_common::{AppMessage, log_info, msg};

use super::{SnmpError, SnmpParams, build_retry, oids, wrap_snmp_error};

/// 解析 SNMPv3 认证协议（复用库内 FromStr 别名表，错误为 i18n key）。
/// SNMP 域内唯一定义，collect-service 的 trap 接收器 USM 用户构建同样复用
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
/// SNMP 域内唯一定义，collect-service 的 trap 接收器 USM 用户构建同样复用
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
