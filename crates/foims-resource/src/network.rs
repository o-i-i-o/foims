//! 网络区域与网段管理。

use crate::helpers::{NETWORK_QUERY, parse_network_from_row};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use chrono::Utc;
use foims_auth::meta::{RequestMeta, log_op_best_effort};
use foims_common::AppError;
use foims_common::AppJson;
use foims_common::DbProvider;
use foims_common::dependencies::{DEPENDENCY_ITEM_LIMIT, DependencyItem, DependencyNode};
use foims_common::pagination::{Pagination, paged_response};
use foims_common::{log_error, log_info, msg};
use foims_models::{Network, NetworkCreate, NetworkRegion, NetworkUpdate};
use sqlx::{PgConnection, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;
use validator::Validate;

/// network_cidrs 唯一约束冲突（并发写入竞态触发 DB 兜底）→ 409，
/// 按约束名区分重名 / IPv4 / IPv6 网段冲突（db-schema-review R2）
fn map_network_unique_violation(e: sqlx::Error, name: &str) -> AppError {
    if let sqlx::Error::Database(db_err) = &e
        && db_err.is_unique_violation()
    {
        let constraint = db_err.constraint().unwrap_or_default();
        return if constraint.contains("ipv4") {
            AppError::Conflict(msg("server.network.ipv4_cidr_exists"))
        } else if constraint.contains("ipv6") {
            AppError::Conflict(msg("server.network.ipv6_cidr_exists"))
        } else {
            AppError::Conflict(msg("server.network.name_exists").with("name", name))
        };
    }
    AppError::from(e)
}

/// 网段/区域 CIDR 写路径咨询锁键（固定键：重叠校验是全局性的，
/// 需跨区域串行）
const NETWORK_CIDR_WRITE_ADVISORY_LOCK_KEY: i64 = 7_132_341_928_754_110;

/// 网段/区域 CIDR 写路径串行化：重叠校验（CIDR && CIDR）与「网段必须
/// 落在区域范围内」检查均无排他约束兜底，并发请求会基于各自快照同时
/// 通过检查。以固定键咨询锁互斥所有网段写（管理端低频操作，可接受）
pub async fn acquire_network_cidr_write_lock(conn: &mut PgConnection) -> Result<(), AppError> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(NETWORK_CIDR_WRITE_ADVISORY_LOCK_KEY)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

const NETWORK_REGION_QUERY: &str = r"SELECT id, name, description,
    (SELECT COALESCE(json_agg(text(d)), '[]') FROM unnest(ipv4_cidrs) AS d) as ipv4_cidrs,
    (SELECT COALESCE(json_agg(text(d)), '[]') FROM unnest(ipv6_cidrs) AS d) as ipv6_cidrs,
    created_at::TIMESTAMPTZ, updated_at::TIMESTAMPTZ
    FROM network_regions WHERE id = $1";

pub(super) async fn require_network_region(
    conn: &mut PgConnection,
    region_id: Uuid,
) -> Result<NetworkRegion, AppError> {
    sqlx::query_as::<_, NetworkRegion>(NETWORK_REGION_QUERY)
        .bind(region_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.network.region_not_found")))
}

async fn require_network(conn: &mut PgConnection, network_id: Uuid) -> Result<Network, AppError> {
    let row = sqlx::query(NETWORK_QUERY)
        .bind(network_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::NotFound(msg("server.network.not_found")))?;
    parse_network_from_row(&row)
}

/// 校验最终 CIDR 与其他网段不重叠（包含/被包含均视为冲突），
/// IPv4/IPv6 分别处理；始终排除当前网段自身。
async fn ensure_cidr_not_overlapping(
    conn: &mut PgConnection,
    ipv4: Option<&str>,
    ipv6: Option<&str>,
    network_id: Uuid,
) -> Result<(), AppError> {
    if let Some(cidr) = ipv4 {
        let overlap: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs \
             WHERE ipv4_cidr && CAST($1 AS CIDR) AND id != $2 LIMIT 1",
        )
        .bind(cidr)
        .bind(network_id)
        .fetch_optional(&mut *conn)
        .await?;
        if overlap.is_some() {
            return Err(AppError::Validation(msg("server.network.ipv4_cidr_exists")));
        }
    }
    if let Some(cidr) = ipv6 {
        let overlap: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs \
             WHERE ipv6_cidr && CAST($1 AS CIDR) AND id != $2 LIMIT 1",
        )
        .bind(cidr)
        .bind(network_id)
        .fetch_optional(&mut *conn)
        .await?;
        if overlap.is_some() {
            return Err(AppError::Validation(msg("server.network.ipv6_cidr_exists")));
        }
    }
    Ok(())
}

