//! 数据库底层操作（创建/删除/备份/恢复）。

use foims_common::{AppMessage, msg};
use sqlx::PgPool;

use crate::config::get_backup_dir;
use crate::types::DatabaseConfig;
use crate::utils::{PgPassFile, build_pg_url};

/// 校验标识符（数据库名）：非空且仅允许字母、数字和下划线。
pub fn validate_identifier(name: &str) -> Result<(), AppMessage> {
    if name.is_empty() {
        return Err(msg("server.init.db.identifier_empty").with("name", name));
    }
    if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err(msg("server.init.db.identifier_invalid").with("name", name));
    }
    Ok(())
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// 数据库连接失败分类：面向用户的处置指引不同，配置页据此反馈。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectFailureKind {
    /// 服务器不可达：地址、端口或防火墙问题
    Unreachable,
    /// 认证被拒：用户不存在或密码错误
    AuthRejected,
    /// 目标数据库不存在或无权访问
    DatabaseMissing,
    /// 其他未归类错误
    Other,
}

impl ConnectFailureKind {
    /// 回传前端的消息 key（错误详情只入日志，I-7）
    #[must_use]
    pub fn message_key(self) -> &'static str {
        match self {
            ConnectFailureKind::Unreachable => "server.init.db.test.unreachable",
            ConnectFailureKind::AuthRejected => "server.init.db.test.auth_failed",
            ConnectFailureKind::DatabaseMissing => "server.init.db.test.database_missing",
            ConnectFailureKind::Other => "server.init.db.test.failed",
        }
    }
}

/// 按错误文本归类连接失败（PostgreSQL 标准错误消息为英文，
/// 以小写匹配保证大小写不敏感）。
///
/// 单独抽出文本分类便于用标准错误消息样本做单测：
/// sqlx 的 Database 错误变体无法在测试中直接构造。
fn classify_connect_text(text: &str) -> ConnectFailureKind {
    let text = text.to_ascii_lowercase();
    // "does not exist" 类：先区分角色（认证类）与数据库（库缺失类）
    if text.contains("does not exist") {
        if text.contains("database") {
            return ConnectFailureKind::DatabaseMissing;
        }
        if text.contains("role") {
            return ConnectFailureKind::AuthRejected;
        }
    }
    // 认证类：密码错误 / SCRAM 握手失败 / pg_hba 拒绝
    if text.contains("authentication") || text.contains("password") || text.contains("pg_hba") {
        return ConnectFailureKind::AuthRejected;
    }
    // 不可达类：连接拒绝 / 超时 / DNS 解析失败 / 网络不可达 / 连接被重置
    if text.contains("refused")
        || text.contains("timeout")
        || text.contains("timed out")
        || text.contains("lookup")
        || text.contains("unreachable")
        || text.contains("reset")
        || text.contains("broken pipe")
    {
        return ConnectFailureKind::Unreachable;
    }
    ConnectFailureKind::Other
}

/// 归类 sqlx 连接错误（连接串含凭据，调用方只可把分类结果回传客户端）
#[must_use]
pub fn classify_pg_connect_error(error: &sqlx::Error) -> ConnectFailureKind {
    classify_connect_text(&error.to_string())
}

/// CREATE DATABASE 失败分类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateDbFailureKind {
    /// 当前用户无 CREATEDB 权限
    NoPrivilege,
    /// 目标库已被并发创建（查询时不存在、创建时已存在）
    AlreadyExists,
    Other,
}

impl CreateDbFailureKind {
    /// 回传前端的消息 key（建库入口已移交部署脚本，key 不再挂在
    /// provision 命名空间下）
    #[must_use]
    pub fn message_key(self) -> &'static str {
        match self {
            CreateDbFailureKind::NoPrivilege => "server.init.db.test.no_privilege",
            CreateDbFailureKind::AlreadyExists => "server.init.db.create_exists",
            CreateDbFailureKind::Other => "server.init.db.create_failed",
        }
    }
}

