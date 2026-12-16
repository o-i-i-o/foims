//! PostgreSQL 连接 URL、任务参数、连接池与指标的公共入口。

mod config;
mod metrics;
mod pool;

pub use config::PoolConfig;
pub use metrics::{PoolMetrics, PoolMetricsSnapshot, RequestMetricGuard, RequestOutcome};
pub use pool::{DbPool, PoolStatus};

use sqlx::{PgConnection, PgPool, QueryBuilder};
use uuid::Uuid;

use crate::config::DatabaseConfig;
use crate::{AppError, AppMessage, msg};

/// 多态链路端点白名单，与 cable_links 的数据库 CHECK 约束一致。
pub const CABLE_LINK_ENDPOINT_TYPES: [&str; 3] = ["net_outlet", "device_interface", "patch_panel"];

/// 排序并原地去重端点，返回前缀中唯一端点的数量。
fn normalize_cable_endpoints(endpoints: &mut [(&str, Uuid)]) -> usize {
    endpoints.sort_unstable();
    let mut unique = 0usize;
    for index in 0..endpoints.len() {
        if unique == 0 || endpoints[unique - 1] != endpoints[index] {
            endpoints[unique] = endpoints[index];
            unique += 1;
        }
    }
    unique
}

/// 在调用方事务连接上按 `(类型, UUID)` 顺序锁定全部链路端点。
///
/// 普通建线、CSV 和候选接受共用此入口；必须在对应 UPSERT/INSERT 前调用，
/// 不能从连接池另取连接，否则行锁不在写入事务内，也无法与端点删除互斥。
pub async fn lock_cable_link_endpoints(
    conn: &mut PgConnection,
    endpoints: &mut [(&str, Uuid)],
) -> Result<(), AppError> {
    let unique = normalize_cable_endpoints(endpoints);
    for (endpoint_type, endpoint_id) in &endpoints[..unique] {
        let table = match *endpoint_type {
            "net_outlet" => "net_outlets",
            "device_interface" => "device_interfaces",
            "patch_panel" => "patch_panels",
            _ => {
                return Err(AppError::Validation(
                    msg("server.cable_link.invalid_endpoint_type")
                        .with("types", CABLE_LINK_ENDPOINT_TYPES.join(", ")),
                ));
            }
        };
        // 表名来自上面的固定白名单，端点 ID 始终使用绑定参数。
        let mut builder = QueryBuilder::new("SELECT id FROM ");
        builder.push(table);
        builder.push(" WHERE id = ");
        builder.push_bind(*endpoint_id);
        builder.push(" FOR UPDATE");
        let locked: Option<Uuid> = builder
            .build_query_scalar()
            .persistent(false)
            .fetch_optional(&mut *conn)
            .await?;
        if locked.is_none() {
            return Err(AppError::Validation(
                msg("server.cable_link.endpoint_not_found")
                    .with("type", *endpoint_type)
                    .with("id", *endpoint_id),
            ));
        }
    }
    Ok(())
}

/// 对 PostgreSQL URL 中的用户信息与路径组件做百分号编码。
pub fn url_encode_component(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                result.push(byte as char);
            }
            _ => {
                result.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    result
}

/// 将配置中的 PostgreSQL 主机归一为 CLI 与 pgpass 使用的裸主机形式。
///
/// URL 中的 IPv6 主机需要方括号，而 `psql`/`pg_dump -h` 与 pgpass 主机
/// 字段使用裸地址；`[::1]` 直接传给后两者会导致连接或口令匹配失败。
#[must_use]
pub fn normalize_postgres_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .filter(|inner| !inner.is_empty())
        .unwrap_or(host)
}

