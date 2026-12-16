//! PostgreSQL 口令文件（pgpass）临时文件管理。
//!
//! `psql`/`pg_dump` 等客户端工具不接收命令行口令（会泄漏进进程列表），
//! 标准做法是经 `PGPASSFILE` 环境变量传递口令文件。本模块提供创建
//! 0600 权限 pgpass 临时文件、`Drop` 时自动清理的 [`PgPassFile`]，
//! 供 `foims-init` 与 `foims-data-management` 等调用外部 pg 工具的 crate 复用
//! （原先两处各持一份几乎相同的副本，违反"跨 crate 共享类型放
//! foims-common"规范）。
//!
//! 错误统一返回 [`AppMessage`]（携带 i18n key），由调用方映射为各自的
//! 错误类型（如 `DataError::Internal` / `InitError::Internal`）。

use std::path::PathBuf;

use rand::RngExt;

use crate::msg;
use crate::{AppMessage, config::DatabaseConfig};

/// 随机后缀长度（字节，十六进制编码后翻倍），避免并发创建同名文件
const RANDOM_SUFFIX_BYTES: usize = 8;

/// 按 PostgreSQL pgpass 规则转义字段：反斜杠与冒号均需前置反斜杠。
/// 主机、库名、用户名和密码中的特殊字符使用同一规则。
fn escape_field(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | ':') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// 仅保留字母数字，其余字符替换为 `_`（用作文件名可读性前缀）
fn sanitize_component(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

/// 生成临时文件随机后缀（项目未把 uuid 列为 foims-common 依赖，用随机字节替代）
fn random_suffix() -> String {
    let mut bytes = [0u8; RANDOM_SUFFIX_BYTES];
    rand::rng().fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// 0600 权限的临时 pgpass 文件，`Drop` 时自动删除。
///
/// 以 `create_new` 原子创建：避免「先写后 chmod」窗口期内其他本地用户
/// 读取到明文口令（security-review I-6）。
pub struct PgPassFile {
    path: PathBuf,
}

impl PgPassFile {
    /// 创建 pgpass 临时文件，内容为 `host:port:database:username:password` 行。
    pub fn create(
        host: &str,
        port: u16,
        database: &str,
        username: &str,
        password: &str,
    ) -> Result<Self, AppMessage> {
        // pgpass 是逐行格式，CR/LF 会增加字段或伪造新行；除初始化入口的
        // 显式校验外，这里对所有调用路径再做一次统一防线。
        for (field, value) in [
            ("host", host),
            ("database", database),
            ("username", username),
            ("password", password),
        ] {
            if value.contains(['\r', '\n']) {
                return Err(msg("server.common.invalid_param")
                    .with("param", format!("database.{field} (CR/LF forbidden)")));
            }
        }
        let host = crate::db::normalize_postgres_host(host);
        let pgpass_path = std::env::temp_dir().join(format!(
            ".pgpass_foims_{}_{}_{}_{}",
            sanitize_component(username),
            sanitize_component(database),
            std::process::id(),
            random_suffix()
        ));
        let pgpass_content = format!(
            "{}:{}:{}:{}:{}\n",
            escape_field(host),
            port,
            escape_field(database),
            escape_field(username),
            escape_field(password)
        );
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&pgpass_path)
            .map_err(|e| msg("server.common.pgpass_write_failed").with("error", e))?;
        Self::write_content(pgpass_path, file, pgpass_content.as_bytes())
    }

    /// 打开成功后立即由 [`PgPassFile`] 接管路径；写入失败时先关闭句柄，
    /// 再由 Drop 删除可能已包含部分口令的文件。
    fn write_content(
        path: PathBuf,
        mut writer: impl std::io::Write,
        content: &[u8],
    ) -> Result<Self, AppMessage> {
        let pgpass = Self { path };
        let write_result = writer.write_all(content);
        drop(writer);
        write_result.map_err(|e| msg("server.common.pgpass_write_failed").with("error", e))?;
        Ok(pgpass)
    }

    /// 以共享配置中的数据库连接信息创建 pgpass 临时文件。
    pub fn create_for_database(config: &DatabaseConfig) -> Result<Self, AppMessage> {
        Self::create(
            &config.host,
            config.port,
            &config.database,
            &config.username,
            &config.password,
        )
    }

    /// pgpass 文件路径（用于设置 `PGPASSFILE` 环境变量）。
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for PgPassFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            // 删除失败会留下含数据库口令的临时文件，必须记录路径供运维清理；
            // Drop 无法向调用方传播错误，且不能panic影响原有业务返回。
            crate::log_warn!(
                "log.db.pgpass_remove_failed",
                path = self.path.display(),
                error = error
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_component_仅保留字母数字() {
        assert_eq!(sanitize_component("abcXYZ09"), "abcXYZ09");
        assert_eq!(sanitize_component("a-b/c.d"), "a_b_c_d");
        assert_eq!(sanitize_component(""), "");
    }

    #[test]
    fn random_suffix_为十六进制且长度固定() {
        let suffix = random_suffix();
        assert_eq!(suffix.len(), RANDOM_SUFFIX_BYTES * 2);
        assert!(suffix.bytes().all(|b| b.is_ascii_hexdigit()));
        // 随机性抽查：两次生成不一致
        assert_ne!(suffix, random_suffix());
    }

    #[test]
    fn pgpass字段_反斜杠和冒号按规则转义() {
        assert_eq!(escape_field(r"a:\b"), r"a\:\\b");
        assert_eq!(escape_field("普通字段"), "普通字段");

        let pgpass = PgPassFile::create("db:host", 5432, r"db\name", "user:name", r"p:a\ss")
            .unwrap_or_else(|e| panic!("创建含特殊字符的 pgpass 失败: {e}"));
        let content = std::fs::read_to_string(pgpass.path())
            .unwrap_or_else(|e| panic!("读取 pgpass 失败: {e}"));
        assert_eq!(
            content,
            "db\\:host:5432:db\\\\name:user\\:name:p\\:a\\\\ss\n"
        );
    }

    #[test]
    fn pgpass文件_写入内容与权限并在drop时清理() {
        // 用户名带进程号保证并发测试下前缀可读性
        let username = format!("u{}", std::process::id());
        let pgpass = PgPassFile::create("dbhost", 5432, "foims", &username, r"p@ss:w0\d")
            .unwrap_or_else(|e| panic!("创建 pgpass 失败: {e}"));

        let path = pgpass.path().to_path_buf();
        assert!(path.exists(), "pgpass 文件应已写入");

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 pgpass 失败: {e}"));
        assert_eq!(
            content,
            format!("dbhost:5432:foims:{username}:p@ss\\:w0\\\\d\n")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .unwrap_or_else(|e| panic!("读取元数据失败: {e}"))
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "pgpass 应为仅属主可读写");
        }

        drop(pgpass);
        assert!(!path.exists(), "drop 后应自动删除 pgpass 文件");
    }

    #[test]
    fn pgpass主机_去除ipv6url方括号() {
        let pgpass = PgPassFile::create("[::1]", 5432, "foims", "user", "pw")
            .unwrap_or_else(|e| panic!("创建 IPv6 pgpass 失败: {e}"));
        let content = std::fs::read_to_string(pgpass.path())
            .unwrap_or_else(|e| panic!("读取 pgpass 失败: {e}"));
        assert_eq!(content, "\\:\\:1:5432:foims:user:pw\n");
    }

    struct FailingWriter;

    impl std::io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "injected write failure",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn pgpass写入失败时删除已创建文件() {
        let path = std::env::temp_dir().join(format!(
            "foims-pgpass-write-failure-{}.tmp",
            random_suffix()
        ));
        std::fs::write(&path, b"partial")
            .unwrap_or_else(|error| panic!("准备 pgpass 测试文件失败: {error}"));
        let result = PgPassFile::write_content(path.clone(), FailingWriter, b"secret");
        assert!(result.is_err(), "写入失败必须向上返回");
        assert!(!path.exists(), "写入失败后不得遗留含口令的临时文件");
    }

    #[test]
    fn pgpass字段_拒绝回车换行() {
        for password in ["first\nsecond", "first\rsecond", "first\r\nsecond"] {
            let error = PgPassFile::create("dbhost", 5432, "foims", "user", password)
                .err()
                .unwrap_or_else(|| panic!("含 CR/LF 的口令必须拒绝"));
            assert_eq!(error.key(), "server.common.invalid_param");
            assert!(
                error
                    .params()
                    .iter()
                    .all(|(_, value)| !value.contains("first"))
            );
        }
    }

    #[test]
    fn pgpass文件_按database_config创建() {
        let config = DatabaseConfig {
            host: "h1".to_string(),
            port: 5433,
            database: "db1".to_string(),
            username: "user1".to_string(),
            password: "pw1".to_string(),
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            query_timeout_secs: 30,
            health_check_interval_secs: 30,
        };
        let pgpass = PgPassFile::create_for_database(&config)
            .unwrap_or_else(|e| panic!("按配置创建 pgpass 失败: {e}"));
        let content = std::fs::read_to_string(pgpass.path())
            .unwrap_or_else(|e| panic!("读取 pgpass 失败: {e}"));
        assert_eq!(content, "h1:5433:db1:user1:pw1\n");
    }
}