#[must_use]
pub fn classify_create_db_error(error: &sqlx::Error) -> CreateDbFailureKind {
    let text = error.to_string().to_ascii_lowercase();
    if text.contains("permission denied") || text.contains("not permitted") {
        return CreateDbFailureKind::NoPrivilege;
    }
    if text.contains("already exists") {
        return CreateDbFailureKind::AlreadyExists;
    }
    CreateDbFailureKind::Other
}

/// 撤销数据库上默认授予 PUBLIC 的全部权限（CONNECT/TEMPORARY）。
///
/// PostgreSQL 建库时默认把 CONNECT 授予 PUBLIC，任意角色都能连接（登录）
/// 新建库；撤销后仅所有者（页面输入的账号）可连接，消除「任意用户名都能
/// 登录」的暴露面。所有者的隐式完整权限不受影响，pg_dump/psql/主应用等
/// 以配置账号执行的流程均不受影响。
pub async fn restrict_public_grants(pool: &PgPool, database: &str) -> Result<(), sqlx::Error> {
    // 库名为已校验标识符，quote_ident 加固后经 QueryBuilder push 拼接
    //（REVOKE 语句不支持参数绑定）
    sqlx::QueryBuilder::<sqlx::Postgres>::new("REVOKE ALL ON DATABASE ")
        .push(quote_ident(database))
        .push(" FROM PUBLIC")
        .build()
        .execute(pool)
        .await
        .map(|_| ())
}

pub async fn backup_database(config: &DatabaseConfig) -> Result<String, AppMessage> {
    let backup_dir = get_backup_dir();
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .map_err(|e| msg("server.init.db.backup_dir_create_failed").with("error", e))?;

    // 备份内容为全库导出（含口令哈希等敏感数据）：目录仅属主可进入，
    // 文件仅属主可读写（unix），防止本机其他用户读取备份
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&backup_dir, std::fs::Permissions::from_mode(0o700))
            .await
            .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    }

    // 时间戳精度到毫秒：同一秒内的并发备份（初始化向导与手动触发
    // 重叠）不再共用同名文件；同名冲突再按 _1.._99 递增重试
    let timestamp = chrono::Local::now().format("%Y%m%d_%H%M%S%3f").to_string();

    let config = config.clone();
    let backup_file = tokio::task::spawn_blocking(move || {
        create_and_dump_database(&backup_dir, &timestamp, &config)
    })
    .await
    .map_err(|e| msg("server.init.db.pg_dump_task_failed").with("error", e))??;

    foims_common::log_info!("log.init.db.backup_created", path = backup_file);
    Ok(backup_file)
}

