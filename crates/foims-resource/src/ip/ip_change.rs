//! IP 移动检测：已知绑定 MAC 出现在非登记 IP 时的通知产出与下发。

use uuid::Uuid;

use foims_common::{log_error, log_info};

/// IP 变更通知上下文（已知 MAC 出现在非登记 IP 上）。
/// 仅当网口对应 devices.workstation_id 存在时产出（与换机通知同口径）。
pub(super) struct IpChangeNotice {
    workstation_id: Uuid,
    mac: String,
    registered_ips: String,
    observed_ip: String,
    source_device: String,
}

/// IP 移动检测查询行：某 MAC 的一个观测 IP 及其跨网口登记 IP 并集。
#[derive(Debug, sqlx::FromRow)]
struct IpChangeRow {
    mac: String,
    workstation_id: Option<Uuid>,
    observed_ip: String,
    registered_ips: Vec<String>,
}

/// 检测「已知绑定 MAC 出现在非登记 IP」的移动事件（IP 变更通知用）。
///
/// device 作用域：仅依据本轮该来源设备 `snmp_neighbor_entries` 的观测，与判活
/// 的 interface_ips 内连解耦——MAC 移到未登记 IP 时内连观测为空，此处仍能
/// 检出。MAC 比对先归一（剔 `:`/`-`/`.`/空格、转大写，等价 normalize_mac）再比较：
/// 台账 device_interfaces.mac_address 多由人工录入/CSV 导入（小写、分隔符不一），
/// 观测 snmp_neighbor_entries 为采集写入的大写冒号，二者不同源，裸 `=` 永不命中。
/// 观测 IP 剔除 IPv6 链路本地/组播与 IPv4 链路本地/组播（非登记地址族，避免误报）。
/// 登记 IP 集合按 MAC 跨网口取并集，观测 IP 命中并集
/// 视为登记位置、不通知；按 (MAC, 观测 IP) 去重，多设备重复观测同一 IP 只通知一次。
pub(super) async fn detect_ip_changes<'e, 'c: 'e, E>(
    executor: E,
    device_id: Uuid,
    device_name: &str,
) -> Result<Vec<IpChangeNotice>, sqlx::Error>
where
    E: 'e + sqlx::Executor<'c, Database = sqlx::Postgres>,
{
    let rows: Vec<IpChangeRow> = sqlx::query_as(
        r"WITH obs AS (
             SELECT DISTINCT mac_address, host(ip_address) AS observed_ip
             FROM snmp_neighbor_entries
             WHERE device_id = $1 AND mac_address IS NOT NULL AND mac_address <> ''
               AND NOT (ip_address <<= 'fe80::/10')
               AND NOT (ip_address <<= 'ff00::/8')
               AND NOT (ip_address <<= '169.254.0.0/16')
               AND NOT (ip_address <<= '224.0.0.0/4')
         )
         SELECT (ARRAY_AGG(DISTINCT di.mac_address))[1] AS mac,
                (ARRAY_AGG(DISTINCT dv.workstation_id) FILTER (WHERE dv.workstation_id IS NOT NULL))[1] AS workstation_id,
                obs.observed_ip AS observed_ip,
                COALESCE(ARRAY_AGG(DISTINCT host(i.ip_address))
                    FILTER (WHERE i.ip_address IS NOT NULL), '{}') AS registered_ips
         FROM device_interfaces di
         JOIN devices dv ON di.device_id = dv.id AND dv.workstation_id IS NOT NULL
         JOIN obs ON translate(upper(di.mac_address), ':-. ', '')
                 = translate(upper(obs.mac_address), ':-. ', '')
         LEFT JOIN interface_ips i ON i.device_interface_id = di.id
         GROUP BY translate(upper(di.mac_address), ':-. ', ''), obs.observed_ip",
    )
    .bind(device_id)
    .fetch_all(executor)
    .await?;

    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut notices = Vec::new();
    for row in rows {
        // 观测 IP 已是该 MAC 登记位置：正常在位，非移动
        if row.registered_ips.contains(&row.observed_ip) {
            continue;
        }
        let Some(workstation_id) = row.workstation_id else {
            continue;
        };
        if !seen.insert((row.mac.clone(), row.observed_ip.clone())) {
            continue;
        }
        notices.push(IpChangeNotice {
            workstation_id,
            mac: row.mac,
            registered_ips: row.registered_ips.join(", "),
            observed_ip: row.observed_ip,
            source_device: device_name.to_string(),
        });
    }
    Ok(notices)
}

/// IP 变更通知抑制窗口（分钟）：同 (MAC, 观测 IP) 在窗口内已下发则跳过。
/// 检测读持久观测快照且「仅通知、不改登记」，差异状态跨轮持续成立，无窗口
/// 则每轮 mac_sync 都重发站内通知 + 邮件（通知风暴），与事件层 30 分钟抑制同口径。
const IP_CHANGE_SUPPRESSION_MINUTES: i32 = 30;

/// 逐事件下发 IP 变更通知（站内 + 邮件按 ip_change 开关）；单事件失败仅记日志、
/// 不阻断后续，每个事件的管理员站内通知由 workstation_notify 批量写入。
/// 同 (MAC, 观测 IP) 在抑制窗口内已通知过则跳过（跨轮去重）。返回实际下发条数，
/// 供汇总文案反映「新增事件数」而非重复检测数。
pub(super) async fn dispatch_ip_change_notices(
    pool: &sqlx::PgPool,
    notices: Vec<IpChangeNotice>,
) -> usize {
    let mut dispatched = 0usize;
    for notice in notices {
        // 抑制窗口内已有同 (MAC, 观测 IP) 的 ip_change 通知则跳过：按内容子串匹配
        // （params 各键值在 JSON 中连续，键序无关），避免 content::jsonb 遇历史
        // 纯文本行整体报错
        let mac_pattern = format!("%\"mac\":\"{}\"%", notice.mac);
        let ip_pattern = format!("%\"observed_ip\":\"{}\"%", notice.observed_ip);
        let suppressed: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                 SELECT 1 FROM notifications
                 WHERE notification_type = 'ip_change'
                   AND created_at > NOW() - make_interval(mins => $1)
                   AND content LIKE '%"key":"server.notification.ip_change.body"%'
                   AND content LIKE $2
                   AND content LIKE $3
               )"#,
        )
        .bind(IP_CHANGE_SUPPRESSION_MINUTES)
        .bind(&mac_pattern)
        .bind(&ip_pattern)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if suppressed {
            continue;
        }

        match crate::workstation_notify::send_ip_change_notification(
            pool,
            &notice.workstation_id,
            &notice.mac,
            &notice.registered_ips,
            &notice.observed_ip,
            &notice.source_device,
        )
        .await
        {
            Ok(()) => {
                dispatched += 1;
                log_info!(
                    "log.ip.ip_change_notification_sent",
                    mac = notice.mac,
                    observed_ip = notice.observed_ip
                );
            }
            Err(e) => log_error!(
                "log.ip.ip_change_notification_failed",
                mac = notice.mac,
                observed_ip = notice.observed_ip,
                error = e
            ),
        }
    }
    dispatched
}