fn app_validation_error(error: validator::ValidationError) -> AppError {
    let key = error
        .message
        .map(|message| message.into_owned())
        .unwrap_or_else(|| error.code.to_string());
    AppError::Validation(msg(key))
}

fn validate_dns_state(
    dns: Option<&[String]>,
    validate_entries: fn(&[String]) -> Result<(), validator::ValidationError>,
) -> Result<(), AppError> {
    let Some(dns) = dns else {
        return Ok(());
    };
    foims_models::validate_dns_count(dns)
        .map_err(|_| AppError::Validation(msg("server.network.validation.dns_count")))?;
    validate_entries(dns).map_err(app_validation_error)
}

/// 校验最终行自身可离线判断的规则：CIDR/网关格式与地址族、至少一个
/// CIDR、网关属于同族 CIDR、DNS 族别与数量上限。
fn validate_network_fields(network: &Network) -> Result<(), AppError> {
    foims_models::validate_cidr_fields(
        network.ipv4_cidr.as_deref(),
        network.ipv6_cidr.as_deref(),
        network.ipv4_gateway.as_deref(),
        network.ipv6_gateway.as_deref(),
    )
    .map_err(app_validation_error)?;
    if network.ipv4_cidr.is_none() && network.ipv6_cidr.is_none() {
        return Err(AppError::Validation(msg("server.network.cidr_required")));
    }

    foims_common::net::validate_gateway_in_cidr(
        network.ipv4_gateway.as_deref(),
        network.ipv4_cidr.as_deref(),
        "ipv4",
    )?;
    foims_common::net::validate_gateway_in_cidr(
        network.ipv6_gateway.as_deref(),
        network.ipv6_cidr.as_deref(),
        "ipv6",
    )?;
    validate_dns_state(
        network.ipv4_dns.as_deref(),
        foims_models::validate_ipv4_dns_entries,
    )?;
    validate_dns_state(
        network.ipv6_dns.as_deref(),
        foims_models::validate_ipv6_dns_entries,
    )?;
    Ok(())
}

/// 校验网段在当前事务中的最终状态，供 create/update 与 CSV upsert 后共用。
///
/// 调用方必须在同一事务内、写入完成后调用；本函数只读取并返回校验结果，
/// 不自行提交或回滚。重叠与区域包含均以数据库中的最终行和区域配置为准，
/// 重叠检查排除 `network_id` 自身，存量 `interface_ips` 也必须仍属于其
/// 更新后的任一 CIDR。函数获取与 API 写路径相同的事务级咨询锁。
pub async fn validate_network_cidr_state(
    conn: &mut PgConnection,
    network_id: Uuid,
) -> Result<(), AppError> {
    acquire_network_cidr_write_lock(conn).await?;
    let network = require_network(conn, network_id).await?;

    validate_network_fields(&network)?;

    let region = require_network_region(conn, network.network_region_id).await?;
    let region_ipv4 = region.ipv4_cidrs.as_deref().unwrap_or_default();
    if let Some(cidr) = network.ipv4_cidr.as_deref()
        && !foims_common::net::cidr_belongs_to_region(cidr, region_ipv4)
    {
        return Err(AppError::Validation(msg(
            "server.network.ipv4_not_in_region",
        )));
    }
    let region_ipv6 = region.ipv6_cidrs.as_deref().unwrap_or_default();
    if let Some(cidr) = network.ipv6_cidr.as_deref()
        && !foims_common::net::cidr_belongs_to_region(cidr, region_ipv6)
    {
        return Err(AppError::Validation(msg(
            "server.network.ipv6_not_in_region",
        )));
    }

    ensure_cidr_not_overlapping(
        conn,
        network.ipv4_cidr.as_deref(),
        network.ipv6_cidr.as_deref(),
        network_id,
    )
    .await?;

    let outside_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM interface_ips \
         WHERE subnet_id = $1 \
         AND NOT ( \
             (CAST($2 AS CIDR) IS NOT NULL AND ip_address <<= CAST($2 AS CIDR)) \
             OR (CAST($3 AS CIDR) IS NOT NULL AND ip_address <<= CAST($3 AS CIDR)) \
         )",
    )
    .bind(network_id)
    .bind(network.ipv4_cidr.as_deref())
    .bind(network.ipv6_cidr.as_deref())
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| {
        log_error!("log.network.check_ips_outside_cidr_failed", error = e);
        AppError::Database(msg("server.network.check_ips_outside_cidr_failed"))
    })?;
    if outside_count > 0 {
        tracing::warn!(
            "网段 {} 的 CIDR 收缩后仍有 {} 个存量 IP 越界，拒绝更新",
            network_id,
            outside_count
        );
        return Err(AppError::Validation(
            msg("server.network.ips_outside_cidr").with("count", outside_count),
        ));
    }

    Ok(())
}

