//! 由 root oneshot 服务调用：处理 foims 写入的固定路径证书应用申请。
//! 不接受命令行传入的路径、配置文件或 shell 参数。

use foims_x509_management::apply_certificate_to_nginx;

const REQUEST_PATH: &str = "/run/foims/nginx-apply.request";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = tokio::fs::read_to_string(REQUEST_PATH).await?;
    let mut lines = request.lines();
    let kind = lines.next().unwrap_or_default();
    let stem = lines.next().unwrap_or_default();
    if lines.next().is_some() {
        return Err("invalid nginx apply request".into());
    }
    let kind = foims_x509_management::CertKind::parse(kind).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid cert kind")
    })?;
    let _result = apply_certificate_to_nginx(kind, stem)
        .await
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
    Ok(())
}
