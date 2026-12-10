//! QUIC/HTTP3 指标接收服务端（设计 docs/agent-design.md §3.3）。
//!
//! 监听 UDP（默认 [::]:9100 双栈），以站点 CA 为唯一客户端信任锚强制 mTLS
//! （无客户端证书的连接在握手阶段被拒）。每条连接循环接受 h3 请求，
//! 仅放行 `POST /agent/v1/report`，读满请求体（超限回 413）后交由
//! [`crate::ingest::ingest`] 处理并回 JSON。
//!
//! h3 0.0.8 accept 形态：
//! Incoming → Connection → accept() → Option<RequestResolver> → resolve_request()。

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use bytes::{Buf, Bytes};
use http::{Method, Request, Response, StatusCode, header};
use quinn::VarInt;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::Value;
use tokio::sync::broadcast::Receiver as ShutdownReceiver;
use tokio::sync::watch::Receiver as ChangeReceiver;

use foims_common::config::SharedConfig;
use foims_common::net::normalize_ipv4_address;
use foims_common::{log_debug, log_error, log_info, log_warn};

use crate::cert::AgentCertMaterial;
use crate::ingest;
use crate::reload_status::{RELOAD_DISABLED, RELOAD_OK, RELOAD_PENDING_RETRY, ServiceReloadStatus};
use crate::renew;

/// 上报端点路径（协议约定 §3.3）
pub const REPORT_PATH: &str = "/agent/v1/report";
/// 证书续期端点路径（协议约定 §3.4，mTLS 鉴权）
pub const RENEW_PATH: &str = "/agent/v1/renew";
/// 批量上报请求体上限（9 MiB）：agent 单批 8 MiB 之上留余量；
/// 上报路径实际生效上限为 max_report_bytes 与该值取大者
const BATCH_BODY_LIMIT_BYTES: usize = 9 * 1024 * 1024;
/// 续期只含一张 PEM 证书，使用独立固定上限，不随上报 payload 配置缩小。
const RENEW_BODY_LIMIT_BYTES: usize = 64 * 1024;

/// h3 请求流类型（h3 0.0.x API 变动以本别名隔离）
type AgentStream = h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;

/// 接收服务上下文：连接池、共享配置槽、告警运行时与服务版本。
#[derive(Clone)]
pub struct ReportContext {
    /// 应用数据库连接池
    pub pool: sqlx::PgPool,
    /// 共享配置槽：注册令牌/上报间隔/payload 上限每请求读取，
    /// 配置页修改与令牌重新生成后即时生效，无需重启
    pub config: foims_common::config::SharedConfig,
    /// 告警 episode 运行时（与实时采集、兜底扫描共用同一实例）
    pub alerts: Arc<crate::alert_episode::AlertRuntime>,
    /// Agent 实时快照注册表（ingest 入库成功后覆盖，live_api SSE 读取）
    pub agent_live: Arc<crate::live_poll::AgentLiveRegistry>,
    /// 指标降采样聚合器（5min 桶趋势层，ingest 每帧喂入）
    pub metrics: Arc<crate::metrics_aggregator::MetricsAggregator>,
}

impl ReportContext {
    /// 单条上报 payload 上限（字节，超出 413）。
    pub fn max_report_bytes(&self) -> usize {
        self.config.load().agent.max_report_bytes
    }
}

/// 重建失败后的重试间隔（与 Trap 监督任务同口径）。
const REBUILD_RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// 触发 QUIC 端点重建的配置指纹：只有监听开关/地址/端口会重建，
/// payload 上限、令牌、上报地址等字段保持每请求读取。
#[derive(Clone, Debug, PartialEq)]
struct AgentEndpointKey {
    bind_addr: String,
    port: u16,
}

impl AgentEndpointKey {
    fn of(agent: &foims_common::config::AgentConfig) -> Self {
        Self {
            bind_addr: agent.bind_addr.clone(),
            port: agent.port,
        }
    }

    fn endpoint(&self) -> String {
        format!("{}:{}", self.bind_addr, self.port)
    }
}

struct ActiveEndpoint {
    key: AgentEndpointKey,
    endpoint: quinn::Endpoint,
}