/// GET /api/resources/networks：分页获取网段（`search` 同时命中名称/描述/双栈
/// CIDR，`region_id` 非法值显式 400 而非静默忽略，排序白名单未命中回落
/// created_at DESC）。
pub async fn get_networks<P: DbProvider>(
    State(state): State<Arc<P>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let pagination = Pagination::from_query(&query);
    let page_size = pagination.page_size;
    let offset = pagination.offset;
    let search = query.get("search").cloned().unwrap_or_default();
    // 过滤参数非法 UUID 显式 400（与 options.rs/patch_panel.rs 口径一致），
    // 不再静默忽略退化为全量列表；空串视为未提供
    let region_id = match query.get("region_id") {
        Some(v) if !v.is_empty() => Some(Uuid::parse_str(v).map_err(|_| {
            AppError::Validation(msg("server.common.invalid_param").with("param", "region_id"))
        })?),
        _ => None,
    };

    let name_filter = query.get("name").cloned().unwrap_or_default();
    let network_region_filter = query.get("network_region").cloned().unwrap_or_default();
    let ipv4_filter = query.get("ipv4_cidr").cloned().unwrap_or_default();
    let ipv6_filter = query.get("ipv6_cidr").cloned().unwrap_or_default();

    let sort_by = query.get("sort_by").cloned().unwrap_or_default();
    let sort_order = query.get("sort_order").cloned().unwrap_or_default();

    // ORDER BY 白名单，未匹配时回落默认序，避免注入
    let order_clause = match (sort_by.as_str(), sort_order.as_str()) {
        ("name", "desc") => "ORDER BY n.name DESC, n.id DESC",
        ("name", _) => "ORDER BY n.name ASC, n.id ASC",
        ("network_region", "desc") => "ORDER BY nt.name DESC, n.name ASC, n.id ASC",
        ("network_region", _) => "ORDER BY nt.name ASC, n.name ASC, n.id ASC",
        ("ipv4_cidr", "desc") => "ORDER BY n.ipv4_cidr DESC, n.id DESC",
        ("ipv4_cidr", _) => "ORDER BY n.ipv4_cidr ASC, n.id ASC",
        ("ipv6_cidr", "desc") => "ORDER BY n.ipv6_cidr DESC, n.id DESC",
        ("ipv6_cidr", _) => "ORDER BY n.ipv6_cidr ASC, n.id ASC",
        ("created_at", "asc") => "ORDER BY n.created_at ASC, n.id ASC",
        _ => "ORDER BY n.created_at DESC, n.id DESC",
    };

    let has_filters = !search.is_empty()
        || region_id.is_some()
        || !name_filter.is_empty()
        || !network_region_filter.is_empty()
        || !ipv4_filter.is_empty()
        || !ipv6_filter.is_empty();

    /// 列表与计数查询共用同一套过滤条件：全部值经 push_bind 参数化，
    /// 不拼接用户输入原文
    fn push_network_filters(
        qb: &mut sqlx::QueryBuilder<sqlx::Postgres>,
        search: &str,
        region_id: Option<Uuid>,
        name_filter: &str,
        network_region_filter: &str,
        ipv4_filter: &str,
        ipv6_filter: &str,
    ) {
        if !search.is_empty() {
            let pattern = foims_common::net::escape_like(search);
            qb.push(" AND (n.name ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.description ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.ipv4_cidr::TEXT ILIKE ")
                .push_bind(&pattern)
                .push(" OR n.ipv6_cidr::TEXT ILIKE ")
                .push_bind(pattern)
                .push(")");
        }
        if let Some(rid) = region_id {
            qb.push(" AND n.network_region_id = ").push_bind(rid);
        }
        if !name_filter.is_empty() {
            qb.push(" AND n.name ILIKE ")
                .push_bind(foims_common::net::escape_like(name_filter));
        }
        if !network_region_filter.is_empty() {
            qb.push(" AND nt.name ILIKE ")
                .push_bind(foims_common::net::escape_like(network_region_filter));
        }
        if !ipv4_filter.is_empty() {
            qb.push(" AND n.ipv4_cidr::TEXT ILIKE ")
                .push_bind(foims_common::net::escape_like(ipv4_filter));
        }
        if !ipv6_filter.is_empty() {
            qb.push(" AND n.ipv6_cidr::TEXT ILIKE ")
                .push_bind(foims_common::net::escape_like(ipv6_filter));
        }
    }

    let total: i64 = if has_filters {
        let mut count_qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "SELECT COUNT(*) FROM network_cidrs n JOIN network_regions nt ON n.network_region_id = nt.id WHERE 1=1",
        );
        push_network_filters(
            &mut count_qb,
            &search,
            region_id,
            &name_filter,
            &network_region_filter,
            &ipv4_filter,
            &ipv6_filter,
        );
        count_qb
            .build_query_scalar::<i64>()
            .persistent(false)
            .fetch_one(&state.pool()?.get_conn())
            .await?
    } else {
        sqlx::query_scalar("SELECT COUNT(*) FROM network_cidrs")
            .fetch_one(&state.pool()?.get_conn())
            .await?
    };

    let networks: Vec<Network> = if has_filters {
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
               (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
               (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
               n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
               FROM network_cidrs n
               JOIN network_regions nt ON n.network_region_id = nt.id
               WHERE 1=1",
        );
        push_network_filters(
            &mut qb,
            &search,
            region_id,
            &name_filter,
            &network_region_filter,
            &ipv4_filter,
            &ipv6_filter,
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        qb.build()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?
            .into_iter()
            .map(|row| parse_network_from_row(&row))
            .collect::<Result<_, _>>()?
    } else {
        let mut qb = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
               (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
               (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
               n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
               FROM network_cidrs n
               JOIN network_regions nt ON n.network_region_id = nt.id",
        );
        qb.push(" ").push(order_clause);
        qb.push(" LIMIT ").push_bind(page_size);
        qb.push(" OFFSET ").push_bind(offset);
        qb.build()
            .persistent(false)
            .fetch_all(&state.pool()?.get_conn())
            .await?
            .into_iter()
            .map(|row| parse_network_from_row(&row))
            .collect::<Result<_, _>>()?
    };

    Ok(foims_common::ok_json(
        paged_response(networks, total, &pagination),
        "server.network.fetched",
    ))
}

/// POST /api/resources/networks：创建网段（事务 + 序列化写锁内完成区域存在性、
/// 同区域重名与精确 CIDR 冲突预检，INSERT 后按最终行校验格式、网关、DNS、
/// 区域包含与重叠；区域不存在 404、重名或 CIDR 唯一冲突 409、
/// CIDR 非法/越界/与既有段重叠 400）。
pub async fn create_network<P: DbProvider>(
    State(state): State<Arc<P>>,
    meta: RequestMeta,
    AppJson(req): AppJson<NetworkCreate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 区域加载、重名/重复 CIDR/重叠校验与写入包进同一事务：
    // 校验与 INSERT 原子生效，缩小并发创建重叠网段的窗口
    let mut tx = state.pool()?.get_conn().begin().await?;
    acquire_network_cidr_write_lock(&mut tx).await?;

    let network_region = require_network_region(&mut tx, req.network_region_id).await?;

    let full_network_name = req.name.clone();

    let existing_network = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM network_cidrs WHERE name = $1 AND network_region_id = $2",
    )
    .bind(&full_network_name)
    .bind(req.network_region_id)
    .fetch_optional(&mut *tx)
    .await?;

    if existing_network.is_some() {
        return Err(AppError::Conflict(msg("server.network.name_exists")));
    }

    // CIDR 格式、地址族、网关、区域包含与重叠在 INSERT 后由最终状态
    // 校验统一执行；此处只保留原有的精确 CIDR 409 冲突预检。
    let ipv4_cidr_val = req.ipv4_cidr.clone();
    let ipv6_cidr_val = req.ipv6_cidr.clone();

    if let Some(ref ipv4) = ipv4_cidr_val {
        let existing_ipv4: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM network_cidrs WHERE ipv4_cidr = CAST($1 AS CIDR)")
                .bind(ipv4)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| {
                    log_error!("log.network.check_ipv4_duplicate_failed", error = e);
                    AppError::Database(msg("server.network.check_ipv4_duplicate_failed"))
                })?;

        if existing_ipv4.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv4_cidr_exists")));
        }
    }

    if let Some(ref ipv6) = ipv6_cidr_val {
        let existing_ipv6: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM network_cidrs WHERE ipv6_cidr = CAST($1 AS CIDR)")
                .bind(ipv6)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| {
                    log_error!("log.network.check_ipv6_duplicate_failed", error = e);
                    AppError::Database(msg("server.network.check_ipv6_duplicate_failed"))
                })?;

        if existing_ipv6.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv6_cidr_exists")));
        }
    }

    let id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        "INSERT INTO network_cidrs (id, name, network_region_id, ipv4_cidr, ipv6_cidr, ipv4_gateway, ipv6_gateway, ipv4_dns, ipv6_dns, description, created_at, updated_at)
         VALUES ($1, $2, $3, CAST($4 AS CIDR), CAST($5 AS CIDR), CAST($6 AS INET), CAST($7 AS INET), $8::INET[], $9::INET[], $10, $11, $12)"
    )
    .bind(id)
    .bind(&full_network_name)
    .bind(req.network_region_id)
    .bind(&ipv4_cidr_val)
    .bind(&ipv6_cidr_val)
    .bind(&req.ipv4_gateway)
    .bind(&req.ipv6_gateway)
    .bind(&req.ipv4_dns)
    .bind(&req.ipv6_dns)
    .bind(&req.description)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| map_network_unique_violation(e, &full_network_name))?;

    validate_network_cidr_state(&mut tx, id).await?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": full_network_name.clone(),
        "network_region": network_region.name.clone(),
        "ipv4_cidr": ipv4_cidr_val,
        "ipv6_cidr": ipv6_cidr_val
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "create",
        "network",
        Some(&id),
        &details,
    )
    .await;
    log_info!("log.network.created", name = full_network_name, id = id);

    // req 在此之后不再使用，字段直接移动
    let network = Network {
        id,
        name: full_network_name,
        network_region_id: req.network_region_id,
        network_region: network_region.name,
        ipv4_cidr: ipv4_cidr_val,
        ipv6_cidr: ipv6_cidr_val,
        ipv4_gateway: req.ipv4_gateway,
        ipv6_gateway: req.ipv6_gateway,
        ipv4_dns: req.ipv4_dns,
        ipv6_dns: req.ipv6_dns,
        description: req.description,
        created_at: now,
        updated_at: now,
    };

    Ok(foims_common::ok_json(network, "server.network.created"))
}

