//! 初始化功能配置（备份目录、启用开关与数据库连接信息写盘）。

use crate::types::DatabaseConfig;

/// 数据库备份目录（全仓唯一备份落点：初始化向导的 pg_dump 与定时备份任务共用）。
///
/// 由安装包 postinst 创建为 `foims:foims 0750`，并在 systemd 单元的
/// `ReadWritePaths` 中放行（`ProtectSystem=strict` 下 /usr 默认为只读）。
pub const BACKUP_DIR: &str = "/usr/share/foims/backups";

pub fn get_backup_dir() -> String {
    BACKUP_DIR.to_string()
}

/// 在阻塞线程中执行保留格式的 TOML 更新与原子写盘。
async fn update_value(
    config_path: String,
    section: &'static str,
    key: &'static str,
    value: toml_edit::Value,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tokio::task::spawn_blocking(move || {
        foims_common::config::update_toml_value(&config_path, section, key, value)
    })
    .await??;
    Ok(())
}

pub async fn update_config_enabled(
    config_path: &str,
    enabled: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let path = config_path.to_string();
    match update_value(
        path.clone(),
        "init",
        "enabled",
        toml_edit::Value::from(enabled),
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(write_error) => {
            // rename 已成功但父目录 fsync 失败时，write_atomic 仍会返回 Err。
            // 重新读盘确认目标值是否已提交，避免调用方把“已落盘的错误返回”
            // 当成普通写失败，进而删除刚创建的管理员。
            let check_path = path.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                let content = std::fs::read_to_string(check_path)?;
                let document = content.parse::<toml_edit::DocumentMut>()?;
                let value = document
                    .get("init")
                    .and_then(|item| item.get("enabled"))
                    .and_then(|item| item.as_bool());
                Ok::<Option<bool>, Box<dyn std::error::Error + Send + Sync>>(value)
            })
            .await;
            match persisted {
                Ok(Ok(Some(actual))) if actual == enabled => Ok(()),
                Ok(Ok(_)) | Ok(Err(_)) | Err(_) => Err(write_error),
            }
        }
    }
}

