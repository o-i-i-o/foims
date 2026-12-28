//! SNMP 入库文本清理与列宽归一。

/// device_interfaces.name 列宽（VARCHAR(50)，与建表契约一致）。
pub const INTERFACE_NAME_MAX_CHARS: usize = 50;

/// 按字符数把文本截断到列宽以内，超宽时输出 warn 日志。
///
/// SNMP 采集的 ifName/local_port 可能超过库列宽（interface/local_port
/// 均为 VARCHAR(50)）：截断入库比整条拒绝更贴合采集场景
///（整条拒绝会让该行计入失败并丢失其余有效字段）。
#[must_use]
pub fn truncate_to_column_width(value: &str, max_chars: usize) -> String {
    let char_count = value.chars().count();
    if char_count <= max_chars {
        return value.to_string();
    }
    tracing::warn!(
        "SNMP 采集文本超列宽已截断: 原长度 {} 字符，保留前 {} 字符",
        char_count,
        max_chars
    );
    value.chars().take(max_chars).collect()
}

/// 可选文本按列宽截断（入库前统一口径，None 透传）。
#[must_use]
pub fn truncate_opt_to_column_width(value: Option<&str>, max_chars: usize) -> Option<String> {
    value.map(|v| truncate_to_column_width(v, max_chars))
}

/// 异常语义字面量（B3）：部分 v1/劣质固件会把异常语义写成
/// DisplayString 文本而非 BER exception 标签，逃过 is_exception
/// 类型判断后会以真实名称入库，字符串采集入口统一按此丢弃。
#[must_use]
pub fn is_exception_literal(text: &str) -> bool {
    matches!(
        text.trim()
            .to_ascii_lowercase()
            .replace(['_', '-'], "")
            .as_str(),
        "nosuchobject" | "nosuchinstance" | "nosuchname" | "endofmibview"
    )
}

/// SNMP 字符串字段归一（B3）：trim + 空串/异常字面量视为缺失。
#[must_use]
pub fn clean_snmp_text(value: Option<&str>) -> Option<String> {
    let text = value.map(str::trim).filter(|s| !is_exception_literal(s))?;
    (!text.is_empty()).then(|| text.to_string())
}