/// GET /api/resources/networks/{id}：读取单个网段（网关与 DNS 由 SQL 侧
/// `host()` 去掩码/收敛为文本数组；不存在 404）。
pub async fn get_network<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let row = sqlx::query(
        r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, 
                  n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, 
                  host(n.ipv4_gateway), host(n.ipv6_gateway), 
                  (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
                  (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
                  n.description, 
                  n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ 
           FROM network_cidrs n 
           JOIN network_regions nt ON n.network_region_id = nt.id 
           WHERE n.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool()?.get_conn())
    .await?
    .ok_or_else(|| AppError::NotFound(msg("server.network.not_found")))?;

    let network = parse_network_from_row(&row)?;

    Ok(foims_common::ok_json(network, "server.network.fetched"))
}

/// PUT /api/resources/networks/{id}：更新网段（与创建共用最终状态校验；
/// CIDR/网关/DNS 等字段采用双层 Option——缺省不修改、null 清空、值设置新值。
/// 不存在或区域不存在 404、重名与精确 CIDR 冲突 409、越出区域 CIDR、
/// 重叠或存量 IP 越界 400）。
pub async fn update_network<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
    AppJson(req): AppJson<NetworkUpdate>,
) -> Result<Response, AppError> {
    req.validate()?;

    // 存在性/区域/重名/重复 CIDR/重叠/越界校验与写入包进同一事务：
    // 各项校验与 UPDATE 原子生效，缩小并发创建重叠网段的窗口
    let mut tx = state.pool()?.get_conn().begin().await?;
    acquire_network_cidr_write_lock(&mut tx).await?;

    let existing_network =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_cidrs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_network.is_none() {
        return Err(AppError::NotFound(msg("server.network.not_found")));
    }

    let now = Utc::now();

    let row = sqlx::query(
        r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
           (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
           (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
           n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
           FROM network_cidrs n
           JOIN network_regions nt ON n.network_region_id = nt.id
           WHERE n.id = $1"
    ).bind(id)
    .fetch_one(&mut *tx).await?;
    let current_network = parse_network_from_row(&row)?;

    let full_network_name = match &req.name {
        Some(new_name) => new_name.clone(),
        None => current_network.name.clone(),
    };

    // 最终生效的区域：请求指定时为目标区域，否则沿用现值
    let network_region_id: Uuid = req
        .network_region_id
        .unwrap_or(current_network.network_region_id);

    // 即使只改区域名称以外的字段，也先确认目标区域存在；最终归属由更新后的
    // 共享状态校验复核。
    require_network_region(&mut tx, network_region_id).await?;

    let existing_network = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM network_cidrs WHERE name = $1 AND network_region_id = $2 AND id != $3",
    )
    .bind(&full_network_name)
    .bind(network_region_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;

    if existing_network.is_some() {
        return Err(AppError::Conflict(msg("server.network.name_exists")));
    }

    // 双层 Option 解引用：Some(Some(v)) 提交新值；Some(None) 表示清空；
    // 外层 None 表示不修改（ipv4/ipv6 同口径）
    let req_ipv4_cidr: Option<&str> = req.ipv4_cidr.as_ref().and_then(|o| o.as_deref());
    let req_ipv6_cidr: Option<&str> = req.ipv6_cidr.as_ref().and_then(|o| o.as_deref());

    // 精确 CIDR 冲突保留更新路径原有的 409 文案；格式、区域归属、网关、
    // 重叠与存量 IP 统一在 UPDATE 后按最终行校验。
    if let Some(ipv4) = req_ipv4_cidr {
        let existing_ipv4: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs WHERE ipv4_cidr = CAST($1 AS CIDR) AND id != $2",
        )
        .bind(ipv4)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            log_error!("log.network.check_ipv4_duplicate_failed", error = e);
            AppError::Database(msg("server.network.check_ipv4_duplicate_failed"))
        })?;

        if existing_ipv4.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv4_cidr_in_use")));
        }
    }

    if let Some(ipv6) = req_ipv6_cidr {
        let existing_ipv6: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM network_cidrs WHERE ipv6_cidr = CAST($1 AS CIDR) AND id != $2",
        )
        .bind(ipv6)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            log_error!("log.network.check_ipv6_duplicate_failed", error = e);
            AppError::Database(msg("server.network.check_ipv6_duplicate_failed"))
        })?;

        if existing_ipv6.is_some() {
            return Err(AppError::Conflict(msg("server.network.ipv6_cidr_in_use")));
        }
    }

    // 三态写入：ipv4_cidr/ipv4_gateway 为双层 Option——外层 Some 进 SET
    //（Some(None) 置 NULL，Some(Some(v)) 设新值），None 保留旧值
    sqlx::query(
        "UPDATE network_cidrs SET
         name = $1,
         network_region_id = COALESCE($2, network_region_id),
         ipv4_cidr = CASE WHEN $3::boolean THEN CAST($4 AS CIDR) ELSE ipv4_cidr END,
         ipv6_cidr = CASE WHEN $5::boolean THEN CAST($6 AS CIDR) ELSE ipv6_cidr END,
         ipv4_gateway = CASE WHEN $7::boolean THEN CAST($8 AS INET) ELSE ipv4_gateway END,
         ipv6_gateway = CASE WHEN $9::boolean THEN CAST($10 AS INET) ELSE ipv6_gateway END,
         ipv4_dns = CASE WHEN $11::boolean THEN $12::INET[] ELSE ipv4_dns END,
         ipv6_dns = CASE WHEN $13::boolean THEN $14::INET[] ELSE ipv6_dns END,
         description = CASE WHEN $15::boolean THEN $16::text ELSE description END,
         updated_at = $17
         WHERE id = $18",
    )
    .bind(&full_network_name)
    .bind(req.network_region_id)
    .bind(req.ipv4_cidr.is_some())
    .bind(req.ipv4_cidr.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv6_cidr.is_some())
    .bind(req.ipv6_cidr.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv4_gateway.is_some())
    .bind(req.ipv4_gateway.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv6_gateway.is_some())
    .bind(req.ipv6_gateway.as_ref().and_then(|value| value.as_deref()))
    .bind(req.ipv4_dns.is_some())
    .bind(req.ipv4_dns.as_ref().and_then(|dns| dns.as_ref()))
    .bind(req.ipv6_dns.is_some())
    .bind(req.ipv6_dns.as_ref().and_then(|dns| dns.as_ref()))
    .bind(req.description.is_some())
    .bind(
        req.description
            .as_ref()
            .and_then(|description| description.as_deref()),
    )
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|e| map_network_unique_violation(e, &full_network_name))?;

    validate_network_cidr_state(&mut tx, id).await?;

    let row = sqlx::query(
        r"SELECT n.id, n.name, n.network_region_id, nt.name as network_region, n.ipv4_cidr::TEXT, n.ipv6_cidr::TEXT, host(n.ipv4_gateway), host(n.ipv6_gateway),
           (SELECT json_agg(host(d)) FROM unnest(n.ipv4_dns) AS d) as ipv4_dns,
           (SELECT json_agg(host(d)) FROM unnest(n.ipv6_dns) AS d) as ipv6_dns,
           n.description, n.created_at::TIMESTAMPTZ, n.updated_at::TIMESTAMPTZ
           FROM network_cidrs n
           JOIN network_regions nt ON n.network_region_id = nt.id
           WHERE n.id = $1"
    ).bind(id)
    .fetch_one(&mut *tx).await?;

    let network = parse_network_from_row(&row)?;

    tx.commit().await?;

    let details = serde_json::json!({
        "name": network.name,
        "network_region": network.network_region,
        "ipv4_cidr": network.ipv4_cidr,
        "ipv6_cidr": network.ipv6_cidr
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "update",
        "network",
        Some(&id),
        &details,
    )
    .await;
    log_info!("log.network.updated", name = network.name, id = id);

    Ok(foims_common::ok_json(network, "server.network.updated"))
}

