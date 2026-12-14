//! Linux sysDescr 与 hrSystemDate 时钟偏差解析。

use chrono::{DateTime, Utc};

/// Linux sysDescr 解析（uname 风格）：`Linux <主机名> <内核版本> <编译信息…> <架构>`，
/// 取第 3 段为内核版本、末段为架构；仅识别 `Linux ` 前缀（网络设备描述串
/// 格式各异不解析），返回 (kernel, arch)。
pub fn parse_linux_sysdescr(descr: &str) -> Option<(String, String)> {
    let tokens: Vec<&str> = descr.split_whitespace().collect();
    if tokens.first() == Some(&"Linux") && tokens.len() >= 4 {
        return Some((tokens[2].to_string(), tokens[tokens.len() - 1].to_string()));
    }
    None
}

/// hrSystemDate（HOST-RESOURCES-MIB，DateAndTime 八位串）解析并计算
/// 与服务器时间的偏差秒数（纯函数）。
///
/// DateAndTime 编码：年(2B, 网络序) 月 日 时 分 秒 分秒 [方向 时 分]，
/// 后三字节（时区）可选：8 字节视为 UTC，11 字节按携带的时区偏移解析。
/// 解析失败（长度非法/字段越界）返回 None。设备时钟可解析是偏差判断的
/// 前提；NTP 状态 OID 需真机核对，首版不做。
pub fn hr_system_date_offset_secs(bytes: &[u8], server_now: DateTime<Utc>) -> Option<i32> {
    if bytes.len() != 8 && bytes.len() != 11 {
        return None;
    }
    let year = u16::from_be_bytes([bytes[0], bytes[1]]);
    let month = i32::from(bytes[2]);
    let day = i32::from(bytes[3]);
    let hour = i32::from(bytes[4]);
    let minute = i32::from(bytes[5]);
    let second = i32::from(bytes[6]);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // 时区偏移（秒）：11 字节时方向 '+'/'-'，偏移 = 时×3600 + 分×60；
    // 8 字节（无时区）视为设备报 UTC
    let tz_offset: i32 = if bytes.len() == 11 {
        let sign = match bytes[7] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        sign * (i32::from(bytes[8]) * 3600 + i32::from(bytes[9]) * 60)
    } else {
        0
    };
    let local = chrono::NaiveDate::from_ymd_opt(i32::from(year), month as u32, day as u32)?
        .and_hms_opt(hour as u32, minute as u32, second as u32)?;
    // 设备本地时间 − 时区偏移 = 设备 UTC；偏差 = 设备 UTC − 服务器 UTC
    let device_utc = local.and_utc().timestamp() - i64::from(tz_offset);
    i32::try_from(device_utc - server_now.timestamp()).ok()
}
