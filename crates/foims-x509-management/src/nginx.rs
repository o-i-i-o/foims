//! 证书应用到 nginx 配置：将选中证书的证书/私钥路径整体替换进
//! nginx 的 foims.conf（ssl_certificate / ssl_certificate_key 指令）。
//!
//! 目标文件按候选目录探测：Debian 系 `sites-available` 与 RHEL 系
//! `conf.d`，仅处理实际存在的文件；两个候选都不存在时返回未找到
//! 错误。不负责重载/重启 nginx（由前端提示用户手动重启）。

use std::path::{Path, PathBuf};

use foims_common::msg;

use crate::error::CertManagerError;
use crate::listing::{CertKind, CertPurpose};

/// nginx 配置目录下的目标文件名
const NGINX_CONF_NAME: &str = "foims.conf";

/// 候选配置目录：Debian 系 sites-available / RHEL 系 conf.d
const NGINX_CONF_DIRS: [&str; 2] = ["/etc/nginx/sites-available", "/etc/nginx/conf.d"];

/// 应用结果：实际改写的配置文件路径
pub struct NginxApplyResult {
    pub updated: Vec<PathBuf>,
}

/// 将证书对（{stem}.pem + {stem}.key）的路径整体替换进候选 foims.conf。
///
/// 仅 nginx 用途证书可应用（agent 用途证书不参与 nginx 配置，用途由
/// 文件名前缀派生）；证书与私钥文件必须同时存在（nginx 两者都需要）；
/// 候选文件仅存在其一时只处理该文件；替换计数为 0（文件均不含证书指令）
/// 时返回验证错误，避免"应用成功"却什么都没改。
pub async fn apply_certificate_to_nginx(
    kind: CertKind,
    file_stem: &str,
) -> Result<NginxApplyResult, CertManagerError> {
    crate::transfer::validate_stem(file_stem)?;

    // 用途守卫：非 nginx 用途（含 agent 系统物料）拒绝应用
    let (purpose, _) = crate::listing::purpose_from_stem(file_stem);
    if purpose != CertPurpose::Nginx {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.apply_not_applicable",
        )));
    }

    let cert_path = Path::new(kind.dir()).join(format!("{file_stem}.pem"));
    let key_path = Path::new(kind.dir()).join(format!("{file_stem}.key"));
    if !crate::path_exists(&cert_path).await? {
        return Err(CertManagerError::NotFound(msg(
            "server.certificate.not_found",
        )));
    }
    if !crate::path_exists(&key_path).await? {
        return Err(CertManagerError::NotFound(msg(
            "server.certificate.key_not_found",
        )));
    }

    let mut existing = Vec::new();
    for dir in NGINX_CONF_DIRS {
        let conf = Path::new(dir).join(NGINX_CONF_NAME);
        if crate::path_exists(&conf).await? {
            existing.push(conf);
        }
    }
    if existing.is_empty() {
        return Err(CertManagerError::NotFound(msg(
            "server.certificate.nginx_conf_not_found",
        )));
    }

    let mut updated = Vec::new();
    let mut replaced = 0usize;
    for conf in existing {
        let lock = crate::file_lock(&conf)?;
        let _guard = lock.lock().await;
        let content = tokio::fs::read_to_string(&conf).await.map_err(|e| {
            CertManagerError::Internal(
                msg("server.certificate.nginx_conf_read_failed").with("error", e),
            )
        })?;
        let (new_content, count) = replace_cert_directives(&content, &cert_path, &key_path);
        if count > 0 {
            crate::write_atomic_file(
                conf.clone(),
                new_content.into_bytes(),
                "server.certificate.nginx_conf_write_failed",
            )
            .await?;
            updated.push(conf);
        }
        replaced += count;
    }

    if replaced == 0 {
        return Err(CertManagerError::Validation(msg(
            "server.certificate.apply_no_directive",
        )));
    }

    Ok(NginxApplyResult { updated })
}

/// 删除前确认目标证书对未被任一受管 nginx 配置引用。
/// 读取失败必须上抛，不能因权限不足误判“未使用”后删除正在服务的证书。
pub(crate) async fn ensure_not_referenced_by_nginx(
    cert_path: &Path,
    key_path: &Path,
) -> Result<(), CertManagerError> {
    for dir in NGINX_CONF_DIRS {
        let conf = Path::new(dir).join(NGINX_CONF_NAME);
        if !crate::path_exists(&conf).await? {
            continue;
        }
        let lock = crate::file_lock(&conf)?;
        let _guard = lock.lock().await;
        let content = tokio::fs::read_to_string(&conf).await.map_err(|error| {
            CertManagerError::Internal(
                msg("server.certificate.nginx_conf_read_failed").with("error", error),
            )
        })?;
        if content.lines().any(|line| {
            certificate_directive_references(line, cert_path)
                || certificate_directive_references(line, key_path)
        }) {
            return Err(CertManagerError::Validation(msg(
                "server.certificate.delete_in_use",
            )));
        }
    }
    Ok(())
}