/// 启动 Agent 上报监督任务。
///
/// 即使当前 `enabled = false` 也启动：保存配置后无需重启即可开启/关闭上报
/// 监听。证书物料在首次真正需要监听时准备（与「未生成时提示先启用 Agent
/// 采集」的既有语义一致），失败按 30 秒有界重试。
#[expect(
    clippy::too_many_arguments,
    reason = "启动装配入参天然较多，聚合结构体反增样板"
)]
pub fn spawn_report_server_task(
    pool: sqlx::PgPool,
    config: SharedConfig,
    changes: ChangeReceiver<u64>,
    status: Arc<ServiceReloadStatus>,
    alerts: Arc<crate::alert_episode::AlertRuntime>,
    agent_live: Arc<crate::live_poll::AgentLiveRegistry>,
    metrics: Arc<crate::metrics_aggregator::MetricsAggregator>,
    shutdown: ShutdownReceiver<()>,
) {
    tokio::spawn(async move {
        let ctx = ReportContext {
            pool,
            config,
            alerts,
            agent_live,
            metrics,
        };
        supervise(ctx, changes, status, shutdown).await;
    });
}

/// 监督主循环：端点变化时先绑定新 endpoint 再关闭旧 endpoint（零中断），
/// 失败保留最后一次可用监听并 30 秒后重试。
async fn supervise(
    ctx: ReportContext,
    mut changes: ChangeReceiver<u64>,
    status: Arc<ServiceReloadStatus>,
    mut shutdown: ShutdownReceiver<()>,
) {
    let mut active: Option<ActiveEndpoint> = None;
    let mut material: Option<AgentCertMaterial> = None;
    let mut retry_at: Option<Instant> = None;

    loop {
        let agent = ctx.config.load().agent.clone();

        if !agent.enabled {
            if let Some(active) = active.take() {
                active.endpoint.close(VarInt::from_u32(0), b"disabled");
                log_info!("log.agent.report_stopped");
            }
            retry_at = None;
            status.agent.set(RELOAD_DISABLED, None);
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                _ = shutdown.recv() => return,
            }
            continue;
        }

        let key = AgentEndpointKey::of(&agent);
        if active.as_ref().is_none_or(|active| active.key != key) {
            if let Some(at) = retry_at
                && Instant::now() < at
            {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    _ = shutdown.recv() => return,
                    _ = tokio::time::sleep_until(at.into()) => {}
                }
                continue;
            }

            if material.is_none() {
                match crate::cert::ensure_agent_certs().await {
                    Ok(prepared) => material = Some(prepared),
                    Err(e) => {
                        // 证书缺失/签发失败：无法建立 mTLS 监听，按有界重试等待
                        log_error!("log.agent.cert_prepare_failed", error = e);
                        retry_at = Some(Instant::now() + REBUILD_RETRY_INTERVAL);
                        status.agent.set(RELOAD_PENDING_RETRY, None);
                        continue;
                    }
                }
            }

            let bind = key.endpoint();
            let built = material.as_ref().map_or_else(
                || Err("证书物料未就绪".to_string()),
                |material| {
                    build_endpoint(&bind, &material.server_cert_path, &material.server_key_path)
                },
            );

            match built {
                Ok(endpoint) => {
                    let local = endpoint
                        .local_addr()
                        .map(|addr| addr.to_string())
                        .unwrap_or_else(|_| bind.clone());
                    if let Some(previous) = active.take() {
                        previous.endpoint.close(VarInt::from_u32(0), b"reload");
                    }
                    active = Some(ActiveEndpoint { key, endpoint });
                    retry_at = None;
                    status.agent.set(RELOAD_OK, Some(local.clone()));
                    log_info!("log.agent.report_listening", bind = local);
                }
                Err(e) => {
                    retry_at = Some(Instant::now() + REBUILD_RETRY_INTERVAL);
                    let bind = active
                        .as_ref()
                        .and_then(|active| active.endpoint.local_addr().ok())
                        .map(|addr| addr.to_string());
                    status.agent.set(RELOAD_PENDING_RETRY, bind);
                    log_error!("log.agent.report_rebuild_failed", error = e);
                }
            }
        }

        let Some(active_ref) = active.as_ref() else {
            retry_at.get_or_insert_with(|| Instant::now() + REBUILD_RETRY_INTERVAL);
            continue;
        };
        // 克隆 endpoint（内部 Arc）避免在 select 分支中持有对 active 的借用
        let endpoint = active_ref.endpoint.clone();

        tokio::select! {
            incoming = endpoint.accept() => match incoming {
                Some(incoming) => {
                    let ctx = ctx.clone();
                    tokio::spawn(handle_connection(ctx, incoming));
                }
                None => {
                    // 端点被关闭（替换/退出路径之外不应出现）：丢弃后按配置重建
                    active = None;
                    continue;
                }
            },
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = shutdown.recv() => {
                if let Some(active) = active.take() {
                    active.endpoint.close(VarInt::from_u32(0), b"shutdown");
                }
                log_info!("log.agent.report_stopped");
                return;
            }
        }
    }
}

