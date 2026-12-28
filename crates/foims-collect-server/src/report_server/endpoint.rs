//! QUIC Endpoint 的同步 TLS 物料加载与绑定。
//!
//! 本模块只由 [`tokio::task::spawn_blocking`] 调用：PEM 文件读取、证书解析
//! 和 rustls 配置构建均不得占用 Tokio 请求 worker。

use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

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

/// 读取 PEM 私钥（PKCS#8，rcgen 产出口径），缺私钥段时报错。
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
pub(super) fn build(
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
