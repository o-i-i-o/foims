use super::*;

/// 校验子网已绑定到指定房间：`room_networks` 无对应关联时返回 400
///（房间与子网的绑定只能经房间侧维护）。历史 Option 签名仅为兼容调用方；
/// None 不再直接放行，而是按缺失子网拒绝，避免绕过房间归属校验。
pub async fn validate_network_in_room(
    conn: &mut sqlx::PgConnection,
    room_id: Uuid,
    subnet_id: Option<Uuid>,
) -> Result<(), AppError> {
    let Some(nid) = subnet_id else {
        return Err(AppError::Validation(msg("server.ip.network_required")));
    };
    // 自动探测路径可能尚未经过设备锁；显式校验也必须与网段 CIDR 变更
    // 串行化。咨询锁在房间行锁之前获取，保持统一顺序。
    crate::network::acquire_network_cidr_write_lock(conn).await?;
    // 房间更新会整体替换 room_networks。行锁使“检查绑定后写 IP”与
    // “解绑后删除旧 IP”串行化；调用方必须处于同一事务。
    lock_room_for_network_binding(conn, room_id).await?;
    let network_in_room: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM room_networks WHERE room_id = $1 AND subnet_id = $2)",
    )
    .bind(room_id)
    .bind(nid)
    .fetch_one(&mut *conn)
    .await?;

    if !network_in_room {
        return Err(AppError::Validation(msg("server.network.not_in_room")));
    }

    Ok(())
}

/// 锁定房间的网段绑定；房间不存在时仍返回统一的“未绑定”校验错误，
/// 由设备存在性/外键路径处理更具体的资源缺失。
async fn lock_room_for_network_binding(
    conn: &mut sqlx::PgConnection,
    room_id: Uuid,
) -> Result<(), AppError> {
    let locked: Option<Uuid> = sqlx::query_scalar("SELECT id FROM rooms WHERE id = $1 FOR UPDATE")
        .bind(room_id)
        .fetch_optional(&mut *conn)
        .await?;
    if locked.is_none() {
        return Err(AppError::Validation(msg("server.network.not_in_room")));
    }
    Ok(())
}

/// 锁定单个设备的房间绑定，并确认房间未在等待锁期间变化。
pub async fn lock_device_room_for_ip_write(
    conn: &mut sqlx::PgConnection,
    device_id: Uuid,
    expected_room_id: Uuid,
) -> Result<(), AppError> {
    lock_device_rooms_for_ip_write(conn, &[(device_id, expected_room_id)]).await
}

/// 按 UUID 顺序锁定一批设备房间，再重读设备房间快照。
///
/// 房间更新整体替换 `room_networks` 时持有同一行锁；设备换房则使用
/// resource 的统一父级锁。加锁后若发现设备已换房，调用方必须回滚并重试，
/// 不能继续使用旧的 `(房间, 子网)` 快照。
pub async fn lock_device_rooms_for_ip_write(
    conn: &mut sqlx::PgConnection,
    expected: &[(Uuid, Uuid)],
) -> Result<(), AppError> {
    // 统一“网络 CIDR→房间→设备行”的顺序：网段收缩需要同一把网络锁，
    // 房间绑定替换使用房间行锁，设备换房使用父级/设备锁。
    crate::network::acquire_network_cidr_write_lock(conn).await?;
    let mut room_ids = expected
        .iter()
        .map(|(_, room_id)| *room_id)
        .collect::<Vec<_>>();
    room_ids.sort_unstable();
    room_ids.dedup();
    for room_id in room_ids {
        lock_room_for_network_binding(conn, room_id).await?;
    }

    let device_ids = expected
        .iter()
        .map(|(device_id, _)| *device_id)
        .collect::<Vec<_>>();
    let current: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, room_id FROM devices WHERE id = ANY($1) ORDER BY id FOR UPDATE")
            .bind(&device_ids)
            .fetch_all(&mut *conn)
            .await?;
    for (device_id, expected_room) in expected {
        let current_room = current
            .iter()
            .find(|(id, _)| id == device_id)
            .map(|(_, room_id)| *room_id)
            .ok_or_else(|| AppError::NotFound(msg("server.device.not_found")))?;
        if current_room != *expected_room {
            return Err(AppError::Conflict(msg("server.db.conflict")));
        }
    }
    Ok(())
}

