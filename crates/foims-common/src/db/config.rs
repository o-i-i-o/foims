//! 连接池容量、连接生命周期与查询超时配置。

use crate::config::DatabaseConfig;

#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout_secs: u64,
    pub idle_timeout_secs: u64,
    pub max_lifetime_secs: u64,
    pub test_before_acquire: bool,
    pub health_check_interval_secs: u64,
    pub query_timeout_secs: u64,
    pub leak_detection_threshold: f32,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections: 10,
            min_connections: 5,
            acquire_timeout_secs: 15,
            idle_timeout_secs: 60,
            max_lifetime_secs: 1800,
            test_before_acquire: true,
            health_check_interval_secs: 30,
            query_timeout_secs: 30,
            leak_detection_threshold: 0.9,
        }
    }
}

impl PoolConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.max_connections < 2 {
            // 初始化/导入任务可能持有一条连接等待独立操作，至少保留第二条
            // 供状态查询与锁等待使用，避免 max_connections=1 自行锁死。
            return Err("max_connections must be at least 2".to_string());
        }
        if self.min_connections > self.max_connections {
            return Err(format!(
                "min_connections ({}) must be less than or equal to max_connections ({})",
                self.min_connections, self.max_connections
            ));
        }
        if self.acquire_timeout_secs == 0 {
            return Err("acquire_timeout_secs must be greater than 0".to_string());
        }
        if self.idle_timeout_secs == 0 {
            return Err("idle_timeout_secs must be greater than 0".to_string());
        }
        if self.max_lifetime_secs == 0 {
            return Err("max_lifetime_secs must be greater than 0".to_string());
        }
        if self.max_lifetime_secs < self.idle_timeout_secs {
            return Err(format!(
                "max_lifetime_secs ({}) should be greater than or equal to idle_timeout_secs ({})",
                self.max_lifetime_secs, self.idle_timeout_secs
            ));
        }
        if self.query_timeout_secs == 0 {
            return Err("query_timeout_secs must be greater than 0".to_string());
        }
        if self.leak_detection_threshold <= 0.0 || self.leak_detection_threshold > 1.0 {
            return Err(format!(
                "leak_detection_threshold ({}) must be in range (0.0, 1.0]",
                self.leak_detection_threshold
            ));
        }
        Ok(())
    }
}

impl From<&DatabaseConfig> for PoolConfig {
    fn from(config: &DatabaseConfig) -> Self {
        Self {
            max_connections: config.max_connections,
            // 保持纯转换：不静默钳制 min；min > max 由 PoolConfig::validate 拒绝，
            // 避免配置错误被隐藏且校验分支对 From 入口不可达。
            min_connections: config.min_connections,
            acquire_timeout_secs: config.acquire_timeout_secs,
            idle_timeout_secs: config.idle_timeout_secs,
            max_lifetime_secs: config.max_lifetime_secs,
            test_before_acquire: true,
            health_check_interval_secs: config.health_check_interval_secs,
            query_timeout_secs: config.query_timeout_secs,
            leak_detection_threshold: 0.9,
        }
    }
}