/// DELETE /api/resources/networks/{id}：删除网段（计数检查与 DELETE 同事务，
/// 防止检查后被并发写入绕过；不存在 404，被 IP 明细或房间引用时 400）。
pub async fn delete_network<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
    meta: RequestMeta,
) -> Result<Response, AppError> {
    // 计数检查与 DELETE 放同一事务，避免检查后被并发写入绕过
    let mut tx = state.pool()?.get_conn().begin().await?;

    let existing_network =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM network_cidrs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;

    if existing_network.is_none() {
        return Err(AppError::NotFound(msg("server.network.not_found")));
    }

    let ip_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM interface_ips WHERE subnet_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if ip_count > 0 {
        return Err(AppError::Validation(msg("server.network.in_use_by_ip")));
    }

    let room_network_count: i64 =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM room_networks WHERE subnet_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

    if room_network_count > 0 {
        return Err(AppError::Validation(msg("server.network.in_use_by_room")));
    }

    // cabinet_network_count 检查已删除：cabinets 与 room_networks 仅经
    // rooms.room_id 间接关联，无直接外键，删除网段不会级联影响机柜，
    // 该分支为不可达死逻辑（room_network_count 已覆盖删除保护）

    sqlx::query("DELETE FROM network_cidrs WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let details = serde_json::json!({
        "subnet_id": id.to_string()
    });
    log_op_best_effort(
        &state.pool()?.get_conn(),
        &meta,
        "delete",
        "network",
        Some(&id),
        &details,
    )
    .await;
    log_info!("log.network.deleted", id = id);

    Ok(foims_common::ok_json((), "server.network.deleted"))
}