/// 批量读取设备所在房间：不存在的设备不出现在结果 Map 中，由调用方逐条拒绝。
pub(crate) async fn load_device_rooms(
    conn: &mut sqlx::PgConnection,
    device_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Option<Uuid>>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<Uuid>)> =
        sqlx::query_as("SELECT id, room_id FROM devices WHERE id = ANY($1)")
            .bind(device_ids)
            .fetch_all(&mut *conn)
            .await?;
    Ok(rows.into_iter().collect())
}

/// 批量读取房间已绑定的网段集合，供批量 IP 创建消除逐设备、逐网段归属查询。
pub(crate) async fn load_room_subnet_ids(
    conn: &mut sqlx::PgConnection,
    room_ids: &[Uuid],
) -> Result<std::collections::HashSet<(Uuid, Uuid)>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT room_id, subnet_id FROM room_networks WHERE room_id = ANY($1)")
            .bind(room_ids)
            .fetch_all(&mut *conn)
            .await?;
    Ok(rows.into_iter().collect())
}

/// 网段包含关系的内存快照：地址族与 CIDR 均来自已校验的 network_cidrs 行。
pub(crate) struct SubnetIpRanges {
    pub ipv4_cidr: Option<String>,
    pub ipv6_cidr: Option<String>,
}

impl SubnetIpRanges {
    /// 判断 IP 是否落在该子网任一同族 CIDR 内；非法输入或空 CIDR 均为 false。
    pub fn contains(&self, ip_address: &str) -> bool {
        let Some(ip) = foims_common::net::parse_inet(ip_address) else {
            return false;
        };
        [self.ipv4_cidr.as_deref(), self.ipv6_cidr.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(foims_common::net::parse_cidr)
            .any(|(network, prefix)| foims_common::net::ip_in_cidr(ip, network, prefix))
    }
}

/// 批量读取网段 CIDR，供批量 IP 创建在内存中完成包含校验。
pub(crate) async fn load_subnet_ip_ranges(
    conn: &mut sqlx::PgConnection,
    subnet_ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, SubnetIpRanges>, sqlx::Error> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, ipv4_cidr::TEXT, ipv6_cidr::TEXT FROM network_cidrs WHERE id = ANY($1)",
    )
    .bind(subnet_ids)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, ipv4_cidr, ipv6_cidr)| {
            (
                id,
                SubnetIpRanges {
                    ipv4_cidr,
                    ipv6_cidr,
                },
            )
        })
        .collect())
}

/// 批量读取网段摘要 `(网段名, 区域名, 区域ID)`，与单条创建返回结构一致。
pub(crate) async fn load_network_summaries(
    conn: &mut sqlx::PgConnection,
    subnet_ids: &[Uuid],
) -> Result<
    std::collections::HashMap<Uuid, (Option<String>, Option<String>, Option<Uuid>)>,
    sqlx::Error,
> {
    let rows: Vec<(Uuid, String, Option<String>, Uuid)> = sqlx::query_as(
        "SELECT nc.id, nc.name, nr.name, nc.network_region_id
         FROM network_cidrs nc LEFT JOIN network_regions nr ON nc.network_region_id = nr.id
         WHERE nc.id = ANY($1)",
    )
    .bind(subnet_ids)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, region, region_id)| (id, (Some(name), region, Some(region_id))))
        .collect())
}

/// 指定网口与当前设备的归属匹配结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestedInterfaceMatch {
    /// 网口存在且属于当前设备。
    Matched,
    /// 网口不存在或属于其他设备，不能回退到默认网口。
    MissingOrForeign,
}

