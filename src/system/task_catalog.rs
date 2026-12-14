//! 定时任务类型目录与配置校验。
//!
//! 这是任务类型、创建权限、默认调度参数和配置字段的唯一事实源。
//! HTTP 写入与任务执行器共用这里的解析规则，前端通过只读接口获取表单元数据。

use foims_common::msg;
use serde::Serialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// 台账同步支持的八段；顺序也是实际执行顺序。
pub const INVENTORY_SECTIONS: [&str; 8] = [
    "ports", "vlans", "lag", "poe", "cdp", "lldp", "entities", "stp",
];

/// 允许通过任务管理接口创建的类型；其余类型只由启动播种为内置任务。
const USER_CREATABLE_TYPES: &[&str] = &[
    "backup",
    "token_cleanup",
    "log_cleanup",
    "mac_sync",
    "ip_status_sync",
];

/// 调度器已注册的全部任务类型。
const TASK_TYPES: &[&str] = &[
    "backup",
    "token_cleanup",
    "log_cleanup",
    "mac_sync",
    "ip_status_sync",
    "password_expiry_sync",
    "agent_offline",
    "agent_history_cleanup",
    "agent_snmp_poll",
    "agent_ipmi_poll",
    "agent_metrics_rollup",
    "snmp_inventory_sync",
];

/// 任务专属表单形态，前端据此渲染字段而不是复制类型判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TaskConfigForm {
    None,
    Days,
    MacSync,
    Inventory,
    Interval,
}

/// 任务类型元数据（GET /api/system/task-types）。
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(export)]
pub struct TaskTypeInfo {
    pub task_type: String,
    pub user_creatable: bool,
    pub config_form: TaskConfigForm,
    pub default_cron: String,
    pub default_config: Value,
    /// 仅台账同步非空，供前端渲染同步段复选框。
    pub inventory_sections: Vec<String>,
}

/// 启动播种定义；`name` 是稳定身份，不允许通过任务接口修改。
pub struct SystemTaskSeed<'a> {
    pub name: &'a str,
    pub task_type: &'a str,
    pub cron: &'a str,
    pub enabled: bool,
    pub config: Value,
}

fn invalid(param: &str) -> foims_common::AppMessage {
    msg("server.common.invalid_param").with("param", param)
}

fn config_form(task_type: &str) -> TaskConfigForm {
    match task_type {
        "log_cleanup" | "ip_status_sync" => TaskConfigForm::Days,
        "mac_sync" => TaskConfigForm::MacSync,
        "snmp_inventory_sync" => TaskConfigForm::Inventory,
        "agent_offline" | "agent_snmp_poll" | "agent_ipmi_poll" => TaskConfigForm::Interval,
        _ => TaskConfigForm::None,
    }
}

pub fn default_config(task_type: &str) -> Value {
    match task_type {
        "log_cleanup" | "ip_status_sync" => json!({ "days": 30 }),
        "mac_sync" => json!({}),
        "agent_offline" => json!({ "interval_secs": 60 }),
        "agent_snmp_poll" | "agent_ipmi_poll" => json!({ "interval_secs": 300 }),
        "snmp_inventory_sync" => json!({
            "jitter_secs": 90,
            "max_concurrency": 2,
            "sections": INVENTORY_SECTIONS,
        }),
        _ => json!({}),
    }
}

fn default_cron(task_type: &str) -> &'static str {
    match task_type {
        "backup" => "0 0 0 * * *",
        "token_cleanup" => "0 0 * * * *",
        "log_cleanup" | "ip_status_sync" => "0 30 3 * * *",
        "mac_sync" | "agent_snmp_poll" | "agent_ipmi_poll" => "0 */5 * * * *",
        "password_expiry_sync" => "0 20 * * * *",
        "agent_offline" => "0 * * * * *",
        "agent_history_cleanup" => "0 40 3 * * *",
        "agent_metrics_rollup" => "0 10 * * * *",
        "snmp_inventory_sync" => "0 0 * * * *",
        _ => "0 0 * * * *",
    }
}