/// 创建 0600 备份文件并直接写入 pg_dump stdout；失败、超时或空文件均清理。
fn create_and_dump_database(
    backup_dir: &str,
    timestamp: &str,
    config: &DatabaseConfig,
) -> Result<String, AppMessage> {
    let (backup_file, stdout) = create_backup_file(backup_dir, timestamp)?;
    let pgpass = PgPassFile::create(
        &config.host,
        config.port,
        &config.database,
        &config.username,
        &config.password,
    )?;
    let mut child = std::process::Command::new("pg_dump")
        .arg("-h")
        .arg(foims_common::db::normalize_postgres_host(&config.host))
        .arg("-p")
        .arg(config.port.to_string())
        .arg("-U")
        .arg(&config.username)
        .arg("-d")
        .arg(&config.database)
        .arg("--no-owner")
        .arg("--no-acl")
        .arg("--clean")
        .arg("--if-exists")
        .env("PGPASSFILE", pgpass.path())
        .stdout(stdout)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| msg("server.init.db.pg_dump_exec_failed").with("error", e))?;

    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(backup_failure(&backup_file, "stderr pipe unavailable"));
    };
    let stderr_reader = std::thread::Builder::new()
        .name("init-pg-dump-stderr".to_string())
        .spawn(move || read_bounded_stderr(stderr))
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30 * 60);
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?
        {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_reader.join();
            return Err(backup_failure(&backup_file, "pg_dump timed out"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let stderr = stderr_reader
        .join()
        .map_err(|_| msg("server.init.db.backup_failed").with("error", "stderr reader panicked"))?
        .map_err(|error| msg("server.init.db.backup_failed").with("error", error))?;

    if !status.success() {
        let error = String::from_utf8_lossy(&stderr).into_owned();
        return Err(backup_failure(&backup_file, error));
    }
    let metadata = std::fs::metadata(&backup_file)
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    if metadata.len() == 0 {
        return Err(backup_failure(&backup_file, "pg_dump produced no output"));
    }
    Ok(backup_file)
}

/// 构造备份失败结果并删除半成品；清理异常只追加到原有错误详情，
/// 不覆盖 pg_dump 的失败原因或改变返回的消息 key。调用方经 InitError
/// 记录完整诊断，因此这里不再重复输出清理警告。
fn backup_failure(backup_file: &str, error: impl std::fmt::Display) -> AppMessage {
    let error = error.to_string();
    let error = match std::fs::remove_file(backup_file) {
        Ok(()) => error,
        Err(cleanup_error) if cleanup_error.kind() == std::io::ErrorKind::NotFound => error,
        Err(cleanup_error) => {
            format!("{error}; failed to remove incomplete backup {backup_file}: {cleanup_error}")
        }
    };
    msg("server.init.db.backup_failed").with("error", error)
}

/// 独占创建备份文件，同一毫秒冲突按 _1.._99 重试。
#[cfg(unix)]
fn create_backup_file(
    backup_dir: &str,
    timestamp: &str,
) -> Result<(String, std::fs::File), AppMessage> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut last_conflict = None;
    for seq in 0..=99u32 {
        let suffix = if seq == 0 {
            String::new()
        } else {
            format!("_{seq}")
        };
        let candidate = format!("{backup_dir}/foims_backup_{timestamp}{suffix}.sql");
        match std::fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_conflict = Some(error);
            }
            Err(error) => {
                return Err(msg("server.init.db.backup_failed").with("error", error));
            }
        }
    }
    Err(msg("server.init.db.backup_failed")
        .with("error", "backup filename conflict exceeded retry limit")
        .with(
            "detail",
            last_conflict.map(|e| e.to_string()).unwrap_or_default(),
        ))
}

#[cfg(not(unix))]
fn create_backup_file(
    backup_dir: &str,
    timestamp: &str,
) -> Result<(String, std::fs::File), AppMessage> {
    let candidate = format!("{backup_dir}/foims_backup_{timestamp}.sql");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&candidate)
        .map_err(|e| msg("server.init.db.backup_failed").with("error", e))?;
    Ok((candidate, file))
}

/// 持续排空 stderr，最多保留 64 KiB 用于错误诊断。
fn read_bounded_stderr<R: std::io::Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut retained = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(retained);
        }
        let remaining = 64 * 1024usize - retained.len().min(64 * 1024);
        retained.extend_from_slice(&buffer[..count.min(remaining)]);
    }
}

pub async fn drop_database(config: &DatabaseConfig) -> Result<(), AppMessage> {
    validate_identifier(&config.database)?;

    let postgres_pool = PgPool::connect(&build_pg_url(config, "postgres"))
        .await
        .map_err(|e| msg("server.init.db.pgsql_connect_failed").with("error", e))?;

    let terminate_query = r"SELECT pg_terminate_backend(pg_stat_activity.pid)
           FROM pg_stat_activity
           WHERE pg_stat_activity.datname = $1
           AND pid <> pg_backend_pid()";

    sqlx::query(terminate_query)
        .bind(&config.database)
        .execute(&postgres_pool)
        .await
        .map_err(|e| msg("server.init.db.terminate_failed").with("error", e))?;

    foims_common::log_info!("log.init.db.connections_terminated", name = config.database);

    // WITH (FORCE)（PG13+）：DROP 时自动断开目标库残留连接，
    // 避免先 terminate 后新连接又挤入导致删库被阻塞。
    // 库名为已校验标识符，quote_ident 加固后经 QueryBuilder push 拼接
    sqlx::QueryBuilder::<sqlx::Postgres>::new("DROP DATABASE IF EXISTS ")
        .push(quote_ident(&config.database))
        .push(" WITH (FORCE)")
        .build()
        .execute(&postgres_pool)
        .await
        .map_err(|e| msg("server.init.db.drop_failed").with("error", e))?;

    postgres_pool.close().await;
    foims_common::log_info!("log.init.db.dropped", name = config.database);
    Ok(())
}

