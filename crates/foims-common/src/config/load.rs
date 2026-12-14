//! 配置路径搜索、环境变量覆盖、密钥准备、加载校验与 TOML 定点更新。

use config::Config as ConfigBuilder;
use std::path::Path;

use super::ipmi::IpmiLiveConfig;
use super::model::Config;
use super::snmp::{
    SNMP_TRAP_STANDARD_PORT, SnmpLiveConfig, UNPRIVILEGED_PORT_MAX, UNPRIVILEGED_PORT_MIN,
    is_valid_agent_port, is_valid_trap_port,
};

// 配置文件搜索路径（按优先级）：系统配置目录（服务/安装包部署）、当前目录（仅开发
// 环境直接运行二进制时使用；systemd 单元不设工作目录，不会命中此项）
//
// 前端静态资源由 nginx 托管，配置只落在 /etc/foims 或开发工作目录。
pub const CONFIG_PATHS: [&str; 2] = ["/etc/foims/config", "config"];

/// 命中的配置路径主干（不含 .toml 后缀，按 [`CONFIG_PATHS`] 优先级）；
/// 全部候选不存在时回退系统配置目录默认值。
#[must_use]
pub fn get_config_path() -> &'static str {
    for path in &CONFIG_PATHS {
        if Path::new(&format!("{path}.toml")).exists() {
            return path;
        }
    }
    "/etc/foims/config"
}

#[must_use]
pub fn get_config_file_path() -> String {
    format!("{}.toml", get_config_path())
}

/// 配置示例中的公开 JWT 占位符；只在这一精确值出现时自动生成新机密。
pub const JWT_SECRET_PLACEHOLDER: &str = "CHANGE_ME_TO_RANDOM_32_PLUS_CHARS";

/// 旧打包脚本生成的共享密钥格式：固定前缀 + 28 位 ASCII 字母数字。
/// 仅匹配这一精确形状，用于升级时消除旧包“所有实例同密钥”的历史风险。
fn is_legacy_package_jwt_secret(secret: &str) -> bool {
    let Some(random_part) = secret.strip_prefix("A1a!") else {
        return false;
    };
    random_part.len() == 28 && random_part.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 应用 JWT 密钥来源：非空环境变量优先；仅精确匹配公开示例占位符时，
/// 为当前部署生成并持久化随机密钥。自定义弱密钥不在此处自动轮换。
fn apply_jwt_secret(
    current: &mut String,
    config_file: &str,
    env_secret: Option<String>,
) -> Result<(), config::ConfigError> {
    if let Some(secret) = env_secret {
        if secret == JWT_SECRET_PLACEHOLDER {
            return Err(config::ConfigError::Message(
                "FOIMS_JWT_SECRET 不能使用仓库示例占位符".to_string(),
            ));
        }
        *current = secret;
        return Ok(());
    }

    if current == JWT_SECRET_PLACEHOLDER || is_legacy_package_jwt_secret(current) {
        let secret = generate_local_jwt_secret();
        update_toml_value(
            config_file,
            "jwt",
            "secret",
            toml_edit::Value::from(secret.as_str()),
        )?;
        *current = secret;
    }
    Ok(())
}

/// 生成本机 JWT 密钥：64 字节随机数经 Base64 编码，含大小写、数字与符号。
fn generate_local_jwt_secret() -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use rand::RngExt;

    let mut bytes = [0u8; 64];
    rand::rng().fill(&mut bytes);
    STANDARD.encode(bytes)
}

