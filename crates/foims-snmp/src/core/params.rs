//! SNMP 连接参数值对象。

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpParams {
    pub ip: String,
    pub port: i32,
    pub version: String,
    pub community: Option<String>,
    pub username: Option<String>,
    pub auth_proto: Option<String>,
    pub auth_pass: Option<String>,
    pub priv_proto: Option<String>,
    pub priv_pass: Option<String>,
    pub timeout_secs: u64,
    /// 最大重传次数（0 = 只发一次）；由 [`SnmpTuning`] 注入
    pub retries: u32,
}