/// GET /api/resources/networks/{id}/dependencies：删除网段前的关联资源预检
/// （网段不存在 404；返回空数组表示无关联资源，可直接删除）。
/// 拦截口径与 delete_network 一致：IP 明细与房间绑定。
pub async fn get_network_dependencies<P: DbProvider>(
    State(state): State<Arc<P>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let conn = state.pool()?.get_conn();

    let network_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM network_cidrs WHERE id = $1)")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    if !network_exists {
        return Err(AppError::NotFound(msg("server.network.not_found")));
    }

    // IP 明细：总数 + 抽样，明细标签 `IP @ 设备名`（与连线端点标签约定一致）
    let ip_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM interface_ips WHERE subnet_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let ips: Vec<DependencyItem> = sqlx::query(
        "SELECT ip_address || ' @ ' || device_name AS name \
         FROM ip_with_details WHERE subnet_id = $1 ORDER BY ip_address LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: Vec::new(),
    })
    .collect();

    // 绑定该网段的房间：总数 + 名称抽样
    let room_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM room_networks WHERE subnet_id = $1")
            .bind(id)
            .fetch_one(&conn)
            .await?;
    let rooms: Vec<DependencyItem> = sqlx::query(
        "SELECT r.name FROM room_networks rn \
         JOIN rooms r ON rn.room_id = r.id \
         WHERE rn.subnet_id = $1 ORDER BY r.name LIMIT $2",
    )
    .bind(id)
    .bind(DEPENDENCY_ITEM_LIMIT)
    .fetch_all(&conn)
    .await?
    .into_iter()
    .map(|row| DependencyItem {
        name: row.get("name"),
        children: Vec::new(),
    })
    .collect();

    let nodes: Vec<DependencyNode> = [
        DependencyNode {
            kind: "interface_ip".to_string(),
            count: ip_count,
            items: ips,
        },
        DependencyNode {
            kind: "room".to_string(),
            count: room_count,
            items: rooms,
        },
    ]
    .into_iter()
    .filter(|node| node.count > 0)
    .collect();

    Ok(foims_common::ok_json(
        nodes,
        "server.dependencies.retrieved",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn valid_network() -> Network {
        Network {
            id: Uuid::new_v4(),
            name: "办公网".to_string(),
            network_region_id: Uuid::new_v4(),
            network_region: "办公区".to_string(),
            ipv4_cidr: Some("10.1.0.0/24".to_string()),
            ipv6_cidr: Some("2001:db8:1::/64".to_string()),
            ipv4_gateway: Some("10.1.0.254".to_string()),
            ipv6_gateway: Some("2001:db8:1::1".to_string()),
            ipv4_dns: Some(vec!["223.5.5.5".to_string(), "1.1.1.1".to_string()]),
            ipv6_dns: Some(vec!["2400:3200::1".to_string()]),
            description: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn validation_key(network: &Network) -> String {
        validate_network_fields(network)
            .err()
            .unwrap_or_else(|| panic!("非法最终行应被拒绝"))
            .message()
            .key()
            .to_string()
    }

    #[test]
    fn final_state_accepts_valid_dual_stack_and_empty_dns() {
        let mut network = valid_network();
        assert!(validate_network_fields(&network).is_ok());
        network.ipv4_dns = Some(Vec::new());
        network.ipv6_dns = None;
        assert!(validate_network_fields(&network).is_ok());
    }

    #[test]
    fn final_state_rejects_missing_both_cidrs() {
        let mut network = valid_network();
        network.ipv4_cidr = None;
        network.ipv6_cidr = None;
        assert_eq!(validation_key(&network), "server.network.cidr_required");
    }

    #[test]
    fn final_state_rejects_wrong_family_cidr_and_gateway() {
        let mut network = valid_network();
        network.ipv4_cidr = Some("2001:db8:2::/64".to_string());
        assert_eq!(
            validation_key(&network),
            "server.network.validation.cidr_format"
        );

        let mut network = valid_network();
        network.ipv4_gateway = Some("2001:db8:1::1".to_string());
        assert_eq!(
            validation_key(&network),
            "server.network.validation.gateway_format"
        );
    }

    #[test]
    fn final_state_rejects_outside_gateway_and_missing_family_cidr() {
        let mut network = valid_network();
        network.ipv4_gateway = Some("10.2.0.1".to_string());
        assert_eq!(
            validation_key(&network),
            "server.network.ipv4_gateway_not_in_cidr"
        );

        network = valid_network();
        network.ipv4_cidr = None;
        assert_eq!(
            validation_key(&network),
            "server.network.ipv4_gateway_requires_cidr"
        );
    }

    #[test]
    fn final_state_rejects_wrong_family_dns_and_more_than_five_servers() {
        let mut network = valid_network();
        network.ipv4_dns = Some(vec!["2400:3200::1".to_string()]);
        assert_eq!(
            validation_key(&network),
            "server.network.validation.dns_invalid"
        );

        let mut network = valid_network();
        network.ipv6_dns = Some(vec!["1.1.1.1".to_string()]);
        assert_eq!(
            validation_key(&network),
            "server.network.validation.dns_invalid"
        );

        let mut network = valid_network();
        network.ipv4_dns = Some(
            (1..=6)
                .map(|last| format!("8.8.8.{last}"))
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            validation_key(&network),
            "server.network.validation.dns_count"
        );
    }
}
