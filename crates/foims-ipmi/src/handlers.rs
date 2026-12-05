//! IPMI 连通性探测 handler（test-ipmi）。
//!
//! 探测入参允许与设备库配置混用（请求字段逐项优先，凭据经解密）；目标地址受
//! SSRF 约束，组播与链路本地段拒绝，回环与私有段只告警放行（与 SNMP 同口径）。
//! 会话端口固定 623（ruipmi 约束），不可由请求覆盖。

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::response::Response;
use uuid::Uuid;

use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::log_info;
use foims_common::{AppError, msg};
use foims_models::IpmiTestRequest;

use crate::core::{IpmiParams, get_device_ipmi_config, normalize_auth_algo, test_ipmi};

/// POST /api/resources/devices/{id}/test-ipmi：按设备库已存配置发起连通性
/// 探测；路径 `id` 覆盖请求体的 `device_id`，其余口径同
/// `/api/resources/devices/test-ipmi`。
pub async fn test_ipmi_connection_by_id<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(device_id): Path<Uuid>,
    AppJson(req): AppJson<IpmiTestRequest>,
) -> Result<Response, AppError> {
    let mut test_req = req;
    test_req.device_id = Some(device_id);
    test_ipmi_connection(State(state), AppJson(test_req)).await
}

/// POST /api/resources/devices/test-ipmi：向目标地址发起一次性 IPMI RMCP+ 探测。
/// 请求字段逐项优先、缺省回退设备库配置（口令经解密），合并后统一校验；
/// 设备不存在 404，IP 缺失/非法/组播/链路本地 400，凭据或算法非法 400，
/// 探测失败 400。
pub async fn test_ipmi_connection<P: DbProvider>(
    State(state): State<Arc<P>>,
    AppJson(req): AppJson<IpmiTestRequest>,
) -> Result<Response, AppError> {
    let device_id_label = req.device_id.map(|d| d.to_string()).unwrap_or_default();
    let ip_label = req.ip_address.clone().unwrap_or_default();
    log_info!(
        "log.device.ipmi.test_request",
        device_id = device_id_label,
        ip = ip_label
    );

    // 设备侧用户名、口令和算法分别读取，避免任一凭据缺失时整体丢失，
    // 使请求可以只覆盖其中一项（例如只临时输入口令）。
    let device_config = if let Some(device_id) = req.device_id {
        let conn = state.pool()?.get_conn();
        let (device, ip_address) = get_device_ipmi_config(&conn, &device_id).await?;
        let options = device.to_ipmi_param_options_async().await?;
        Some((ip_address, options))
    } else {
        None
    };

    let (ip, username, password, auth_algo) = if let Some((device_ip, stored)) = device_config {
        (
            or_present(req.ip_address, device_ip),
            or_present(req.ipmi_username, stored.username),
            or_present(req.ipmi_password, stored.password),
            or_present(req.ipmi_auth_algo, stored.auth_algo),
        )
    } else {
        (
            req.ip_address,
            req.ipmi_username,
            req.ipmi_password,
            req.ipmi_auth_algo,
        )
    };

    let ip = ip
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::Validation(msg("server.device.ipmi.ip_required")))?;

    // SSRF 判定复用各主动探测共用实现；仅把拒绝错误映射回 IPMI 既有 key，
    // 保持前端已有文案与调用方错误处理不变。
    ip.parse::<std::net::IpAddr>()
        .map_err(|_| AppError::Validation(msg("server.device.ipmi.ip_invalid").with("ip", &ip)))
        .and_then(|parsed| {
            foims_common::net::guard_probe_ip_with_log_domain(parsed, "ipmi")
                .map_err(map_guard_probe_error)
        })?;

    // 先校验算法，确保即使凭据不全，非法算法也不会被误报或静默回退。
    let auth_algo = normalize_auth_algo(auth_algo)?;
    let username = username
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::Validation(msg("server.device.ipmi.credentials_required")))?;
    let password = password
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| AppError::Validation(msg("server.device.ipmi.credentials_required")))?;

    let params = IpmiParams {
        ip: ip.clone(),
        username,
        password,
        auth_algo,
    };

    // 凭据属敏感物料，日志只记目标与算法、不落明文
    log_info!(
        "log.device.ipmi.test_params",
        ip = ip,
        auth_algo = params.auth_algo.clone()
    );

    match test_ipmi(&params).await {
        Ok(()) => {
            let success = msg("server.device.ipmi.test_success");
            // 保留既有 data.summary 字段结构，但值改为规范 i18n key，
            // 不再由后端生成中文设备摘要；前端仍只需读取成功状态与 message。
            Ok(foims_common::ok_json(
                serde_json::json!({ "summary": success.key() }),
                success,
            ))
        }
        Err(e) => Err(AppError::Ipmi(
            msg("server.device.ipmi.test_failed").with("error", e.message().log_string()),
        )),
    }
}

/// 请求字段仅在 None 时回退设备值；Some(空白) 是显式输入，
/// 交给后续统一校验拒绝，避免静默掩盖非法算法或缺失凭据。
fn or_present(request: Option<String>, stored: Option<String>) -> Option<String> {
    request.or(stored)
}

