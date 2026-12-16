//! 证书管理接口（转发 foims-x509-management 模块）。
//!
//! 生成证书写入 /etc/ssl/foims-certs/，导入证书写入
//! /etc/ssl/foims-import-certs/，站点根 CA 存于 /etc/ssl/foims-ca/，
//! 导入 CA 池存于 /etc/ssl/foims-import-cas/{id}/。
//!
//! 证书用途（nginx / agent，随文件名前缀持久化）在生成/导入时声明，
//! 决定后续可用操作：仅 nginx 用途可应用到 nginx 配置，agent 用途
//! （含 agent 系统物料）的应用/删除被拒绝（见 crate 内守卫）。
//!
//! 权限约定：
//! - 管理端点（生成/导入/删除/CA 管理）仅管理员可用；
//! - CA 证书是公开数据，info/download 端点公开（登录页提供下载入口），
//!   下载仅提供 PEM 格式；
//! - 证书仅用于程序运行（HTTPS/nginx、agent mTLS），不提供证书下载端点；
//! - 私钥仅保存在服务器文件系统上，任何端点都不得下发私钥。

use std::sync::Arc;

use axum::extract::Multipart;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use foims_common::msg;
use foims_x509_management::{
    CaStatus, CertKind, CertPurpose, CertificateImportRequest, GenerateCaRequest,
    GenerateCertRequest, apply_certificate_to_nginx, ca_status, delete_certificate, generate_ca,
    generate_certificate, import_ca, import_certificate_with_ca, list_certificates,
    read_ca_cert_pem,
};

use crate::app_state::AppState;
use foims_auth::extractor::SysAdminUser;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;

/// GET /api/system/certificate/list：证书清单（登录即可读，含生成/导入目录
/// 与站点根 CA 状态）。
pub async fn list(_user: foims_auth::extractor::AuthUser) -> Result<Response, AppError> {
    let inventory = list_certificates().await?;
    Ok(foims_common::ok_json(
        inventory,
        "server.certificate.list_retrieved",
    ))
}

/// POST /api/system/certificate/generate：生成证书（系统管理员；purpose
/// 声明用途，nginx / agent；public_url 主机名仅对 nginx 用途并入 SAN）。
pub async fn generate(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    AppJson(req): AppJson<GenerateCertRequest>,
) -> Result<Response, AppError> {
    let purpose = req.purpose;
    let extra_sans = if purpose == CertPurpose::Nginx {
        expected_nginx_hostnames(&state.config_snapshot().server.public_url)?
    } else {
        Vec::new()
    };

    let common_name = req.common_name.clone();
    let cert = generate_certificate(req, extra_sans).await?;

    let details = serde_json::json!({
        "common_name": common_name,
        "purpose": purpose,
        "path": cert.cert_path.to_string_lossy(),
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "certificate",
        None,
        &details,
    )
    .await;

    // 有 SAN 条目被丢弃时用独立文案提示用户：请求的主机名可能不在证书中
    let message_key = if cert.dropped_san_count > 0 {
        "server.certificate.generate_succeeded_san_dropped"
    } else {
        "server.certificate.generate_succeeded"
    };
    Ok(foims_common::ok_json((), message_key))
}

/// POST /api/system/certificate/ca/generate：生成站点根 CA（系统管理员；
/// 覆盖既有 CA，由旧 CA 签发的证书将不再被新链信任）。
pub async fn ca_generate(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    AppJson(req): AppJson<GenerateCaRequest>,
) -> Result<Response, AppError> {
    let ca_path = generate_ca(req).await?;

    let details = serde_json::json!({ "path": ca_path.to_string_lossy() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "certificate_ca",
        None,
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        (),
        "server.certificate.ca_generate_succeeded",
    ))
}

/// POST /api/system/certificate/ca/import：导入已有 CA 用于签发本站证书
/// （系统管理员；multipart 字段 cert/key 均必填，缺失或格式非法 400）。
pub async fn ca_import(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    multipart: Multipart,
) -> Result<Response, AppError> {
    let (cert_data, key_data) = read_multipart_cert_pair(multipart).await?;
    let ca_path = import_ca(cert_data, key_data).await?;

    let details = serde_json::json!({ "path": ca_path.to_string_lossy() });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "certificate_ca",
        None,
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        (),
        "server.certificate.ca_import_succeeded",
    ))
}

/// 从 multipart 中读取 cert/key（CA 导入用，两字段均必填）
async fn read_multipart_cert_pair(
    mut multipart: Multipart,
) -> Result<(Vec<u8>, Vec<u8>), AppError> {
    let mut cert_data: Option<Vec<u8>> = None;
    let mut key_data: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Validation(msg("server.certificate.read_failed").with("error", e)))?
    {
        let name = field.name().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(|e| {
            AppError::Validation(msg("server.certificate.read_failed").with("error", e))
        })?;
        match name.as_str() {
            "cert" => cert_data = Some(data.to_vec()),
            "key" => key_data = Some(data.to_vec()),
            _ => {}
        }
    }

    let cert_data =
        cert_data.ok_or_else(|| AppError::Validation(msg("server.certificate.ca_key_required")))?;
    let key_data =
        key_data.ok_or_else(|| AppError::Validation(msg("server.certificate.ca_key_required")))?;
    Ok((cert_data, key_data))
}

