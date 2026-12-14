//! 建表总入口：按外键依赖顺序创建各表，随后建索引/视图/触发器。

mod agents;
mod cabinets;
mod cable_links;
mod device_interfaces;
mod device_inventory;
mod device_nics;
mod device_snmp;
mod device_templates;
mod devices;
mod element_layouts;
mod employees;
mod indexes;
mod interface_ips;
mod logs;
mod net_outlets;
mod network;
mod notifications;
mod org_templates;
mod organizations;
mod patch_panels;
mod revoked_tokens;
mod rooms;
mod snmp_events;
mod snmp_unknown_devices;
mod system;
mod topology;
mod triggers;
mod users;
mod views;
mod workstations;

pub async fn create_all_tables(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE EXTENSION IF NOT EXISTS \"uuid-ossp\"")
        .execute(pool)
        .await?;

    // 无外键依赖的基础表
    users::create(pool).await?;
    system::create(pool).await?;
    org_templates::create(pool).await?;
    device_templates::create(pool).await?;

    // 子网（network_regions → network_cidrs）
    network::create(pool).await?;

    // 组织（引用 org_templates、自引用）
    organizations::create(pool).await?;

    // 员工（引用 organizations）
    employees::create(pool).await?;

    // 房间（引用 organizations、network_cidrs）
    rooms::create(pool).await?;

    // 机柜/机位（引用 rooms → cabinets → positions）
    cabinets::create(pool).await?;

    // 工位（引用 rooms）
    workstations::create(pool).await?;

    // 布局元素（引用 rooms）
    element_layouts::create(pool).await?;

    // 设备（引用 workstations/positions/device_templates）
    devices::create(pool).await?;

    // SNMP 观测事件（引用 devices）：轮询/同步路径产出的事实源表
    snmp_events::create(pool).await?;

    // SNMP 未知设备登记（无外键）：识别未命中旁路 upsert，运维补品牌依据
    snmp_unknown_devices::create(pool).await?;

    // 设备网络侧清单/台账（引用 devices）：ENTITY/传感器/VLAN/CDP/LAG/PoE
    device_inventory::create(pool).await?;

    // 设备网卡（引用 devices，先于 device_interfaces 创建）
    device_nics::create(pool).await?;

    // 统一端口/网口（引用 devices 与 device_nics）
    device_interfaces::create(pool).await?;

    // 设备 SNMP 采集域：邻居/FDB/LLDP/MAC 认领绑定（引用 devices 与
    // device_interfaces，必须晚于 device_interfaces 创建）
    device_snmp::create(pool).await?;

    // 信息点（引用 rooms）
    net_outlets::create(pool).await?;

    // 配线架（引用 cabinets）
    patch_panels::create(pool).await?;

    // 物理链路（引用 net_outlets/patch_panels/device_interfaces 由触发器校验）
    cable_links::create(pool).await?;

    // IP（引用 device_interfaces/network_cidrs）
    interface_ips::create(pool).await?;

    // 拓扑（引用 devices/device_interfaces）
    topology::create(pool).await?;

    // 日志/令牌/通知（引用 users）
    logs::create(pool).await?;
    revoked_tokens::create(pool).await?;
    notifications::create(pool).await?;

    // 主机采集 Agent（device_id 引用 devices；history 引用 agents）
    agents::create(pool).await?;

    indexes::create(pool).await?;
    views::create(pool).await?;
    triggers::create(pool).await?;

    // 角色级超时配置（永久生效，所有新连接自动应用）
    sqlx::query("ALTER ROLE CURRENT_USER SET statement_timeout = '30s'")
        .execute(pool)
        .await?;
    sqlx::query("ALTER ROLE CURRENT_USER SET lock_timeout = '5s'")
        .execute(pool)
        .await?;

    Ok(())
}