/// 将共用 SSRF 守卫的 SNMP 命名错误键转换为 IPMI 端点原有键；
/// 这里不复制地址段判断，只做消息域映射。
fn map_guard_probe_error(error: AppError) -> AppError {
    let AppError::Validation(message) = error else {
        return error;
    };
    let mapped_key = match message.key() {
        "server.device.snmp.multicast_forbidden" => Some("server.device.ipmi.multicast_forbidden"),
        "server.device.snmp.link_local_forbidden" => {
            Some("server.device.ipmi.link_local_forbidden")
        }
        _ => None,
    };
    match mapped_key {
        Some(key) => AppError::Validation(msg(key)),
        None => AppError::Validation(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{DeviceForIpmi, IPMI_AUTH_SHA256};

    /// 测试桩：pool 为 None，迫使探测走直接 IP 输入路径，不触及数据库分支
    #[derive(Clone)]
    struct TestState {
        pool: Option<foims_common::db::DbPool>,
    }

    impl foims_common::DbProvider for TestState {
        fn pool(&self) -> Result<&foims_common::db::DbPool, foims_common::AppError> {
            self.pool.as_ref().ok_or_else(|| {
                foims_common::AppError::Internal(foims_common::msg("server.db.not_initialized"))
            })
        }
    }

    fn make_state() -> Arc<TestState> {
        Arc::new(TestState { pool: None })
    }

    fn device(username: Option<&str>, password: Option<&str>) -> DeviceForIpmi {
        DeviceForIpmi {
            id: Uuid::new_v4(),
            name: "bmc-test".to_string(),
            ipmi_username: username.map(str::to_string),
            // None 表示无密文；本测试不触发解密，也不依赖运行环境密钥。
            ipmi_password: password.map(str::to_string),
            ipmi_port: None,
            ipmi_auth_algo: None,
        }
    }

    /// 发起 IPMI 连接测试并断言返回的错误消息 key
    async fn assert_ipmi_ip_rejected(ip: Option<&str>, expected_key: &str) {
        let req = IpmiTestRequest {
            device_id: None,
            ip_address: ip.map(str::to_string),
            ipmi_username: Some("admin".to_string()),
            ipmi_password: Some("secret".to_string()),
            ipmi_auth_algo: Some(IPMI_AUTH_SHA256.to_string()),
        };
        let result = test_ipmi_connection(State(make_state()), AppJson(req)).await;
        let err = result.err().unwrap_or_else(|| panic!("IP {ip:?} 应被拒绝"));
        assert!(
            matches!(err, AppError::Validation(_)),
            "应返回 Validation 错误，实际: {err}"
        );
        assert_eq!(
            err.message().key(),
            expected_key,
            "IP {ip:?} 的拒绝原因不符"
        );
    }

    #[test]
    fn credential_merge_preserves_device_password_when_only_username_overridden() {
        let merged_username = or_present(
            Some("request-user".to_string()),
            Some("device-user".to_string()),
        );
        let merged_password = or_present(None, Some("device-password".to_string()));
        assert_eq!(merged_username.as_deref(), Some("request-user"));
        assert_eq!(merged_password.as_deref(), Some("device-password"));
        // Some(空) 不被当作 None 静默回退，后续统一校验会拒绝。
        assert_eq!(
            or_present(Some(String::new()), Some("device-password".to_string())).as_deref(),
            Some("")
        );
    }

    #[tokio::test]
    async fn device_param_options_keep_username_when_password_missing() {
        let options = device(Some("admin"), None)
            .to_ipmi_param_options_async()
            .await
            .unwrap_or_else(|e| panic!("读取逐项参数失败: {e}"));
        assert_eq!(options.username.as_deref(), Some("admin"));
        assert_eq!(options.password, None);
        assert_eq!(options.auth_algo, None);
    }

    #[tokio::test]
    async fn test_ipmi_rejects_invalid_auth_algo_before_connecting() {
        let req = IpmiTestRequest {
            device_id: None,
            // TEST-NET 地址不属于私网/回环等告警段，校验通过后即检查算法，
            // 因此不会真正发起网络连接。
            ip_address: Some("192.0.2.1".to_string()),
            ipmi_username: Some("admin".to_string()),
            ipmi_password: Some("secret".to_string()),
            ipmi_auth_algo: Some("md5".to_string()),
        };
        let result = test_ipmi_connection(State(make_state()), AppJson(req)).await;
        let err = result.err().unwrap_or_else(|| panic!("非法算法应被拒绝"));
        assert!(matches!(err, AppError::Validation(_)));
        assert_eq!(
            err.message().key(),
            "server.device.validation.ipmi_auth_algo_invalid"
        );
    }

    #[tokio::test]
    async fn test_ipmi_rejects_multicast_addresses() {
        assert_ipmi_ip_rejected(Some("224.0.0.1"), "server.device.ipmi.multicast_forbidden").await;
        assert_ipmi_ip_rejected(Some("ff02::1"), "server.device.ipmi.multicast_forbidden").await;
    }

    #[tokio::test]
    async fn test_ipmi_rejects_link_local_and_metadata_addresses() {
        assert_ipmi_ip_rejected(
            Some("169.254.1.1"),
            "server.device.ipmi.link_local_forbidden",
        )
        .await;
        assert_ipmi_ip_rejected(
            Some("169.254.169.254"),
            "server.device.ipmi.link_local_forbidden",
        )
        .await;
    }

    #[tokio::test]
    async fn test_ipmi_rejects_invalid_or_missing_ip() {
        assert_ipmi_ip_rejected(Some("not-an-ip"), "server.device.ipmi.ip_invalid").await;
        assert_ipmi_ip_rejected(None, "server.device.ipmi.ip_required").await;
        assert_ipmi_ip_rejected(Some(""), "server.device.ipmi.ip_required").await;
    }

    #[tokio::test]
    async fn test_ipmi_requires_credentials() {
        let req = IpmiTestRequest {
            device_id: None,
            ip_address: Some("192.0.2.1".to_string()),
            ipmi_username: None,
            ipmi_password: None,
            ipmi_auth_algo: None,
        };
        let result = test_ipmi_connection(State(make_state()), AppJson(req)).await;
        let err = result.err().unwrap_or_else(|| panic!("缺凭据应被拒绝"));
        assert_eq!(
            err.message().key(),
            "server.device.ipmi.credentials_required"
        );
    }
}