/// 将连接测试通过的数据库连接五要素写入配置文件 [database] 表。
///
/// 只更新 host/port/database/username/password；max_connections 等池参数
/// 与文件内其余键原样保留。失败参数不落盘：调用方仅在测试通过后调用。
pub async fn update_config_database(
    config_path: &str,
    db: &DatabaseConfig,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // 一次解析、连续更新五个键，避免每个字段各自读盘和 rename。
    let path = config_path.to_string();
    let db = db.clone();
    let db_for_verify = db.clone();
    let path_for_write = path.clone();
    match tokio::task::spawn_blocking(move || {
        let content = std::fs::read_to_string(&path_for_write)?;
        let mut document = content.parse::<toml_edit::DocumentMut>()?;
        let Some(table) = document
            .get_mut("database")
            .and_then(|item| item.as_table_like_mut())
        else {
            return Err(format!("配置文件缺少 [database] 表: {path_for_write}").into());
        };
        for (key, value) in [
            ("host", toml_edit::Value::from(db.host.as_str())),
            ("port", toml_edit::Value::from(i64::from(db.port))),
            ("database", toml_edit::Value::from(db.database.as_str())),
            ("username", toml_edit::Value::from(db.username.as_str())),
            ("password", toml_edit::Value::from(db.password.as_str())),
        ] {
            let Some(item) = table.get_mut(key) else {
                return Err(format!("配置文件 [database] 缺少 {key} 键: {path_for_write}").into());
            };
            let Some(old_value) = item.as_value_mut() else {
                return Err(
                    format!("配置文件 [database].{key} 不是标量值: {path_for_write}").into(),
                );
            };
            let decor = old_value.decor().clone();
            let mut new_value = value;
            *new_value.decor_mut() = decor;
            *old_value = new_value;
        }
        foims_common::write_atomic(&path_for_write, document.to_string().as_bytes())?;
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    })
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(write_error)) => {
            let path_for_verify = path.clone();
            let verified = tokio::task::spawn_blocking(move || {
                let content = std::fs::read_to_string(path_for_verify)?;
                let value = content.parse::<toml::Value>()?;
                let database = value
                    .get("database")
                    .and_then(|item| item.as_table())
                    .ok_or("缺少 database 表")?;
                let actual = (
                    database.get("host").and_then(|v| v.as_str()),
                    database.get("port").and_then(|v| v.as_integer()),
                    database.get("database").and_then(|v| v.as_str()),
                    database.get("username").and_then(|v| v.as_str()),
                    database.get("password").and_then(|v| v.as_str()),
                );
                Ok::<bool, Box<dyn std::error::Error + Send + Sync>>(
                    actual.0 == Some(db_for_verify.host.as_str())
                        && actual.1 == Some(i64::from(db_for_verify.port))
                        && actual.2 == Some(db_for_verify.database.as_str())
                        && actual.3 == Some(db_for_verify.username.as_str())
                        && actual.4 == Some(db_for_verify.password.as_str()),
                )
            })
            .await;
            match verified {
                Ok(Ok(true)) => Ok(()),
                _ => Err(write_error),
            }
        }
        Err(join_error) => Err(Box::new(join_error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 创建进程唯一的临时目录，返回其路径（测试结束后由调用方清理）
    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "foims_init_config_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("创建临时目录失败: {e}"));
        dir
    }

    #[test]
    fn get_backup_dir_统一为安装包约定路径() {
        // 备份目录是固定路径（不随 HOME 变化）：安装包 postinst 在此建目录并
        // 由 systemd 单元 ReadWritePaths 放行，运行期不改写
        assert_eq!(get_backup_dir(), "/usr/share/foims/backups");
    }

    /// 更新 enabled 开关并保留同表其他键
    #[tokio::test]
    async fn update_config_enabled_修改开关并保留其他键() {
        let dir = temp_dir();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[init]\nenabled = false\nname = \"foims\"\n")
            .unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));

        let path_str = path.to_string_lossy().to_string();
        update_config_enabled(&path_str, true)
            .await
            .unwrap_or_else(|e| panic!("更新配置失败: {e}"));

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        let value: toml::Value = toml::from_str(&content).unwrap_or_else(|e| {
            panic!("解析更新后的配置失败: {e}");
        });
        let init = value
            .get("init")
            .unwrap_or_else(|| panic!("应保留 init 表"));
        assert_eq!(
            init.get("enabled").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            init.get("name").and_then(toml::Value::as_str),
            Some("foims")
        );

        // 再切回 false 验证双向生效
        update_config_enabled(&path_str, false)
            .await
            .unwrap_or_else(|e| panic!("更新配置失败: {e}"));
        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        let value: toml::Value =
            toml::from_str(&content).unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        let init = value
            .get("init")
            .unwrap_or_else(|| panic!("应保留 init 表"));
        assert_eq!(
            init.get("enabled").and_then(toml::Value::as_bool),
            Some(false)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缺少 init 表时必须失败，不能让调用方误以为安全开关已关闭
    #[tokio::test]
    async fn update_config_enabled_缺少init表时报错且不新增() {
        let dir = temp_dir();
        let path = dir.join("no_init.toml");
        std::fs::write(&path, "[server]\nport = 8080\n")
            .unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));

        let path_str = path.to_string_lossy().to_string();
        let result = update_config_enabled(&path_str, false).await;
        assert!(result.is_err(), "缺少 init 表必须拒绝写入成功");

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        let value: toml::Value =
            toml::from_str(&content).unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        assert!(value.get("init").is_none(), "不应凭空新增 init 表");
        assert_eq!(
            value
                .get("server")
                .and_then(|s| s.get("port"))
                .and_then(toml::Value::as_integer),
            Some(8080)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 构造带池参数的最小 [database] 配置
    fn sample_db_config() -> DatabaseConfig {
        DatabaseConfig {
            host: "192.168.1.10".to_string(),
            port: 5433,
            database: "foims_prod".to_string(),
            username: "foims".to_string(),
            password: "p@ss:w0rd".to_string(),
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            query_timeout_secs: 30,
            health_check_interval_secs: 30,
        }
    }

    /// 写入连接五要素并保留池参数与其余配置键
    #[tokio::test]
    async fn update_config_database_更新连接要素并保留池参数() {
        let dir = temp_dir();
        let path = dir.join("db_config.toml");
        std::fs::write(
            &path,
            "[database]\nhost = \"localhost\"\nport = 5432\ndatabase = \"foims\"\nusername = \"username\"\npassword = \"password\"\nmax_connections = 20\nmin_connections = 5\n\n[init]\nenabled = true\n",
        )
        .unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));

        let path_str = path.to_string_lossy().to_string();
        update_config_database(&path_str, &sample_db_config())
            .await
            .unwrap_or_else(|e| panic!("更新数据库配置失败: {e}"));

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        let value: toml::Value =
            toml::from_str(&content).unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        let db = value
            .get("database")
            .unwrap_or_else(|| panic!("应保留 database 表"));
        // 连接五要素更新为传入值
        assert_eq!(
            db.get("host").and_then(toml::Value::as_str),
            Some("192.168.1.10")
        );
        assert_eq!(db.get("port").and_then(toml::Value::as_integer), Some(5433));
        assert_eq!(
            db.get("database").and_then(toml::Value::as_str),
            Some("foims_prod")
        );
        assert_eq!(
            db.get("username").and_then(toml::Value::as_str),
            Some("foims")
        );
        assert_eq!(
            db.get("password").and_then(toml::Value::as_str),
            Some("p@ss:w0rd")
        );
        // 池参数保留文件原值，不被默认值覆盖
        assert_eq!(
            db.get("max_connections").and_then(toml::Value::as_integer),
            Some(20)
        );
        // 其余配置键不受影响
        assert_eq!(
            value
                .get("init")
                .and_then(|i| i.get("enabled"))
                .and_then(toml::Value::as_bool),
            Some(true)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 数据库更新保留注释，并正确转义引号、反斜杠与换行以外的控制字符
    #[tokio::test]
    async fn update_config_database_保留注释且安全编码特殊字符() {
        let dir = temp_dir();
        let path = dir.join("commented.toml");
        let original = "# 运维说明：不要删除此行\n[database]\n# 数据库地址\nhost = \"localhost\"\nport = 5432\ndatabase = \"foims\"\nusername = \"foims\"\npassword = \"old\"\nmax_connections = 20\n\n[init]\nenabled = true # 行尾说明\n";
        std::fs::write(&path, original).unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))
                .unwrap_or_else(|e| panic!("设置配置权限失败: {e}"));
        }

        let mut db = sample_db_config();
        db.password = "p@ss\"w\\0rd!#$%".to_string();
        let path_str = path.to_string_lossy().to_string();
        update_config_database(&path_str, &db)
            .await
            .unwrap_or_else(|e| panic!("更新数据库配置失败: {e}"));

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        assert!(content.contains("# 运维说明：不要删除此行"));
        assert!(content.contains("# 数据库地址"));
        assert!(content.contains("enabled = true # 行尾说明"));
        assert!(content.contains("max_connections = 20"));
        let value: toml::Value = toml::from_str(&content)
            .unwrap_or_else(|e| panic!("特殊字符密码应形成合法 TOML，解析失败: {e}\n{content}"));
        assert_eq!(
            value
                .get("database")
                .and_then(|table| table.get("password"))
                .and_then(toml::Value::as_str),
            Some(db.password.as_str())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .unwrap_or_else(|e| panic!("读取权限失败: {e}"))
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o640, "原子替换应保留原配置的 0640");
        }
        let temp_count = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("读取临时目录失败: {e}"))
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .count();
        assert_eq!(temp_count, 0, "成功后不得残留含口令的临时文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缺少 [database] 表时报错而非凭空新增
    #[tokio::test]
    async fn update_config_database_缺少database表时报错() {
        let dir = temp_dir();
        let path = dir.join("no_db.toml");
        std::fs::write(&path, "[init]\nenabled = true\n")
            .unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));

        let path_str = path.to_string_lossy().to_string();
        let result = update_config_database(&path_str, &sample_db_config()).await;
        assert!(result.is_err(), "缺少 [database] 表应报错");

        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
        let value: toml::Value =
            toml::from_str(&content).unwrap_or_else(|e| panic!("解析配置失败: {e}"));
        assert!(value.get("database").is_none(), "不应凭空新增 database 表");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
