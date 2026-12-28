//! 应用配置：数据模型按设备/上报领域拆分，加载与持久化位于 [`load`]。

mod agent;
mod ipmi;
mod load;
mod model;
mod snmp;
mod state;

pub use agent::AgentConfig;
pub use ipmi::{IpmiConfig, IpmiLiveConfig};
pub use load::{
    CONFIG_PATHS, JWT_SECRET_PLACEHOLDER, get_config_file_path, get_config_path, parse_duration,
    update_toml_value,
};
pub use model::{
    Config, DatabaseConfig, I18nConfig, InitConfig, JwtConfig, ListenConfig, RateLimitConfig,
    ServerConfig,
};
pub use snmp::{
    SNMP_TRAP_STANDARD_PORT, SnmpConfig, SnmpLiveConfig, SnmpTrapCommunity, SnmpTrapConfig,
    SnmpTrapUsmUser, UNPRIVILEGED_PORT_MAX, UNPRIVILEGED_PORT_MIN, is_valid_agent_port,
    is_valid_trap_port,
};
pub use state::{ArcSwap, ConfigNotifier, SharedConfig};