/// 创建目标数据库（不触碰实例上的其他数据库）。
///
/// - 已存在时幂等跳过；
/// - 连接 postgres 系统库失败按 [`classify_pg_connect_error`] 分类，
///   CREATE DATABASE 失败按 [`classify_create_db_error`] 分类，
///   配置页据此给出精确反馈。
pub async fn create_database(config: &DatabaseConfig) -> Result<(), AppMessage> {
    validate_identifier(&config.database)?;

    let postgres_pool = PgPool::connect(&build_pg_url(config, "postgres"))
        .await
        .map_err(|e| {
            let kind = classify_pg_connect_error(&e);
            msg(kind.message_key()).with("error", e)
        })?;

    let db_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(&config.database)
            .fetch_one(&postgres_pool)
            .await
            .map_err(|e| msg("server.init.db.check_failed").with("error", e))?;

    if db_exists {
        foims_common::log_info!("log.init.db.exists_skip_create", name = config.database);
        // 已存在的库同样尽力收紧 PUBLIC 授权（幂等）：当前账号为所有者时
        // 生效；非所有者时必然失败，仅记录日志不改变「幂等跳过」语义，
        // 后续连接测试的权限校验会拒绝无操作权限的账号
        if let Err(e) = restrict_public_grants(&postgres_pool, &config.database).await {
            foims_common::log_warn!("log.init.db.revoke_public_failed", error = e);
        }
        postgres_pool.close().await;
        return Ok(());
    }

    // 库名为已校验标识符，quote_ident 加固后经 QueryBuilder push 拼接
    sqlx::QueryBuilder::<sqlx::Postgres>::new("CREATE DATABASE ")
        .push(quote_ident(&config.database))
        .push(" CONNECTION LIMIT = -1")
        .build()
        .execute(&postgres_pool)
        .await
        .map_err(|e| {
            // AlreadyExists 是「查询时不存在、创建时被并发创建」的竞态：
            // 幂等语义下与 AlreadyExists 等价
            let kind = classify_create_db_error(&e);
            if kind == CreateDbFailureKind::AlreadyExists {
                foims_common::log_warn!("log.init.db.create_race_exists", error = e);
            }
            msg(kind.message_key()).with("error", e)
        })?;

    // 新建库收紧 PUBLIC 授权按致命错误处理：刚建库的所有者执行 REVOKE
    // 失败意味着实例状态异常，让配置页尽快反馈而非留下可被任意角色
    // 连接的库继续初始化
    restrict_public_grants(&postgres_pool, &config.database)
        .await
        .map_err(|e| msg("server.init.db.revoke_public_failed").with("error", e))?;

    postgres_pool.close().await;
    foims_common::log_info!("log.init.db.created", name = config.database);
    Ok(())
}

/// 按 FOIMS 结构清单规划 public 清理；任何未知关系都会中止，且不返回
/// 可执行的 DROP 列表，保证调用方在预检阶段不会删掉部分表。
fn plan_foims_cleanup(
    relations: &[(String, String)],
    known_tables: &[&str],
    known_views: &[&str],
) -> Result<(Vec<String>, Vec<String>), String> {
    let tables = known_tables
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let views = known_views
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut unknown = Vec::new();
    let mut tables_to_drop = Vec::new();
    let mut views_to_drop = Vec::new();

    for (name, kind) in relations {
        match kind.as_str() {
            "r" | "p" if tables.contains(name.as_str()) => tables_to_drop.push(name.clone()),
            "v" if views.contains(name.as_str()) => views_to_drop.push(name.clone()),
            _ => unknown.push(format!("{name}({kind})")),
        }
    }

    if unknown.is_empty() {
        Ok((tables_to_drop, views_to_drop))
    } else {
        Err(format!(
            "检测到 public 中不在 FOIMS 结构清单内的表、视图或外部关系：{}；未执行任何 DROP，请先备份并人工确认",
            unknown.join(", ")
        ))
    }
}