/// 保留 TOML 原有格式与注释，仅替换指定段中已存在的键并原子落盘。
///
/// 初始化向导和首次启动密钥生成不能整体序列化 `Config`：那会丢弃示例
/// 文件中的运维说明。目标段或键缺失时返回错误，避免调用方以为安全开关
/// 已落盘而实际没有变化。
pub fn update_toml_value(
    path: &str,
    section: &str,
    key: &str,
    value: toml_edit::Value,
) -> Result<(), config::ConfigError> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| config::ConfigError::Message(format!("读取配置文件 {path} 失败: {e}")))?;
    let mut document = content
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| config::ConfigError::Message(format!("解析配置文件 {path} 失败: {e}")))?;
    let Some(table) = document
        .get_mut(section)
        .and_then(|item| item.as_table_like_mut())
    else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 缺少 [{section}] 表，拒绝静默新增或继续使用未更新的值"
        )));
    };
    let Some(item) = table.get_mut(key) else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 的 [{section}] 段缺少 {key} 键，拒绝静默新增"
        )));
    };
    let Some(old_value) = item.as_value_mut() else {
        return Err(config::ConfigError::Message(format!(
            "配置文件 {path} 的 [{section}].{key} 不是标量值"
        )));
    };
    let decor = old_value.decor().clone();
    let mut new_value = value;
    *new_value.decor_mut() = decor;
    *old_value = new_value;
    crate::write_atomic(path, document.to_string().as_bytes())
        .map_err(|e| config::ConfigError::Message(format!("原子写入配置文件 {path} 失败: {e}")))?;
    Ok(())
}

impl Config {
    /// 加载配置：按 [`CONFIG_PATHS`] 命中文件 → `FOIMS_*` 环境变量覆盖 →
    /// 缺段归一（[snmp.live] 补默认）→ 关键项校验（database.host 非空、
    /// jwt.secret ≥32 字节），任一校验失败返回 Err 阻止启动。
    pub fn load() -> Result<Self, config::ConfigError> {
        let mut builder = ConfigBuilder::builder();

        let config_path = get_config_path();
        let config_file = format!("{config_path}.toml");

        if Path::new(&config_file).exists() {
            builder = builder.add_source(config::File::with_name(config_path));
        }

        // 环境变量优先于配置文件；单下划线即嵌套分隔符（separator="_" 映射为 "."），支持：
        // - FOIMS_DATABASE_PASSWORD（覆盖 database.password）
        // - FOIMS_JWT_SECRET（覆盖 jwt.secret）
        builder = builder.add_source(
            config::Environment::default()
                .prefix("FOIMS")
                .separator("_")
                .try_parsing(true),
        );

        let config = builder.build()?;
        let mut config: Self = config.try_deserialize()?;

        // [snmp.live] 的缺省归一口径见 SnmpLiveConfig 字段注释（反序列化保持 None）
        if config.snmp.live.is_none() {
            config.snmp.live = Some(SnmpLiveConfig::default());
        }
        // [ipmi.live] 同口径归一：缺省开启，零配置即得 IPMI 秒级实时展示
        if config.ipmi.live.is_none() {
            config.ipmi.live = Some(IpmiLiveConfig::default());
        }

        if let Ok(db_password) = std::env::var("FOIMS_DATABASE_PASSWORD")
            && !db_password.is_empty()
        {
            config.database.password = db_password;
        }

        let env_secret = std::env::var("FOIMS_JWT_SECRET")
            .ok()
            .filter(|secret| !secret.is_empty());
        apply_jwt_secret(&mut config.jwt.secret, &config_file, env_secret)?;

        if config.database.host.is_empty() {
            return Err(config::ConfigError::Message(
                "Database host is required".to_string(),
            ));
        }

        if config.jwt.secret.len() < 32 {
            return Err(config::ConfigError::Message(
                "JWT secret must be at least 32 characters long".to_string(),
            ));
        }

        // 监听端口与运行身份约束对齐（普通用户 foims 运行，仅 trap 标准端口
        // 162 有 cap_net_bind_service 授权）：非法端口落盘会让对应监听
        // 绑定失败静默失效，启动即拒绝以便及时发现。`[snmp.trap]` 与
        // `[agent]` 以数据库为唯一事实源，文件段仅用于一次性导入，此处校验
        // 的文件值会在 DB 合并后由 [`Config::validate_runtime`] 再次校验
        config.validate_runtime()?;

        Ok(config)
    }