pub fn task_type_infos() -> Vec<TaskTypeInfo> {
    TASK_TYPES
        .iter()
        .map(|task_type| TaskTypeInfo {
            task_type: (*task_type).to_string(),
            user_creatable: USER_CREATABLE_TYPES.contains(task_type),
            config_form: config_form(task_type),
            default_cron: default_cron(task_type).to_string(),
            default_config: default_config(task_type),
            inventory_sections: if *task_type == "snmp_inventory_sync" {
                INVENTORY_SECTIONS.map(str::to_string).to_vec()
            } else {
                Vec::new()
            },
        })
        .collect()
}

/// 任务类型校验范围：用户写入只允许可创建类型，启动/内部核对覆盖全部注册类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskTypeScope {
    UserCreatable,
    AllRegistered,
}

/// 校验创建或更新后的任务类型；用户写入还必须是允许自助创建的类型。
pub fn validate_task_type(
    task_type: &str,
    scope: TaskTypeScope,
) -> Result<(), foims_common::AppMessage> {
    let allowed: &[&str] = match scope {
        TaskTypeScope::UserCreatable => USER_CREATABLE_TYPES,
        TaskTypeScope::AllRegistered => TASK_TYPES,
    };
    if allowed.contains(&task_type) {
        Ok(())
    } else {
        Err(msg("server.task.type_unsupported")
            .with("task_type", task_type)
            .with("allowed", allowed.join(", ")))
    }
}

fn object_with_only<'a>(
    config: &'a Value,
    allowed: &[&str],
) -> Result<&'a Map<String, Value>, foims_common::AppMessage> {
    let object = config
        .as_object()
        .ok_or_else(|| invalid("config (must be a JSON object)"))?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid(&format!("config.{key} (unsupported field)")));
    }
    Ok(object)
}

fn bounded_u64(
    object: &Map<String, Value>,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, foims_common::AppMessage> {
    let value = match object.get(key) {
        None => default,
        Some(value) => value
            .as_u64()
            .filter(|value| *value >= min && *value <= max)
            .ok_or_else(|| invalid(&format!("{key} (integer in {min}..={max})")))?,
    };
    Ok(value)
}

#[derive(Debug, Clone)]
pub struct MacSyncConfig {
    pub device_ids: Vec<Uuid>,
    pub subnet_id: Option<Uuid>,
}

pub fn parse_mac_sync_config(config: &Value) -> Result<MacSyncConfig, foims_common::AppMessage> {
    let object = object_with_only(config, &["device_ids", "subnet_id"])?;
    let raw_ids = object
        .get("device_ids")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("device_ids (array of 1..=100 UUIDs)"))?;
    if raw_ids.is_empty() || raw_ids.len() > 100 {
        return Err(invalid("device_ids (array of 1..=100 UUIDs)"));
    }

    let mut device_ids = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let text = raw
            .as_str()
            .ok_or_else(|| invalid("device_ids (array of UUID strings)"))?;
        let id =
            Uuid::parse_str(text).map_err(|_| invalid("device_ids (array of UUID strings)"))?;
        if device_ids.contains(&id) {
            return Err(invalid("device_ids (duplicate UUID)"));
        }
        device_ids.push(id);
    }

    let subnet_id = match object.get("subnet_id") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| invalid("subnet_id (UUID string or omitted)"))?;
            Some(Uuid::parse_str(text).map_err(|_| invalid("subnet_id (UUID string or omitted)"))?)
        }
    };

    Ok(MacSyncConfig {
        device_ids,
        subnet_id,
    })
}

#[derive(Debug, Clone)]
pub struct InventoryTaskConfig {
    pub jitter_secs: u64,
    pub max_concurrency: usize,
    pub sections: Vec<String>,
}

