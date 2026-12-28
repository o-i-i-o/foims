//! 配置写入、保留格式、权限与回读测试。
use super::*;
use crate::context::InitMode;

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
    update_config_enabled(&path_str, InitMode::Enabled)
        .await
        .unwrap_or_else(|e| panic!("更新配置失败: {e}"));

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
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
    update_config_enabled(&path_str, InitMode::Disabled)
        .await
        .unwrap_or_else(|e| panic!("更新配置失败: {e}"));
    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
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
    let result = update_config_enabled(&path_str, InitMode::Disabled).await;
    match result {
        Err(ConfigUpdateError::Update(detail)) => {
            assert!(detail.contains("缺少 [init] 表"), "错误详情: {detail}");
        }
        other => panic!("应返回 common 助手的缺表错误，实际 {other:?}"),
    }

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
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

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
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

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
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
    match result {
        Err(ConfigUpdateError::MissingDatabaseTable { path: error_path }) => {
            assert_eq!(error_path, path_str);
        }
        other => panic!("应返回缺少 database 表错误，实际 {other:?}"),
    }

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
    let value: toml::Value =
        toml::from_str(&content).unwrap_or_else(|e| panic!("解析配置失败: {e}"));
    assert!(value.get("database").is_none(), "不应凭空新增 database 表");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 缺少连接键时必须指出具体键名，且在逐字段更新阶段中止、不写盘
#[tokio::test]
async fn update_config_database_缺少host键时返回结构化键错误() {
    let dir = temp_dir();
    let path = dir.join("missing_key.toml");
    let original = "[database]\nport = 5432\ndatabase = \"foims\"\nusername = \"foims\"\npassword = \"password\"\n";
    std::fs::write(&path, original).unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));

    let path_str = path.to_string_lossy().to_string();
    let result = update_config_database(&path_str, &sample_db_config()).await;
    match result {
        Err(ConfigUpdateError::MissingDatabaseKey {
            path: error_path,
            key,
        }) => {
            assert_eq!(error_path, path_str);
            assert_eq!(key, "host");
        }
        other => panic!("应返回缺少 host 键错误，实际 {other:?}"),
    }

    let content = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取配置失败: {e}"));
    assert_eq!(content, original, "缺键时不得写入部分更新");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 损坏的 TOML 与读取失败分别保留解析、IO 分类
#[tokio::test]
async fn update_config_database_解析与读取错误保留具体类型() {
    let dir = temp_dir();
    let path = dir.join("broken.toml");
    std::fs::write(&path, "[database\nhost = \"localhost\"\n")
        .unwrap_or_else(|e| panic!("写入测试配置失败: {e}"));
    let path_str = path.to_string_lossy().to_string();
    let result = update_config_database(&path_str, &sample_db_config()).await;
    assert!(
        matches!(result, Err(ConfigUpdateError::DocumentParse(_))),
        "损坏 TOML 应返回 DocumentParse，实际 {result:?}"
    );

    let missing_path = dir.join("missing.toml").to_string_lossy().to_string();
    let result = update_config_database(&missing_path, &sample_db_config()).await;
    match result {
        Err(ConfigUpdateError::Io(error)) => {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("不存在的文件应返回 Io(NotFound)，实际 {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