/// 单条与批量共用的网卡选择规则：指定网卡有效时优先，否则使用默认物理网卡。
/// `requested_match` 由各查询路径按“网卡存在且属于当前设备”计算。
pub(crate) fn choose_device_interface(
    requested: Option<Uuid>,
    requested_match: RequestedInterfaceMatch,
    default_interface: Option<Uuid>,
) -> Option<Uuid> {
    match requested {
        Some(interface_id) if requested_match == RequestedInterfaceMatch::Matched => {
            Some(interface_id)
        }
        Some(_) => None,
        None => default_interface,
    }
}

/// 解析单条创建/自动分配的设备网卡；错误文案由调用方决定，
/// 以保持单条与批量接口各自的既有响应契约。
pub(crate) async fn resolve_device_interface(
    conn: &mut sqlx::PgConnection,
    device_id: Uuid,
    requested: Option<Uuid>,
    invalid_key: &'static str,
    missing_key: &'static str,
) -> Result<Uuid, AppError> {
    let (requested_match, default_interface) = match requested {
        Some(iid) => {
            let found = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM device_interfaces WHERE id = $1 AND device_id = $2",
            )
            .bind(iid)
            .bind(device_id)
            .fetch_optional(&mut *conn)
            .await?;
            let attribution = if found.is_some() {
                RequestedInterfaceMatch::Matched
            } else {
                RequestedInterfaceMatch::MissingOrForeign
            };
            (attribution, None)
        }
        None => {
            let found = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM device_interfaces WHERE device_id = $1 AND physical_type <> 'virtual' ORDER BY created_at LIMIT 1",
            )
            .bind(device_id)
            .fetch_optional(&mut *conn)
            .await?;
            (RequestedInterfaceMatch::MissingOrForeign, found)
        }
    };

    choose_device_interface(requested, requested_match, default_interface).ok_or_else(|| {
        let key = if requested.is_some() {
            invalid_key
        } else {
            missing_key
        };
        AppError::Validation(msg(key))
    })
}

/// 批量预取设备网卡：指定网卡与默认物理网卡均一次取回，避免逐行查询。
/// 值为 `(指定网卡所属设备, 默认物理网卡)`；不存在的设备不出现在 Map 中。
pub(crate) async fn load_device_interfaces(
    conn: &mut sqlx::PgConnection,
    device_ids: &[Uuid],
    requested_interface_ids: &[Uuid],
) -> Result<
    (
        std::collections::HashMap<Uuid, Uuid>,
        std::collections::HashMap<Uuid, Uuid>,
    ),
    sqlx::Error,
> {
    let requested: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, device_id FROM device_interfaces WHERE id = ANY($1) AND device_id = ANY($2)",
    )
    .bind(requested_interface_ids)
    .bind(device_ids)
    .fetch_all(&mut *conn)
    .await?;
    let physical: Vec<(Uuid, Uuid, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, device_id, created_at FROM device_interfaces
         WHERE device_id = ANY($1) AND physical_type <> 'virtual'
         ORDER BY device_id, created_at",
    )
    .bind(device_ids)
    .fetch_all(&mut *conn)
    .await?;
    let mut first_physical = std::collections::HashMap::new();
    for (interface_id, device_id, _) in physical {
        first_physical.entry(device_id).or_insert(interface_id);
    }
    Ok((requested.into_iter().collect(), first_physical))
}

/// 写入一条 active IP 明细：唯一索引冲突由调用方按各自文案映射。
pub(crate) async fn insert_active_ip(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    interface_id: Uuid,
    subnet_id: Uuid,
    ip_address: &str,
    ip_version: i16,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO interface_ips (id, device_interface_id, subnet_id, ip_address, ip_version, status, last_seen, created_at, updated_at)
         VALUES ($1, $2, $3, CAST($4 AS INET), $5, $6, $7, $8, $9)",
    )
    .bind(id)
    .bind(interface_id)
    .bind(subnet_id)
    .bind(ip_address)
    .bind(ip_version)
    .bind("active")
    .bind(now)
    .bind(now)
    .bind(now)
    .execute(conn)
    .await
    .map(|_| ())
}