pub fn parse_inventory_config(
    config: &Value,
) -> Result<InventoryTaskConfig, foims_common::AppMessage> {
    let object = object_with_only(config, &["jitter_secs", "max_concurrency", "sections"])?;
    // 周期唯一来源是 cron；抖动上限沿用旧配置的一小时上限，不与 cron 派生值比较。
    let jitter_secs = bounded_u64(object, "jitter_secs", 90, 0, 3600)?;
    let max_concurrency = bounded_u64(object, "max_concurrency", 2, 1, 64)?;
    let max_concurrency = usize::try_from(max_concurrency)
        .map_err(|_| invalid("max_concurrency (integer in 1..=64)"))?;

    let mut selected = vec![false; INVENTORY_SECTIONS.len()];
    if let Some(raw_sections) = object.get("sections") {
        let sections = raw_sections
            .as_array()
            .ok_or_else(|| invalid("sections (array of known section names)"))?;
        for raw in sections {
            let section = raw
                .as_str()
                .ok_or_else(|| invalid("sections (array of known section names)"))?;
            let Some(index) = INVENTORY_SECTIONS
                .iter()
                .position(|known| *known == section)
            else {
                return Err(invalid("sections (unknown section name)"));
            };
            if selected[index] {
                return Err(invalid("sections (duplicate section name)"));
            }
            selected[index] = true;
        }
    } else {
        selected.fill(true);
    }

    // 按固定执行顺序输出，避免同一配置因数组顺序产生不同 JSON。
    let sections = INVENTORY_SECTIONS
        .iter()
        .enumerate()
        .filter(|(index, _)| selected[*index])
        .map(|(_, section)| (*section).to_string())
        .collect();

    Ok(InventoryTaskConfig {
        jitter_secs,
        max_concurrency,
        sections,
    })
}

/// 校验并规范化最终 config。缺省的已知字段写入明确默认值，未知字段拒绝。
pub fn validate_task_config(
    task_type: &str,
    config: &Value,
) -> Result<Value, foims_common::AppMessage> {
    match config_form(task_type) {
        TaskConfigForm::None => {
            object_with_only(config, &[])?;
            Ok(json!({}))
        }
        TaskConfigForm::Days => {
            let object = object_with_only(config, &["days"])?;
            let days = if object.contains_key("days") {
                foims_common::db::parse_task_days_config(config)?
            } else {
                foims_common::db::DEFAULT_TASK_DAYS
            };
            Ok(json!({ "days": days }))
        }
        TaskConfigForm::MacSync => {
            let parsed = parse_mac_sync_config(config)?;
            let mut normalized = json!({ "device_ids": parsed.device_ids });
            if let Some(subnet_id) = parsed.subnet_id {
                normalized["subnet_id"] = json!(subnet_id);
            }
            Ok(normalized)
        }
        TaskConfigForm::Inventory => {
            let parsed = parse_inventory_config(config)?;
            Ok(json!({
                "jitter_secs": parsed.jitter_secs,
                "max_concurrency": parsed.max_concurrency,
                "sections": parsed.sections,
            }))
        }
        TaskConfigForm::Interval => {
            let object = object_with_only(config, &["interval_secs"])?;
            let default = default_config(task_type)["interval_secs"]
                .as_u64()
                .unwrap_or(300);
            let interval_secs = bounded_u64(object, "interval_secs", default, 60, 86400)?;
            Ok(json!({ "interval_secs": interval_secs }))
        }
    }
}