/// 一行已识别的证书指令。`trailing` 包含分号后的空白与行尾注释。
struct CertificateDirective<'a> {
    name: &'a str,
    argument: String,
    indent: &'a str,
    trailing: &'a str,
}

/// 找出引号外的行尾注释起点；反斜杠转义的 `#` 不是注释。
fn line_comment_start(line: &str) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        match ch {
            '"' | '\'' if quote.is_none() => quote = Some(ch),
            '"' | '\'' if quote == Some(ch) => quote = None,
            '#' if quote.is_none() => return Some(index),
            _ => {}
        }
    }
    None
}

/// 按 nginx 词法还原一个路径参数：支持单/双引号与反斜杠转义。
fn parse_path_argument(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut token_started = false;
    let mut token_closed = false;
    let mut separated = false;

    for ch in raw.chars() {
        if escaped {
            out.push(match ch {
                't' => '\t',
                'r' => '\r',
                'n' => '\n',
                other => other,
            });
            escaped = false;
            token_started = true;
            continue;
        }
        if ch == '\\' && !token_closed {
            escaped = true;
            token_started = true;
            continue;
        }
        if token_closed {
            if ch.is_whitespace() {
                separated = true;
                continue;
            }
            if separated {
                return None;
            }
            return None;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
                token_closed = true;
            } else {
                out.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            if token_started {
                return None;
            }
            quote = Some(ch);
            token_started = true;
            continue;
        }
        if ch.is_whitespace() {
            if token_started {
                separated = true;
            }
            continue;
        }
        if separated {
            return None;
        }
        out.push(ch);
        token_started = true;
    }

    (token_started && !escaped && quote.is_none() && !out.is_empty()).then_some(out)
}

/// 解析一行中的 ssl_certificate / ssl_certificate_key 指令。
/// 注释行、其他指令及多余参数均不匹配；分号必须位于行尾注释之前。
fn parse_certificate_directive(line: &str) -> Option<CertificateDirective<'_>> {
    let comment = line_comment_start(line).unwrap_or(line.len());
    let code = &line[..comment];
    let trimmed_end = code.trim_end();
    let before_semicolon = trimmed_end.strip_suffix(';')?;
    let body = before_semicolon.trim_start();
    let indent = &before_semicolon[..before_semicolon.len() - body.len()];
    let name_end = body.find(char::is_whitespace)?;
    let name = &body[..name_end];
    if !matches!(name, "ssl_certificate" | "ssl_certificate_key") {
        return None;
    }
    let argument = parse_path_argument(body[name_end..].trim())?;
    Some(CertificateDirective {
        name,
        argument,
        indent,
        // 从原行分号后截取，保留分号后的空格与行尾注释。
        trailing: &line[trimmed_end.len()..],
    })
}

/// 判断一行证书指令是否精确引用目标路径；注释行不参与判断。
fn certificate_directive_references(line: &str, target: &Path) -> bool {
    parse_certificate_directive(line)
        .is_some_and(|directive| Path::new(&directive.argument) == target)
}