    /// 运行时监听参数校验（文件加载、以及 DB 值合并后调用）。
    ///
    /// 服务以普通用户 foims 运行，仅 trap 标准端口 162 有
    /// `cap_net_bind_service` 授权：非法端口/空监听地址会让监听绑定
    /// 失败静默失效，必须在启动合并配置后立即拒绝，而不是带着无效
    /// 配置继续运行。
    pub fn validate_runtime(&self) -> Result<(), config::ConfigError> {
        if self.snmp.trap.bind_addr.trim().is_empty() {
            return Err(config::ConfigError::Message(
                "SNMP trap bind_addr must not be empty".to_string(),
            ));
        }
        if !is_valid_trap_port(self.snmp.trap.port) {
            return Err(config::ConfigError::Message(format!(
                "SNMP trap port must be {} or in {}-{}, got {}",
                SNMP_TRAP_STANDARD_PORT,
                UNPRIVILEGED_PORT_MIN,
                UNPRIVILEGED_PORT_MAX,
                self.snmp.trap.port
            )));
        }
        if self.agent.bind_addr.trim().is_empty() {
            return Err(config::ConfigError::Message(
                "Agent bind_addr must not be empty".to_string(),
            ));
        }
        if !is_valid_agent_port(self.agent.port) {
            return Err(config::ConfigError::Message(format!(
                "Agent report port must be in {}-{} (non-privileged), got {}",
                UNPRIVILEGED_PORT_MIN, UNPRIVILEGED_PORT_MAX, self.agent.port
            )));
        }
        Ok(())
    }
}