/// GET /api/certificate/ca/info：公开的 CA 状态查询（登录页据此显示/隐藏
/// 根证书下载入口）。
pub async fn ca_info() -> Result<Response, AppError> {
    let status: CaStatus = ca_status().await?;
    Ok(foims_common::ok_json(
        status,
        "server.certificate.list_retrieved",
    ))
}

/// GET /api/certificate/ca/download：下载站点根 CA 证书（公开端点，仅 PEM）。
pub async fn ca_download() -> Result<Response, AppError> {
    let content = read_ca_cert_pem().await?;
    serve_file(content, "foims-root-ca.crt", "application/x-pem-file")
}

/// 从 `public_url` 提取站点主机名，供生成 SAN 与导入证书校验共用。
///
/// IPv6 字面量以 `[]` 包裹，必须校验括号内确为合法 IPv6 地址；裸主机名
/// 会去掉端口。空 `public_url` 表示不附加主机名要求。
fn expected_nginx_hostnames(public_url: &str) -> Result<Vec<String>, AppError> {
    let public_url = public_url.trim();
    if public_url.is_empty() {
        return Ok(Vec::new());
    }
    let host_part = public_url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default();
    let invalid_url =
        || AppError::Validation(msg("server.common.invalid_param").with("param", "public_url"));
    let host = if host_part.starts_with('[') {
        let close = host_part.find(']').ok_or_else(invalid_url)?;
        let ipv6 = &host_part[1..close];
        ipv6.parse::<std::net::Ipv6Addr>()
            .map_err(|_| invalid_url())?
            .to_string()
    } else {
        host_part.split(':').next().unwrap_or_default().to_string()
    };
    if host.is_empty() {
        return Err(invalid_url());
    }
    Ok(vec![host])
}

fn serve_file(content: Vec<u8>, filename: &str, content_type: &str) -> Result<Response, AppError> {
    Ok((
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, content_type.to_string()),
            (
                axum::http::header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        content,
    )
        .into_response())
}

/// POST /api/system/certificate/import：导入证书对（系统管理员；multipart
/// 字段 cert/key 必填，ca 可选且会在校验通过后替换站点 CA 及旧 CA 私钥，
/// purpose 可选声明用途（缺省 nginx，非法值 400）；缺失或格式非法 400）。
pub async fn import(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let mut cert_data: Option<Vec<u8>> = None;
    let mut key_data: Option<Vec<u8>> = None;
    let mut ca_data: Option<Vec<u8>> = None;
    let mut purpose_text: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Validation(msg("server.certificate.read_failed").with("error", e)))?
    {
        let name = field.name().unwrap_or("").to_string();
        let data = field.bytes().await.map_err(|e| {
            AppError::Validation(msg("server.certificate.read_failed").with("error", e))
        })?;
        match name.as_str() {
            "cert" => cert_data = Some(data.to_vec()),
            "key" => key_data = Some(data.to_vec()),
            "ca" => ca_data = Some(data.to_vec()),
            // 用途为文本字段（nginx / agent，缺省 nginx）
            "purpose" => purpose_text = Some(String::from_utf8_lossy(&data).trim().to_string()),
            _ => {}
        }
    }

    let cert_data = cert_data
        .ok_or_else(|| AppError::Validation(msg("server.certificate.cert_file_missing")))?;
    let key_data = key_data
        .ok_or_else(|| AppError::Validation(msg("server.certificate.cert_file_missing")))?;

    let purpose = match purpose_text.as_deref() {
        None | Some("") => CertPurpose::default(),
        Some(text) => CertPurpose::parse(text).ok_or_else(|| {
            AppError::Validation(msg("server.certificate.purpose_invalid").with("purpose", text))
        })?,
    };

    // public_url 是终端实际访问地址：nginx 证书必须覆盖该主机名；agent
    // 证书使用独立的客户端用途，不做站点 SAN 校验。
    let expected_hostnames = if purpose == CertPurpose::Nginx {
        expected_nginx_hostnames(&state.config_snapshot().server.public_url)?
    } else {
        Vec::new()
    };
    let cert_path = import_certificate_with_ca(CertificateImportRequest {
        cert_pem: cert_data,
        key_pem: key_data,
        ca_pem: ca_data,
        purpose,
        expected_hostnames,
    })
    .await?;

    let details = serde_json::json!({
        "purpose": purpose,
        "path": cert_path.to_string_lossy(),
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "certificate",
        None,
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        (),
        "server.certificate.import_succeeded",
    ))
}