/// 首次启动或旧库补行使用的内置任务定义。
pub fn system_task_seeds() -> Vec<SystemTaskSeed<'static>> {
    vec![
        SystemTaskSeed {
            name: "system_backup",
            task_type: "backup",
            cron: default_cron("backup"),
            enabled: true,
            config: default_config("backup"),
        },
        SystemTaskSeed {
            name: "system_token_cleanup",
            task_type: "token_cleanup",
            cron: default_cron("token_cleanup"),
            enabled: true,
            config: default_config("token_cleanup"),
        },
        SystemTaskSeed {
            name: "system_ip_status_sync",
            task_type: "ip_status_sync",
            cron: default_cron("ip_status_sync"),
            enabled: true,
            config: default_config("ip_status_sync"),
        },
        SystemTaskSeed {
            name: "system_password_expiry_sync",
            task_type: "password_expiry_sync",
            cron: default_cron("password_expiry_sync"),
            enabled: true,
            config: default_config("password_expiry_sync"),
        },
        SystemTaskSeed {
            name: "system_agent_offline",
            task_type: "agent_offline",
            cron: default_cron("agent_offline"),
            enabled: true,
            config: default_config("agent_offline"),
        },
        SystemTaskSeed {
            name: "system_agent_history_cleanup",
            task_type: "agent_history_cleanup",
            cron: default_cron("agent_history_cleanup"),
            enabled: true,
            config: default_config("agent_history_cleanup"),
        },
        SystemTaskSeed {
            name: "system_agent_snmp_poll",
            task_type: "agent_snmp_poll",
            cron: default_cron("agent_snmp_poll"),
            enabled: true,
            config: default_config("agent_snmp_poll"),
        },
        SystemTaskSeed {
            name: "system_agent_ipmi_poll",
            task_type: "agent_ipmi_poll",
            cron: default_cron("agent_ipmi_poll"),
            enabled: true,
            config: default_config("agent_ipmi_poll"),
        },
        SystemTaskSeed {
            name: "system_agent_metrics_rollup",
            task_type: "agent_metrics_rollup",
            cron: default_cron("agent_metrics_rollup"),
            enabled: true,
            config: default_config("agent_metrics_rollup"),
        },
        SystemTaskSeed {
            name: "system_snmp_inventory_sync",
            task_type: "snmp_inventory_sync",
            cron: default_cron("snmp_inventory_sync"),
            // 旧版本总开关在 snmp.inventory 中；迁移后由管理员重新启用。
            enabled: false,
            config: default_config("snmp_inventory_sync"),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 台账配置_默认与八段顺序() {
        let parsed = parse_inventory_config(&json!({})).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed.jitter_secs, 90);
        assert_eq!(parsed.max_concurrency, 2);
        assert_eq!(parsed.sections, INVENTORY_SECTIONS.map(str::to_string));
    }

    #[test]
    fn 台账配置_空段合法_重复段和未知字段拒绝() {
        assert!(parse_inventory_config(&json!({"sections": []})).is_ok());
        assert!(parse_inventory_config(&json!({"sections": ["ports", "ports"]})).is_err());
        assert!(parse_inventory_config(&json!({"sections": ["unknown"]})).is_err());
        assert!(parse_inventory_config(&json!({"enabled": true})).is_err());
    }

    #[test]
    fn 台账配置_抖动和并发边界() {
        for invalid in [
            json!({"jitter_secs": 3601}),
            json!({"max_concurrency": 0}),
            json!({"max_concurrency": 65}),
            json!({"jitter_secs": "90"}),
        ] {
            assert!(parse_inventory_config(&invalid).is_err(), "{invalid}");
        }
        assert!(
            parse_inventory_config(&json!({"jitter_secs": 300, "max_concurrency": 64})).is_ok()
        );
    }

    #[test]
    fn mac配置_设备必填且校验_uuid与重复() {
        let id = Uuid::new_v4();
        assert!(parse_mac_sync_config(&json!({})).is_err());
        assert!(parse_mac_sync_config(&json!({"device_ids": []})).is_err());
        assert!(parse_mac_sync_config(&json!({"device_ids": [id, id]})).is_err());
        let parsed = parse_mac_sync_config(&json!({
            "device_ids": [id],
            "subnet_id": null
        }))
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(parsed.device_ids, vec![id]);
        assert_eq!(parsed.subnet_id, None);
    }

    #[test]
    fn 无参数任务拒绝未知字段_天数规范化() {
        assert!(validate_task_config("backup", &json!({})).is_ok());
        assert!(validate_task_config("backup", &json!({"days": 1})).is_err());
        assert_eq!(
            validate_task_config("log_cleanup", &json!({})).unwrap_or_else(|e| panic!("{e}")),
            json!({"days": 30})
        );
        assert!(validate_task_config("ip_status_sync", &json!({"days": 0})).is_err());
    }

    #[test]
    fn 创建权限仅开放五类_内置类型不可由用户创建() {
        for task_type in USER_CREATABLE_TYPES {
            assert!(validate_task_type(task_type, TaskTypeScope::UserCreatable).is_ok());
        }
        assert!(
            validate_task_type("snmp_inventory_sync", TaskTypeScope::UserCreatable).is_err()
        );
        assert!(validate_task_type("snmp_inventory_sync", TaskTypeScope::AllRegistered).is_ok());
        assert!(validate_task_type("not_registered", TaskTypeScope::AllRegistered).is_err());
    }
}