/// 逐行替换 ssl_certificate / ssl_certificate_key 指令的路径参数，
/// 返回（新内容, 命中指令数）。保留行首缩进、分号后的空白和行尾注释；
/// 注释行、其他指令及无法完整解析的行保持原样。
fn replace_cert_directives(content: &str, cert_path: &Path, key_path: &Path) -> (String, usize) {
    let mut count = 0usize;
    let mut lines = Vec::with_capacity(content.lines().count());
    for line in content.lines() {
        let Some(directive) = parse_certificate_directive(line) else {
            lines.push(line.to_string());
            continue;
        };
        let path = if directive.name == "ssl_certificate_key" {
            key_path
        } else {
            cert_path
        };
        lines.push(format!(
            "{}{} {};{}",
            directive.indent,
            directive.name,
            path.display(),
            directive.trailing
        ));
        count += 1;
    }
    let mut out = lines.join("\n");
    if content.ends_with('\n') {
        out.push('\n');
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "/etc/ssl/foims-certs/a.pem";
    const KEY: &str = "/etc/ssl/foims-certs/a.key";

    /// 构造单线程 tokio 运行时（本 crate 的 tokio 未启用 macros 特性）
    fn with_runtime<F: std::future::Future>(fut: F) -> F::Output {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("构造测试运行时失败: {e}"));
        rt.block_on(fut)
    }

    /// agent 用途证书（含系统物料）拒绝应用到 nginx（用途守卫先于文件访问）
    #[test]
    fn 应用_非nginx用途被拒绝() {
        for stem in ["agent_1761234567890_cert", "agent_cert"] {
            let err = with_runtime(apply_certificate_to_nginx(CertKind::Generated, stem))
                .err()
                .unwrap_or_else(|| panic!("{stem} 应被拒绝应用"));
            match err {
                CertManagerError::Validation(m) => {
                    assert_eq!(m.key(), "server.certificate.apply_not_applicable")
                }
                other => panic!("应为校验错误，实际 {other}"),
            }
        }
    }

    #[test]
    fn 引用识别_区分证书指令注释与其他文件() {
        let target = Path::new(CERT);
        assert!(certificate_directive_references(
            &format!("  ssl_certificate {CERT};"),
            target
        ));
        assert!(!certificate_directive_references(
            &format!("# ssl_certificate {CERT};"),
            target
        ));
        assert!(!certificate_directive_references(
            "ssl_certificate /etc/ssl/foims-certs/other.pem;",
            target
        ));
        assert!(!certificate_directive_references(
            "ssl_certificate_key /etc/ssl/foims-certs/a.key;",
            target
        ));
        assert!(certificate_directive_references(
            "ssl_certificate_key /etc/ssl/foims-certs/a.key;",
            Path::new(KEY)
        ));
    }

    #[test]
    fn 替换_证书与私钥路径整体更新() {
        let content = "server {\n    ssl_certificate /old/site.pem;\n    ssl_certificate_key /old/site.key;\n}\n";
        let (out, count) = replace_cert_directives(content, Path::new(CERT), Path::new(KEY));
        assert_eq!(count, 2);
        assert!(out.contains(&format!("ssl_certificate {CERT};")));
        assert!(out.contains(&format!("ssl_certificate_key {KEY};")));
        assert!(!out.contains("/old/"));
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn 替换_key前缀不误伤_注释行保留() {
        let content = "# ssl_certificate /old/comment.pem;\nssl_certificate /old/x.pem;\nssl_trusted_certificate /ca.pem;\n";
        let (out, count) = replace_cert_directives(content, Path::new(CERT), Path::new(KEY));
        assert_eq!(count, 1);
        assert!(out.contains("# ssl_certificate /old/comment.pem;"));
        assert!(out.contains("ssl_trusted_certificate /ca.pem;"));
    }

    #[test]
    fn 替换_无指令时计数为零() {
        let content = "server {\n    listen 80;\n}\n";
        let (out, count) = replace_cert_directives(content, Path::new(CERT), Path::new(KEY));
        assert_eq!(count, 0);
        assert_eq!(out, content);
    }

    #[test]
    fn 引用识别_支持单双引号与行尾注释() {
        let double = Path::new("/etc/ssl/my site/a.pem");
        let single = Path::new("/etc/ssl/it's/a.key");
        assert!(certificate_directive_references(
            "  ssl_certificate \"/etc/ssl/my site/a.pem\"; # 证书 ; 注释",
            double
        ));
        assert!(certificate_directive_references(
            r"ssl_certificate_key '/etc/ssl/it\'s/a.key';#行尾注释",
            single
        ));
        assert!(!certificate_directive_references(
            "# ssl_certificate \"/etc/ssl/my site/a.pem\";",
            double
        ));
        assert!(!certificate_directive_references(
            "ssl_certificate \"/etc/ssl/my site/other.pem\";",
            double
        ));
    }

    #[test]
    fn 引用识别_支持转义空格引号井号和反斜杠() {
        assert!(certificate_directive_references(
            r"ssl_certificate /etc/ssl/my\ site/a.pem;",
            Path::new("/etc/ssl/my site/a.pem")
        ));
        assert!(certificate_directive_references(
            r#"ssl_certificate "/etc/ssl/a\"b.pem";"#,
            Path::new("/etc/ssl/a\"b.pem")
        ));
        assert!(certificate_directive_references(
            r"ssl_certificate /etc/ssl/a\#b.pem; # 行尾注释",
            Path::new("/etc/ssl/a#b.pem")
        ));
        assert!(certificate_directive_references(
            r"ssl_certificate 'C:\\ssl\\a.pem';",
            Path::new(r"C:\ssl\a.pem")
        ));
    }

    #[test]
    fn 替换_保留行尾注释与缩进并忽略无效指令() {
        let content = "  ssl_certificate \"/old/a.pem\"; # 保留 ; 注释\n\
                       ssl_certificate_key '/old/a.key' ;\n\
                       # ssl_certificate /old/comment.pem;\n\
                       ssl_certificate /old/extra.pem unexpected;\n";
        let (out, count) = replace_cert_directives(content, Path::new(CERT), Path::new(KEY));
        assert_eq!(count, 2);
        assert!(out.contains(&format!("  ssl_certificate {CERT}; # 保留 ; 注释")));
        assert!(out.contains(&format!("ssl_certificate_key {KEY};")));
        assert!(out.contains("# ssl_certificate /old/comment.pem;"));
        assert!(out.contains("ssl_certificate /old/extra.pem unexpected;"));
        assert!(!out.contains("/old/a.pem"));
        assert!(!out.contains("/old/a.key"));
    }
}