/// IP 与子网一致性校验：ip_address 必须落在子网的同族 CIDR 内
///（PostgreSQL `<<=` 语义，跨族比较为 false），防止显式指定子网时
/// 把 IP 挂到不含它的网段。子网不存在或同族 CIDR 缺失时同样拒绝。
pub async fn validate_ip_in_subnet<'e, E>(
    executor: E,
    subnet_id: Uuid,
    ip_address: &str,
) -> Result<(), AppError>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let contained: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM network_cidrs
            WHERE id = $1
              AND ((ipv4_cidr IS NOT NULL AND CAST($2 AS INET) <<= ipv4_cidr::inet)
                OR (ipv6_cidr IS NOT NULL AND CAST($2 AS INET) <<= ipv6_cidr::inet))
        )",
    )
    .bind(subnet_id)
    .bind(ip_address)
    .fetch_one(executor)
    .await?;

    if !contained {
        return Err(AppError::Validation(msg("server.ip.not_in_subnet")));
    }

    Ok(())
}

/// 校验网卡 IP 的完整房间/子网归属链：网口 → 设备 → 房间，随后要求
/// `(房间, 子网)` 精确存在于 `room_networks`，且地址属于该子网 CIDR。
///
/// 房间未绑定任何网段、只绑定其他网段或所选子网未绑定到该房间都会被
/// 拒绝（失败关闭），不能退化为只检查 IP 与 CIDR。导入与资源 API 均可在
/// 同一事务的 `&mut PgConnection` 上调用；调用方负责补充表行错误上下文。
pub async fn validate_ip_room_binding(
    conn: &mut sqlx::PgConnection,
    interface_id: Uuid,
    subnet_id: Uuid,
    ip_address: &str,
) -> Result<(), AppError> {
    // 先给出统一的 IP 格式错误，避免非法文本在 CAST($n AS INET) 时
    // 变成数据库格式错误；地址族与 CIDR 的包含关系仍由 SQL 精确判定。
    foims_common::net::detect_ip_version(ip_address)?;

    let device_room: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT d.id, d.room_id \
         FROM device_interfaces di \
         JOIN devices d ON d.id = di.device_id \
         WHERE di.id = $1",
    )
    .bind(interface_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((device_id, room_id)) = device_room else {
        return Err(AppError::Validation(
            msg("server.ip.interface_invalid").with("interface_id", interface_id),
        ));
    };
    lock_device_room_for_ip_write(conn, device_id, room_id).await?;

    validate_network_in_room(&mut *conn, room_id, Some(subnet_id)).await?;
    validate_ip_in_subnet(&mut *conn, subnet_id, ip_address).await?;
    Ok(())
}

// 子网探测与 IP 比对

/// 按房间已绑定网段探测 IP 所属子网；探测不中返回 None。
///
/// 与设备保存/自动分配同一口径（`room_networks` 绑定 + 同族 CIDR `<<=`），
/// 避免各路径各自拼一遍包含判断。
pub(crate) async fn auto_subnet_in_room(
    conn: &mut PgConnection,
    room_id: Uuid,
    ip_address: &str,
) -> Result<Option<Uuid>, AppError> {
    crate::network::acquire_network_cidr_write_lock(conn).await?;
    lock_room_for_network_binding(conn, room_id).await?;
    sqlx::query_scalar(
        r"SELECT nc.id
          FROM room_networks rn
          JOIN network_cidrs nc ON rn.subnet_id = nc.id
          WHERE rn.room_id = $1
            AND (
                (nc.ipv4_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv4_cidr::inet)
                OR (nc.ipv6_cidr IS NOT NULL AND CAST($2 AS INET) <<= nc.ipv6_cidr::inet)
            )
          LIMIT 1",
    )
    .bind(room_id)
    .bind(ip_address)
    .fetch_optional(&mut *conn)
    .await
    .map_err(AppError::from)
}

/// 两个 IP 文本是否指向同一地址（忽略 PG INET 文本可能带的掩码后缀）。
pub(crate) fn same_ip(left: &str, right: &str) -> bool {
    use foims_common::net::parse_inet;
    match (parse_inet(left), parse_inet(right)) {
        (Some(a), Some(b)) => a == b,
        _ => left == right,
    }
}