/// 读取 PEM 证书文件（可含多张），解析失败/无有效内容时报错。
fn load_certs(path: &str, label: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let data = std::fs::read(path).map_err(|e| format!("打开{label}失败 {path}: {e}"))?;
    let certs: Vec<CertificateDer<'static>> = pem::parse_many(&data)
        .map_err(|e| format!("解析{label} PEM 失败 {path}: {e}"))?
        .into_iter()
        .filter(|p| p.tag() == "CERTIFICATE")
        .map(|p| CertificateDer::from(p.contents().to_vec()))
        .collect();
    if certs.is_empty() {
        return Err(format!("{label}无有效证书: {path}"));
    }
    Ok(certs)
}

/// 读取 PEM 私钥（PKCS#8，rcgen 产出口径），缺证书段时报错。
fn load_key(path: &str, label: &str) -> Result<PrivateKeyDer<'static>, String> {
    let data = std::fs::read(path).map_err(|e| format!("打开{label}失败 {path}: {e}"))?;
    pem::parse_many(&data)
        .map_err(|e| format!("解析{label} PEM 失败 {path}: {e}"))?
        .into_iter()
        .find(|p| p.tag() == "PRIVATE KEY")
        .map(|p| PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(p.contents().to_vec())))
        .ok_or_else(|| format!("{label}无有效私钥: {path}"))
}

/// 构建强制 mTLS 的 QUIC Endpoint：仅信任站点 CA 签发的客户端证书。
fn build_endpoint(
    bind_addr: &str,
    server_cert_path: &str,
    server_key_path: &str,
) -> Result<quinn::Endpoint, String> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in load_certs(crate::SITE_CA_PATH, "站点 CA 证书")? {
        roots
            .add(cert)
            .map_err(|e| format!("站点 CA 证书入库失败: {e}"))?;
    }
    let verifier = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .map_err(|e| format!("构建客户端证书校验器失败: {e}"))?;
    let mut tls = rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            load_certs(server_cert_path, "Agent 服务端证书")?,
            load_key(server_key_path, "Agent 服务端私钥")?,
        )
        .map_err(|e| format!("加载 Agent 服务端证书/私钥失败: {e}"))?;
    // HTTP/3 要求 ALPN 协议名为 "h3"
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let server_config = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)
            .map_err(|e| format!("QUIC TLS 配置转换失败: {e}"))?,
    ));
    let addr: std::net::SocketAddr = bind_addr
        .parse()
        .map_err(|e| format!("监听地址非法 {bind_addr}: {e}"))?;
    quinn::Endpoint::server(server_config, addr).map_err(|e| format!("QUIC 绑定 {addr} 失败: {e}"))
}