/// 在配置/证书生命周期写锁内执行完整操作。删除的 nginx 引用检查与文件
/// 删除、apply 的配置改写及特权 helper 调用都必须整体处于临界区。
async fn with_certificate_write_lock<T, F, Fut>(
    lock: &tokio::sync::Mutex<()>,
    operation: F,
) -> T
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let _guard = lock.lock().await;
    operation().await
}

/// DELETE /api/system/certificate/{kind}/{file_stem}：删除证书对（系统管理员；
/// kind 非法 400，文件不存在 404）。
pub async fn delete(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    Path((kind, file_stem)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let cert_kind = CertKind::parse(&kind)
        .ok_or_else(|| AppError::Validation(msg("server.certificate.kind_invalid")))?;

    with_certificate_write_lock(&state.config_write_lock, || {
        delete_certificate(cert_kind, &file_stem)
    })
    .await?;

    let details = serde_json::json!({ "kind": kind, "file_stem": file_stem });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "certificate",
        None,
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        (),
        "server.certificate.delete_succeeded",
    ))
}

/// 生产 systemd 沙箱下经固定 root oneshot 单元应用证书。
/// 申请文件只含已校验的 kind/stem，写入与 systemctl 启动由配置锁串行化。
async fn apply_via_privileged_helper(
    kind: CertKind,
    file_stem: &str,
) -> Result<Vec<String>, AppError> {
    let request_path = std::path::Path::new("/run/foims/nginx-apply.request");
    let body = format!("{}\n{file_stem}\n", kind_name(kind));
    foims_common::write_atomic(request_path, body.as_bytes()).map_err(|error| {
        AppError::Internal(msg("server.certificate.nginx_conf_write_failed").with("error", error))
    })?;
    let output = tokio::process::Command::new("systemctl")
        .args(["start", "foims-nginx-apply.service"])
        .output()
        .await
        .map_err(|error| {
            AppError::Internal(msg("server.certificate.apply_failed").with("error", error))
        })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Internal(
            msg("server.certificate.apply_failed").with("error", detail.into_owned()),
        ));
    }
    Ok(vec!["/etc/nginx/conf.d/foims.conf".to_string()])
}

fn kind_name(kind: CertKind) -> &'static str {
    match kind {
        CertKind::Generated => "generated",
        CertKind::Imported => "imported",
    }
}

/// POST /api/system/certificate/{kind}/{file_stem}/apply：把该证书的证书/私钥
/// 路径整体替换进 nginx 的 foims.conf（系统管理员；kind 非法 400，文件不存在
/// 404；不自动重启服务，由前端提示用户重启生效）。
pub async fn apply(
    State(state): State<Arc<AppState>>,
    meta: RequestMeta,
    _sysadmin: SysAdminUser,
    Path((kind, file_stem)): Path<(String, String)>,
) -> Result<Response, AppError> {
    let cert_kind = CertKind::parse(&kind)
        .ok_or_else(|| AppError::Validation(msg("server.certificate.kind_invalid")))?;

    foims_x509_management::validate_stem(&file_stem)?;
    let updated = with_certificate_write_lock(&state.config_write_lock, || async {
        if std::env::var_os("FOIMS_NGINX_APPLY_HELPER").is_some() {
            apply_via_privileged_helper(cert_kind, &file_stem).await
        } else {
            let result = apply_certificate_to_nginx(cert_kind, &file_stem).await?;
            Ok::<Vec<String>, AppError>(
                result
                    .updated
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            )
        }
    })
    .await?;
    let details = serde_json::json!({
        "kind": kind,
        "file_stem": file_stem,
        "updated": updated,
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "certificate",
        None,
        &details,
    )
    .await;

    Ok(foims_common::ok_json(
        (),
        "server.certificate.apply_succeeded",
    ))
}

#[cfg(test)]
mod tests {
    use super::with_certificate_write_lock;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::{Mutex, oneshot};

    #[tokio::test]
    async fn 证书写锁_后一操作等待前一操作完整结束() {
        let lock = Arc::new(Mutex::new(()));
        let (first_started_tx, first_started_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();

        let first_lock = Arc::clone(&lock);
        let first = tokio::spawn(async move {
            with_certificate_write_lock(&first_lock, || async {
                first_started_tx.send(()).unwrap_or(());
                release_rx.await.unwrap_or(());
            })
            .await;
        });
        first_started_rx.await.unwrap_or(());

        let second_lock = Arc::clone(&lock);
        let second_entered = Arc::new(AtomicBool::new(false));
        let entered = Arc::clone(&second_entered);
        let second = tokio::spawn(async move {
            with_certificate_write_lock(&second_lock, || async {
                entered.store(true, Ordering::SeqCst);
            })
            .await;
        });
        tokio::task::yield_now().await;
        assert!(!second_entered.load(Ordering::SeqCst));

        release_tx.send(()).unwrap_or(());
        first.await.unwrap_or(());
        second.await.unwrap_or(());
        assert!(second_entered.load(Ordering::SeqCst));
    }
}
