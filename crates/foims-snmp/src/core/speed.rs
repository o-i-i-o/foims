//! 端口速率归一（修复方案 P0-A/M3）：ifSpeed/ifHighSpeed 的消费点
//! （端口台账 derive_port_speed、实时画像 discover_ports、趋势流量
//! collect_nets）共用同一份过滤与格式化，禁止各点另立口径。

/// Gauge32 饱和值（4294967295）：10G 及以上接口的 ifSpeed 会钉在该值，
/// 不能当作真实速率。
pub const IF_SPEED_SATURATED_BPS: u64 = u32::MAX as u64;

/// 归一 ifSpeed（bit/s）：0（RFC 2863 速率未知）与 Gauge32 饱和值返回
/// None，由调用方回落 ifHighSpeed 或视为未知。
#[must_use]
pub fn normalize_if_speed_bps(bps: u64) -> Option<u64> {
    (bps > 0 && bps < IF_SPEED_SATURATED_BPS).then_some(bps)
}

/// 速率文本（Mbps 整千进位 Gbps，其余 Mbps；0 → None）。
#[must_use]
pub fn format_speed_mbps(mbps: u64) -> Option<String> {
    match mbps {
        0 => None,
        v if v % 1000 == 0 => Some(format!("{}Gbps", v / 1000)),
        v => Some(format!("{v}Mbps")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 速率归一_零与饱和值为未知() {
        assert_eq!(normalize_if_speed_bps(0), None);
        assert_eq!(normalize_if_speed_bps(IF_SPEED_SATURATED_BPS), None);
        assert_eq!(normalize_if_speed_bps(1_000_000_000), Some(1_000_000_000));
    }

    #[test]
    fn 速率文本_整千进位() {
        assert_eq!(format_speed_mbps(0), None);
        assert_eq!(format_speed_mbps(1000).as_deref(), Some("1Gbps"));
        assert_eq!(format_speed_mbps(10000).as_deref(), Some("10Gbps"));
        assert_eq!(format_speed_mbps(2500).as_deref(), Some("2500Mbps"));
    }
}