/// 单连接处理：等待握手完成（此处已完成客户端证书校验），循环接受 h3 请求。
async fn handle_connection(ctx: ReportContext, incoming: quinn::Incoming) {
    let Ok(connection) = incoming.await else {
        return;
    };
    // IPv4-mapped 对端地址归一为 IPv4 点分形式后入库
    let peer_ip = normalize_ipv4_address(&connection.remote_address().ip().to_string());
    log_debug!("log.agent.quic_connected", peer = peer_ip);
    // 对端客户端证书 leaf（mTLS 握手已验链；续期端点绑定请求体证书用）
    let peer_leaf = peer_leaf_cert(&connection);

    let Ok(mut h3_conn) = h3::server::Connection::new(h3_quinn::Connection::new(connection)).await
    else {
        log_debug!("log.agent.h3_init_failed", peer = peer_ip);
        return;
    };
    // h3 0.0.8：accept 产出 RequestResolver，再解析出请求与流
    loop {
        match h3_conn.accept().await {
            Ok(Some(resolver)) => match resolver.resolve_request().await {
                Ok((request, stream)) => {
                    if let Err(e) =
                        handle_request(&ctx, request, stream, &peer_ip, peer_leaf.as_deref()).await
                    {
                        log_warn!("log.agent.report_request_failed", peer = peer_ip, error = e);
                    }
                }
                Err(e) => {
                    log_debug!(
                        "log.agent.h3_request_resolve_failed",
                        peer = peer_ip,
                        error = e
                    )
                }
            },
            Ok(None) => break,
            Err(e) => {
                log_debug!("log.agent.h3_accept_failed", peer = peer_ip, error = e);
                break;
            }
        }
    }
}

/// 从 QUIC 连接提取对端客户端证书 leaf 的 DER 字节（rustls crypto 下
/// peer_identity 为 [`CertificateDer`] 链，链路校验已在握手阶段完成）。
fn peer_leaf_cert(connection: &quinn::Connection) -> Option<Vec<u8>> {
    let identity = connection.peer_identity()?;
    let certs = identity.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(|cert| cert.as_ref().to_vec())
}

/// 单请求处理：仅放行 POST + 上报/续期路径；读满请求体（超限 413）后
/// 按路径分发至 ingest（上报）或 renew（证书续期）。
async fn handle_request(
    ctx: &ReportContext,
    request: Request<()>,
    mut stream: AgentStream,
    peer_ip: &str,
    peer_leaf_der: Option<&[u8]>,
) -> Result<(), String> {
    let method = request.method().clone();
    let path = request.uri().path().to_string();

    if path != REPORT_PATH && path != RENEW_PATH {
        return send_json(
            &mut stream,
            StatusCode::NOT_FOUND,
            serde_json::json!({"error": "未知路径"}),
        )
        .await;
    }
    if method != Method::POST {
        return send_json(
            &mut stream,
            StatusCode::METHOD_NOT_ALLOWED,
            serde_json::json!({"error": "仅接受 POST"}),
        )
        .await;
    }

    // 读请求体（链路为 TLS 1.3 密文，此处为解密后明文），超限即拒绝；
    // 上报路径放宽至批量上限（断网缓冲补报单批 8 MiB），续期路径保持单条上限
    let body_limit = if path == REPORT_PATH {
        ctx.max_report_bytes().max(BATCH_BODY_LIMIT_BYTES)
    } else {
        RENEW_BODY_LIMIT_BYTES
    };
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = stream
        .recv_data()
        .await
        .map_err(|e| format!("读取请求体失败: {e}"))?
    {
        body.extend_from_slice(chunk.chunk());
        if body.len() > body_limit {
            return send_json(
                &mut stream,
                StatusCode::PAYLOAD_TOO_LARGE,
                serde_json::json!({"error": "请求体积超过上限"}),
            )
            .await;
        }
    }

    let (status, payload) = if path == RENEW_PATH {
        let (status, Json(payload)) = renew::handle_renew(&body, peer_leaf_der).await;
        (status, payload)
    } else {
        let (status, payload) = ingest::ingest(ctx, request.headers(), &body, peer_ip).await;
        (status, payload.0)
    };
    send_json(&mut stream, status, payload).await
}

/// 回送 JSON 响应并结束流。
async fn send_json(
    stream: &mut AgentStream,
    status: StatusCode,
    payload: Value,
) -> Result<(), String> {
    let body = serde_json::to_vec(&payload).map_err(|e| format!("响应序列化失败: {e}"))?;
    let response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(())
        .map_err(|e| format!("响应构建失败: {e}"))?;
    stream
        .send_response(response)
        .await
        .map_err(|e| format!("响应发送失败: {e}"))?;
    stream
        .send_data(Bytes::from(body))
        .await
        .map_err(|e| format!("响应体发送失败: {e}"))?;
    stream
        .finish()
        .await
        .map_err(|e| format!("流收尾失败: {e}"))
}