pub async fn drop_all_tables(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    // 整段在同一连接上顺序执行：SET session_replication_role 是会话级设置，
    // 若每条语句各自从池中取连接，DROP 可能落在未 SET 的连接上因 FK 失败，
    // 恢复 'origin' 也可能落在别的连接，使池内残留 replica 模式连接、
    // 触发器/FK 对该连接静默失效（security-review D-1）
    let mut conn = pool.acquire().await?;

    // 清库接口的历史契约是清空 FOIMS 的 public 表，而不是删除同库其他应用
    // 或扩展（如 cron.job）的 schema/成员表。发现其他用户 schema 中的关系时
    // 明确失败：整库重建路径会先做全 schema 备份，再 DROP DATABASE，可安全
    // 处理这种布局；不能在此处报告“已清空”却遗漏它们，更不能误删其他应用。
    let non_public_relations: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname NOT IN ('pg_catalog', 'information_schema', 'public')
          AND n.nspname NOT LIKE 'pg_toast%'
          AND n.nspname NOT LIKE 'pg_temp_%'
          AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
        "#,
    )
    .fetch_one(&mut *conn)
    .await?;
    if non_public_relations > 0 {
        return Err(sqlx::Error::Protocol(
            "检测到 public 之外的用户 schema 对象；清表接口仅处理 FOIMS public 表，请先备份并使用整库重建"
                .to_string(),
        ));
    }

    let relations: Vec<(String, String)> = sqlx::query_as(
        r#"
        SELECT c.relname, c.relkind::text
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'public'
          AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
        ORDER BY c.relname
        "#,
    )
    .fetch_all(&mut *conn)
    .await?;
    // 直接复用结构校验的必需表/视图清单，避免清库另维护一份易漂移名单。
    let (tables, views) = plan_foims_cleanup(
        &relations,
        &crate::check::get_required_tables(),
        &crate::check::get_required_views(),
    )
    .map_err(sqlx::Error::Protocol)?;

    if !tables.is_empty() || !views.is_empty() {
        // 会话级 SET 失败降级继续而非中止：session_replication_role 仅
        // 超级用户可设置，应用账号（非超管）清库时该语句恒定失败，
        // 直接中止会让清库不可用；DROP 带 CASCADE 仍能正常完成，
        // 仅损失「跳过 FK/触发器校验」的加速
        let replica_armed = match sqlx::query("SET session_replication_role = 'replica'")
            .execute(&mut *conn)
            .await
        {
            Ok(_) => true,
            Err(e) => {
                foims_common::log_warn!("log.init.db.replication_role_set_failed", error = e);
                false
            }
        };

        // 逐表 DROP 的结果先挂起：无论成败都必须先把会话复位回 'origin'
        // 再归还连接，避免任一 DROP 失败时连接以 replica 状态回到池中，
        // 后续借用该连接的语句静默跳过 FK 与触发器
        let drop_result: Result<(), sqlx::Error> = async {
            // 先删已知视图，再删表；表上的 CASCADE 也会清掉依赖对象。
            for view in &views {
                sqlx::QueryBuilder::<sqlx::Postgres>::new("DROP VIEW IF EXISTS public.")
                    .push(quote_ident(view))
                    .push(" CASCADE")
                    .build()
                    .execute(&mut *conn)
                    .await?;
            }
            for table in &tables {
                // 表名只可能来自 FOIMS 白名单，quote_ident 后经 QueryBuilder
                // 拼接；DROP TABLE 不支持参数绑定。
                sqlx::QueryBuilder::<sqlx::Postgres>::new("DROP TABLE IF EXISTS public.")
                    .push(quote_ident(table))
                    .push(" CASCADE")
                    .build()
                    .execute(&mut *conn)
                    .await?;
            }
            Ok(())
        }
        .await;

        // 仅在确实进入 replica 模式时才需要复位：SET 失败时会话从未
        // 改变，复位只会徒增一条告警
        let reset_result: Option<Result<(), sqlx::Error>> = if replica_armed {
            Some(
                sqlx::query("SET session_replication_role = 'origin'")
                    .execute(&mut *conn)
                    .await
                    .map(|_| ()),
            )
        } else {
            None
        };

        match (drop_result, reset_result) {
            (Err(e), Some(Err(reset_err))) => {
                // 复位失败同样不可忽略，但 DROP 的原始错误优先返回
                foims_common::log_warn!(
                    "log.init.db.replication_role_reset_failed",
                    error = reset_err
                );
                Err(e)
            }
            (Err(e), _) => Err(e),
            (Ok(()), Some(Err(reset_err))) => Err(reset_err),
            (Ok(()), None | Some(Ok(()))) => Ok(()),
        }
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 标识符校验_合法名称通过() {
        assert!(validate_identifier("foims").is_ok());
        assert!(validate_identifier("db_2024").is_ok());
        assert!(validate_identifier("A1_b").is_ok());
    }

    #[test]
    fn 标识符校验_空名称返回_empty错误() {
        let Err(m) = validate_identifier("") else {
            panic!("空标识符应被拒绝");
        };
        assert_eq!(m.key(), "server.init.db.identifier_empty");
        // 空名称作为 name 参数透出
        let params = m.params();
        assert_eq!(params.len(), 1);
        assert_eq!((params[0].0.as_str(), params[0].1.as_str()), ("name", ""));
    }

    #[test]
    fn 标识符校验_非法字符返回_invalid错误() {
        for name in ["bad-name", "db;DROP", "name with space", "db.name", "db'x"] {
            let Err(m) = validate_identifier(name) else {
                panic!("标识符 {name} 应被拒绝");
            };
            assert_eq!(
                m.key(),
                "server.init.db.identifier_invalid",
                "标识符: {name}"
            );
            let params = m.params();
            assert_eq!(params[0].1.as_str(), name, "非法名称应作为参数透出");
        }
    }

    #[test]
    fn 标识符引用_普通名称加双引号() {
        assert_eq!(quote_ident("foims"), "\"foims\"");
        assert_eq!(quote_ident(""), "\"\"");
    }

    #[test]
    fn 标识符引用_内部双引号翻倍转义() {
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_ident("\""), "\"\"\"\"");
    }

    /// 连接错误文本按 PostgreSQL 标准消息样本归类
    #[test]
    fn 连接错误分类_标准消息样本() {
        // 认证类：密码错误 / 角色不存在 / pg_hba 拒绝
        for text in [
            "error returned from database: password authentication failed for user \"foims\"",
            "FATAL: password authentication failed for user \"foims\"",
            "FATAL: role \"foims\" does not exist",
            "FATAL: no pg_hba.conf entry for host \"127.0.0.1\", user \"foims\", database \"postgres\"",
        ] {
            assert_eq!(
                classify_connect_text(text),
                ConnectFailureKind::AuthRejected,
                "文本: {text}"
            );
        }

        // 库缺失类
        for text in [
            "FATAL: database \"foims\" does not exist",
            "error returned from database: database \"foims_prod\" does not exist",
        ] {
            assert_eq!(
                classify_connect_text(text),
                ConnectFailureKind::DatabaseMissing,
                "文本: {text}"
            );
        }

        // 不可达类：拒绝 / 超时 / DNS / 网络不可达 / 连接重置
        for text in [
            "Connection refused (os error 111)",
            "io error: connection reset by peer",
            "timeout: connection timed out",
            "failed to lookup address information: Name or service not known",
            "Network is unreachable (os error 101)",
            "broken pipe",
        ] {
            assert_eq!(
                classify_connect_text(text),
                ConnectFailureKind::Unreachable,
                "文本: {text}"
            );
        }

        // 未归类
        assert_eq!(
            classify_connect_text("some unexpected failure"),
            ConnectFailureKind::Other
        );

        // 大小写不敏感
        assert_eq!(
            classify_connect_text("FATAL: PASSWORD AUTHENTICATION FAILED"),
            ConnectFailureKind::AuthRejected
        );
    }

    /// sqlx::Error::Io 经 classify_pg_connect_error 同样正确归类
    #[test]
    fn 连接错误分类_io错误归类不可达() {
        let io_err = std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "Connection refused (os error 111)",
        );
        assert_eq!(
            classify_pg_connect_error(&sqlx::Error::Io(io_err)),
            ConnectFailureKind::Unreachable
        );
    }

    #[test]
    fn 备份失败诊断_保留主错误并追加清理失败() {
        let cleanup_target = std::env::temp_dir().join(format!(
            "foims-backup-cleanup-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&cleanup_target).unwrap_or_else(|e| panic!("创建测试目录失败: {e}"));

        let cleanup_target_text = cleanup_target.to_string_lossy().into_owned();
        let message = backup_failure(&cleanup_target_text, "pg_dump timed out");
        // 先移除测试目录再断言，确保后续断言失败也不会遗留临时目录。
        std::fs::remove_dir(&cleanup_target).unwrap_or_else(|e| panic!("删除测试目录失败: {e}"));

        assert_eq!(message.key(), "server.init.db.backup_failed");
        let error = message
            .params()
            .iter()
            .find(|(name, _)| name == "error")
            .map(|(_, value)| value.as_str())
            .unwrap_or_else(|| panic!("备份错误应包含 error 参数"));
        assert!(error.contains("pg_dump timed out"), "主错误被覆盖: {error}");
        assert!(
            error.contains("failed to remove incomplete backup"),
            "缺少清理失败诊断: {error}"
        );
    }

    /// 各分类对应固定的回传消息 key
    #[test]
    fn 连接错误分类_消息key映射() {
        assert_eq!(
            ConnectFailureKind::Unreachable.message_key(),
            "server.init.db.test.unreachable"
        );
        assert_eq!(
            ConnectFailureKind::AuthRejected.message_key(),
            "server.init.db.test.auth_failed"
        );
        assert_eq!(
            ConnectFailureKind::DatabaseMissing.message_key(),
            "server.init.db.test.database_missing"
        );
        assert_eq!(
            ConnectFailureKind::Other.message_key(),
            "server.init.db.test.failed"
        );
    }

    /// CREATE DATABASE 失败文本按标准消息样本归类
    #[test]
    fn 清库规划只接受白名单表和视图() {
        let relations = vec![
            ("users".to_string(), "r".to_string()),
            ("devices_with_details".to_string(), "v".to_string()),
        ];
        let (tables, views) = plan_foims_cleanup(
            &relations,
            &crate::check::get_required_tables(),
            &crate::check::get_required_views(),
        )
        .unwrap_or_else(|e| panic!("FOIMS 自身关系应允许清理: {e}"));
        assert_eq!(tables, vec!["users"]);
        assert_eq!(views, vec!["devices_with_details"]);

        for unknown in [
            ("cron_job", "r"),
            ("foreign_partition", "p"),
            ("external_table", "f"),
            ("materialized_view", "m"),
        ] {
            let relations = vec![
                ("users".to_string(), "r".to_string()),
                (unknown.0.to_string(), unknown.1.to_string()),
            ];
            let error = plan_foims_cleanup(
                &relations,
                &crate::check::get_required_tables(),
                &crate::check::get_required_views(),
            )
            .err()
            .unwrap_or_else(|| panic!("未知关系 {} 必须拒绝", unknown.0));
            assert!(error.contains(unknown.0), "错误应指出未知关系: {error}");
        }
    }

    #[test]
    fn 建库错误分类_标准消息样本() {
        let io_err = std::io::Error::other("ERROR: permission denied to create database");
        assert_eq!(
            classify_create_db_error(&sqlx::Error::Io(io_err)),
            CreateDbFailureKind::NoPrivilege
        );

        let io_err = std::io::Error::other("ERROR: database \"foims\" already exists");
        assert_eq!(
            classify_create_db_error(&sqlx::Error::Io(io_err)),
            CreateDbFailureKind::AlreadyExists
        );

        let io_err = std::io::Error::other("ERROR: source database is being accessed");
        assert_eq!(
            classify_create_db_error(&sqlx::Error::Io(io_err)),
            CreateDbFailureKind::Other
        );

        assert_eq!(
            CreateDbFailureKind::NoPrivilege.message_key(),
            "server.init.db.test.no_privilege"
        );
        assert_eq!(
            CreateDbFailureKind::AlreadyExists.message_key(),
            "server.init.db.create_exists"
        );
        assert_eq!(
            CreateDbFailureKind::Other.message_key(),
            "server.init.db.create_failed"
        );
    }
}
