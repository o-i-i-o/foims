//! MAC 地址归一、合法性校验与规范存储格式。

// MAC 地址归一

/// 归一 MAC：剔除 `:`/`-`/`.`/空格并转大写，返回 `AABBCCDDEEFF` 形态。
///
/// 台账侧（人工录入 / CSV 导入）与 SNMP 观测侧书写形态不一，所有落库与
/// 跨表比对必须经本函数，否则同一物理 MAC 会因大小写/分隔符差异被当作
/// 两个不同值，唯一性约束与冲突检测随之失效。
#[must_use]
pub fn normalize_mac(mac: &str) -> String {
    mac.chars()
        .filter(|c| !matches!(c, ':' | '-' | '.' | ' '))
        .flat_map(char::to_uppercase)
        .collect()
}

/// MAC 是否合法：归一后恰为 12 位十六进制（分隔符无关）。
///
/// 接受 `aa:bb:cc:dd:ee:ff`、`AA-BB-CC-DD-EE-FF`、`aabb.ccdd.eeff`、
/// `aabbccddeeff` 四种常见书写。
#[must_use]
pub fn valid_mac(mac: &str) -> bool {
    let normalized = normalize_mac(mac);
    normalized.len() == 12 && normalized.bytes().all(|b| b.is_ascii_hexdigit())
}

/// MAC 的规范存储形态 `AA:BB:CC:DD:EE:FF`（大写、冒号分隔、17 字符）。
///
/// 落库统一写规范形态（列宽 VARCHAR(20)），使前端/报表/导出不必再判断
/// 分隔符风格；比对仍以 [`normalize_mac`] 为口径，二者不可互相替代。
/// 长度非法时原样返回归一结果，不做二次猜测。
#[must_use]
pub fn canonical_mac(mac: &str) -> String {
    let normalized = normalize_mac(mac);
    if normalized.len() != 12 {
        return normalized;
    }
    normalized
        .as_bytes()
        .chunks(2)
        .map(|pair| String::from_utf8_lossy(pair).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}