/// 解析带单位的时间字符串为秒数，如 `"90s"`、`"5m"`、`"2h"`、`"3d"`。
///
/// 手工解析而非正则：模式固定且简单，可避免静态 Regex 初始化的
/// panic 语义，并用 `checked_mul` 拦截超大数值溢出。
pub fn parse_duration(duration_str: &str) -> Result<u64, String> {
    let Some(unit) = duration_str.chars().last() else {
        return Err("Invalid duration format".to_string());
    };
    let unit_secs = match unit {
        's' => 1u64,   // 秒
        'm' => 60,     // 分钟
        'h' => 3600,   // 小时
        'd' => 86_400, // 天
        _ => return Err("Invalid duration format".to_string()),
    };

    let digits = &duration_str[..duration_str.len() - unit.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid duration format".to_string());
    }

    let value: u64 = digits
        .parse()
        .map_err(|_| "Invalid duration value".to_string())?;
    value
        .checked_mul(unit_secs)
        .ok_or_else(|| "Invalid duration value".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        JWT_SECRET_PLACEHOLDER, UNPRIVILEGED_PORT_MAX, UNPRIVILEGED_PORT_MIN, apply_jwt_secret,
        is_legacy_package_jwt_secret, is_valid_agent_port, is_valid_trap_port,
    };
    use uuid::Uuid;

    fn jwt_test_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "foims-jwt-{tag}-{}-{}.toml",
            std::process::id(),
            Uuid::new_v4()
        ))
    }

    fn write_jwt_config(path: &std::path::Path, secret: &str) {
        std::fs::write(
            path,
            format!("# 保留说明\n[jwt]\n# 密钥注释\nsecret = \"{secret}\"\n"),
        )
        .unwrap_or_else(|e| panic!("写入 JWT 测试配置失败: {e}"));
    }

    #[test]
    fn jwt占位符_生成并持久化且保留注释() {
        let path = jwt_test_path("generate");
        write_jwt_config(&path, JWT_SECRET_PLACEHOLDER);
        let path_str = path.to_string_lossy().to_string();
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();

        apply_jwt_secret(&mut secret, &path_str, None)
            .unwrap_or_else(|e| panic!("首次生成密钥失败: {e}"));
        assert_ne!(secret, JWT_SECRET_PLACEHOLDER);
        assert!(secret.len() >= 32);

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert!(content.contains("# 保留说明"));
        assert!(content.contains("# 密钥注释"));
        let persisted = content
            .parse::<toml_edit::DocumentMut>()
            .unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        let saved = persisted
            .get("jwt")
            .and_then(|jwt| jwt.get("secret"))
            .and_then(|item| item.as_str());
        assert_eq!(saved, Some(secret.as_str()));

        let mut reloaded = saved.unwrap_or_default().to_string();
        apply_jwt_secret(&mut reloaded, &path_str, None)
            .unwrap_or_else(|e| panic!("二次加载失败: {e}"));
        assert_eq!(reloaded, secret, "非占位符不得再次轮换");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt旧包共享格式_精确识别并轮换() {
        assert!(is_legacy_package_jwt_secret(&format!(
            "A1a!{}",
            "a".repeat(28)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1a!{}",
            "a".repeat(27)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1b!{}",
            "a".repeat(28)
        )));
        assert!(!is_legacy_package_jwt_secret(&format!(
            "A1a!{}!",
            "a".repeat(27)
        )));

        let path = jwt_test_path("legacy");
        let legacy = format!("A1a!{}", "B".repeat(28));
        write_jwt_config(&path, &legacy);
        let path_str = path.to_string_lossy().to_string();
        let mut secret = legacy.clone();
        apply_jwt_secret(&mut secret, &path_str, None)
            .unwrap_or_else(|e| panic!("旧包密钥轮换失败: {e}"));
        assert_ne!(secret, legacy);
        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert!(content.contains(&secret));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt自定义密钥与环境变量_不回写文件() {
        let path = jwt_test_path("env");
        write_jwt_config(&path, "custom-secret-that-is-long-enough-123456");
        let path_str = path.to_string_lossy().to_string();
        let original =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取原始配置失败: {e}"));
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();

        apply_jwt_secret(
            &mut secret,
            &path_str,
            Some("environment-secret-that-is-long-enough-123".to_string()),
        )
        .unwrap_or_else(|e| panic!("环境变量密钥应用失败: {e}"));
        assert_eq!(secret, "environment-secret-that-is-long-enough-123");
        let after = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert_eq!(after, original, "环境变量不得回写覆盖文件密钥");

        let mut custom = "custom-secret-that-is-long-enough-123456".to_string();
        apply_jwt_secret(&mut custom, &path_str, None)
            .unwrap_or_else(|e| panic!("自定义密钥不应报错: {e}"));
        assert_eq!(custom, "custom-secret-that-is-long-enough-123456");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jwt占位符_写入失败与环境变量占位符均拒绝() {
        let missing = jwt_test_path("missing");
        let mut secret = JWT_SECRET_PLACEHOLDER.to_string();
        let result = apply_jwt_secret(&mut secret, &missing.to_string_lossy(), None);
        assert!(result.is_err(), "无法持久化时不得仅在内存生成密钥");
        assert!(!missing.exists(), "失败不应创建残缺配置");

        let mut env_secret = "file-secret".to_string();
        let result = apply_jwt_secret(
            &mut env_secret,
            "/unused/config.toml",
            Some(JWT_SECRET_PLACEHOLDER.to_string()),
        );
        assert!(result.is_err(), "环境变量中的公开占位符必须拒绝");
    }

    #[test]
    fn 监听端口合法域_特权段仅放行trap标准端口() {
        // 非特权区间边界：>1024 且 <65535（1025-65534）
        assert!(!is_valid_trap_port(UNPRIVILEGED_PORT_MIN - 1));
        assert!(is_valid_trap_port(UNPRIVILEGED_PORT_MIN));
        assert!(is_valid_trap_port(UNPRIVILEGED_PORT_MAX));
        assert!(!is_valid_trap_port(UNPRIVILEGED_PORT_MAX + 1));
        // 特权段仅 162 放行，其余（含 0/1/80/161/443）拒绝
        assert!(is_valid_trap_port(162));
        assert!(!is_valid_trap_port(0));
        assert!(!is_valid_trap_port(161));
        assert!(!is_valid_trap_port(443));
    }

    #[test]
    fn agent端口合法域_仅非特权区间() {
        assert!(is_valid_agent_port(9100));
        assert!(
            !is_valid_agent_port(UNPRIVILEGED_PORT_MIN - 1),
            "特权端口无绑定能力"
        );
        assert!(is_valid_agent_port(UNPRIVILEGED_PORT_MIN));
        assert!(is_valid_agent_port(UNPRIVILEGED_PORT_MAX));
        assert!(!is_valid_agent_port(UNPRIVILEGED_PORT_MAX + 1));
        // trap 合法域是 agent 合法域的超集：162 对 agent 不合法
        assert!(!is_valid_agent_port(162));
    }
}