/// 基于共享数据库配置构造唯一的 PostgreSQL 连接 URL。
///
/// `database` 允许调用方连接 `postgres` 维护库而非配置中的业务库。
/// 用户名、密码和库名按 URL 组件编码；IPv6 主机先去除配置中可能存在的
/// 方括号，再按 URL 语法统一包裹，避免重复包裹。
#[must_use]
pub fn build_postgres_url(config: &DatabaseConfig, database: &str) -> String {
    let host = normalize_postgres_host(&config.host);
    let url_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!(
        "postgres://{}:{}@{}:{}/{}",
        url_encode_component(&config.username),
        url_encode_component(&config.password),
        url_host,
        config.port,
        url_encode_component(database)
    )
}

/// 组织树、在用模板与房间组织归属的全局事务级写锁。
///
/// 组织创建原本按“父组织→模板”加行锁，房间更新按“房间→组织”加锁；
/// CSV 还会批量触碰多棵树。用一把固定咨询锁把这些低频路径统一为
/// “组织路径锁→行锁”，避免批量导入与 API 形成跨表反向等待。
pub const ORGANIZATION_PATH_WRITE_LOCK_KEY: i64 = 7_132_341_928_754_111;

/// 获取组织路径/模板写锁；必须在事务内调用，随提交或回滚自动释放。
pub async fn acquire_organization_path_write_lock(
    conn: &mut sqlx::PgConnection,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ORGANIZATION_PATH_WRITE_LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// 天数类定时任务（日志清理、IP 状态同步）的默认保留/判停天数。
pub const DEFAULT_TASK_DAYS: i32 = 30;
/// 天数类定时任务允许的最小整数天数。
pub const MIN_TASK_DAYS: i64 = 1;
/// 天数类定时任务允许的最大整数天数（约 10 年）。
pub const MAX_TASK_DAYS: i64 = 3650;

/// 严格解析定时任务配置中的 `days`。
///
/// 只有键完全缺失时才使用 [`DEFAULT_TASK_DAYS`]；显式 null、字符串、
/// 布尔、小数和越界整数都必须拒绝，不能静默回落为 30 后误删数据。
/// 创建、更新与执行器共用此入口，确保落库前和运行时口径一致。
pub fn parse_task_days_config(config: &serde_json::Value) -> Result<i32, AppMessage> {
    let invalid = || msg("server.common.invalid_param").with("param", "days (integer in 1..=3650)");
    // 配置根必须是对象；只有对象中缺少 days 键才允许默认值。
    let Some(object) = config.as_object() else {
        return Err(invalid());
    };
    let Some(value) = object.get("days") else {
        return Ok(DEFAULT_TASK_DAYS);
    };
    let days = value.as_i64().ok_or_else(invalid)?;
    if !(MIN_TASK_DAYS..=MAX_TASK_DAYS).contains(&days) {
        return Err(invalid());
    }
    i32::try_from(days).map_err(|_| invalid())
}

/// 采集/离线判定类任务的间隔下限（秒），与任务类型目录保持一致。
pub const MIN_TASK_INTERVAL_SECS: u64 = 60;
/// 采集/离线判定类任务的间隔上限（秒，一天）。
pub const MAX_TASK_INTERVAL_SECS: u64 = 86_400;

/// 严格读取任务自身的 `interval_secs`；缺失时使用代码默认值。
///
/// 与旧的“非法值静默回退”不同，已持久化的非法配置必须让本轮失败并提示
/// 管理员修复，避免页面和离线判定/采集阈值实际行为不一致。
pub fn parse_task_interval_secs(
    config: &serde_json::Value,
    default: u64,
) -> Result<u64, AppMessage> {
    let invalid = || {
        msg("server.common.invalid_param").with(
            "param",
            format!(
                "interval_secs (integer in {MIN_TASK_INTERVAL_SECS}..={MAX_TASK_INTERVAL_SECS})"
            ),
        )
    };
    let object = config.as_object().ok_or_else(invalid)?;
    let Some(value) = object.get("interval_secs") else {
        return Ok(default);
    };
    let interval = value.as_u64().ok_or_else(invalid)?;
    if !(MIN_TASK_INTERVAL_SECS..=MAX_TASK_INTERVAL_SECS).contains(&interval) {
        return Err(invalid());
    }
    Ok(interval)
}

/// 设备探测用 IP：该设备网口的 IP 按 `created_at` 升序取首个（多地址时
/// 口径固定为最早登记的一条，`id` 作确定性 tiebreaker），未登记返回 None。
///
/// SNMP / IPMI 等带外探测共用同一口径，避免各域各写一份 SQL 出现排序差异。
pub async fn device_probe_ip(
    pool: &PgPool,
    device_id: &Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let ip_address: Option<String> = sqlx::query_scalar(
        r"SELECT host(i.ip_address) FROM interface_ips i
           JOIN device_interfaces di ON i.device_interface_id = di.id
           WHERE di.device_id = $1
           ORDER BY i.created_at, i.id LIMIT 1",
    )
    .bind(device_id)
    .fetch_optional(pool)
    .await?
    .flatten();

    Ok(ip_address.filter(|ip| !ip.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn test_database_config() -> DatabaseConfig {
        DatabaseConfig {
            host: "localhost".to_string(),
            port: 5432,
            database: "test".to_string(),
            username: "user".to_string(),
            password: "pass".to_string(),
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            query_timeout_secs: 30,
            health_check_interval_secs: 30,
        }
    }

    #[tokio::test]
    async fn test_pool_metrics() {
        let metrics = PoolMetrics::new();

        metrics.record_request_start();
        assert_eq!(metrics.total_requests.load(Ordering::Relaxed), 1);
        assert_eq!(metrics.inflight_requests.load(Ordering::Relaxed), 1);

        metrics.record_request_complete(100, RequestOutcome::Handled);
        assert_eq!(metrics.inflight_requests.load(Ordering::Relaxed), 0);
        assert_eq!(metrics.avg_request_time_ms.load(Ordering::Relaxed), 100);

        metrics.update_connection_counts(5, 3);
        assert_eq!(metrics.active_connections.load(Ordering::Relaxed), 5);
        assert_eq!(metrics.idle_connections.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn test_pool_config_default() {
        let config = PoolConfig::default();
        assert_eq!(config.max_connections, 10);
        assert_eq!(config.min_connections, 5);
        assert_eq!(config.acquire_timeout_secs, 15);
        assert_eq!(config.health_check_interval_secs, 30);
    }

    #[test]
    fn test_pool_config_validation() {
        let valid_config = PoolConfig::default();
        assert!(valid_config.validate().is_ok());

        for max_connections in [0, 1] {
            let invalid_config = PoolConfig {
                max_connections,
                min_connections: 0,
                ..Default::default()
            };
            assert!(invalid_config.validate().is_err());
        }

        let minimum_config = PoolConfig {
            max_connections: 2,
            min_connections: 1,
            ..Default::default()
        };
        assert!(minimum_config.validate().is_ok());

        let invalid_config2 = PoolConfig {
            min_connections: 100,
            max_connections: 10,
            ..Default::default()
        };
        assert!(invalid_config2.validate().is_err());

        let invalid_config3 = PoolConfig {
            max_lifetime_secs: 60,
            idle_timeout_secs: 120,
            ..Default::default()
        };
        assert!(invalid_config3.validate().is_err());
    }

    #[test]
    fn test_pool_config_min_connections_validation() {
        let db_config = test_database_config();
        let pool_config = PoolConfig::from(&db_config);
        assert_eq!(pool_config.min_connections, 5);
        assert!(pool_config.min_connections <= pool_config.max_connections);

        let mut invalid_db_config = db_config;
        invalid_db_config.min_connections = 20;
        let invalid_pool_config = PoolConfig::from(&invalid_db_config);
        assert_eq!(
            invalid_pool_config.min_connections, 20,
            "From 应保留原始值而不是静默钳制"
        );
        assert!(
            invalid_pool_config.validate().is_err(),
            "min > max 必须由 validate 显式拒绝"
        );
    }

    #[test]
    fn postgres_url_编码用户名密码和库名() {
        let mut config = test_database_config();
        config.username = "u@ser".to_string();
        config.password = r"p:ss/w\?".to_string();

        assert_eq!(
            build_postgres_url(&config, "my/db"),
            "postgres://u%40ser:p%3Ass%2Fw%5C%3F@localhost:5432/my%2Fdb"
        );
    }

    #[test]
    fn postgres_url_正确处理_ipv6方括号() {
        let mut config = test_database_config();
        for host in ["2001:db8::1", "[2001:db8::1]", "::1", "[::1]"] {
            config.host = host.to_string();
            let expected = if host.contains("2001") {
                "postgres://user:pass@[2001:db8::1]:5432/postgres"
            } else {
                "postgres://user:pass@[::1]:5432/postgres"
            };
            assert_eq!(build_postgres_url(&config, "postgres"), expected);
        }
    }

    #[test]
    fn postgres_cli主机_统一为裸地址() {
        assert_eq!(normalize_postgres_host("localhost"), "localhost");
        assert_eq!(normalize_postgres_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(normalize_postgres_host("2001:db8::1"), "2001:db8::1");
        assert_eq!(normalize_postgres_host("[2001:db8::1]"), "2001:db8::1");
        assert_eq!(normalize_postgres_host("[::1]"), "::1");
        // 不完整或空括号不是合法 IPv6 字面量，交给连接层报错，避免改写用户输入。
        assert_eq!(normalize_postgres_host("["), "[");
        assert_eq!(normalize_postgres_host("[]"), "[]");
    }

    #[test]
    fn 定时任务days_仅缺失时默认30() {
        assert_eq!(
            parse_task_days_config(&serde_json::json!({})).map_err(|e| e.key().to_string()),
            Ok(30)
        );
        assert_eq!(
            parse_task_days_config(&serde_json::json!({"other": 1}))
                .map_err(|e| e.key().to_string()),
            Ok(30)
        );
        for days in [1, 30, 3650] {
            assert_eq!(
                parse_task_days_config(&serde_json::json!({"days": days}))
                    .map_err(|e| e.key().to_string()),
                Ok(days)
            );
        }
    }

    #[test]
    fn 定时任务days_配置根必须是对象() {
        assert!(parse_task_days_config(&serde_json::Value::Null).is_err());
        assert!(parse_task_days_config(&serde_json::json!(30)).is_err());
        assert!(parse_task_days_config(&serde_json::json!([])).is_err());
    }

    #[test]
    fn 链路端点_按类型与id排序并原地去重() {
        let id_a = Uuid::from_u128(1);
        let id_b = Uuid::from_u128(2);
        let mut endpoints = [
            ("patch_panel", id_b),
            ("device_interface", id_b),
            ("net_outlet", id_a),
            ("patch_panel", id_b),
            ("device_interface", id_a),
            ("device_interface", id_b),
        ];

        let unique = normalize_cable_endpoints(&mut endpoints);

        assert_eq!(unique, 4);
        assert_eq!(
            &endpoints[..unique],
            &[
                ("device_interface", id_a),
                ("device_interface", id_b),
                ("net_outlet", id_a),
                ("patch_panel", id_b),
            ]
        );
    }

    #[test]
    fn 定时任务days_显式非法值全部拒绝() {
        let invalid = [
            serde_json::Value::Null,
            serde_json::json!("30"),
            serde_json::json!(true),
            serde_json::json!(false),
            serde_json::json!(1.5),
            serde_json::json!(30.0),
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(3651),
            serde_json::json!(i64::MAX),
            serde_json::json!([]),
            serde_json::json!({}),
        ];
        for value in invalid {
            assert!(
                parse_task_days_config(&serde_json::json!({"days": value})).is_err(),
                "非法 days 必须拒绝：{value}"
            );
        }
    }
}
