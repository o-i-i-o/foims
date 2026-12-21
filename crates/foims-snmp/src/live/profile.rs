//! 实时探测：识别（vendor::identify）+ 端口清单 + 行索引缓存初始化。
//!
//! 探测不包含资源组 OID 知识：
//! 识别返回 [`crate::vendor::Identity`]（含解析后的采集计划与平台能力），
//! 资源组候选在采集轮由 [`crate::collect::resource::ResourceReader`] 解释，
//! 首轮 walk 的候选/行索引写入 [`DeviceProfile::cache`] 跨轮复用。
//!
//! 探测失败（系统组无响应）返回 [`ProbeError`]；资源组候选缺失只降级为
//! 空读数，不影响设备纳入实时采集。IO 经 [`crate::core::SnmpReader`]
//! 抽象：生产为 async_snmp UDP 客户端，测试为内存 OID 快照。

use std::collections::BTreeMap;

use async_snmp::{Oid, Value};
use thiserror::Error;

use super::{DeviceProfile, PortMeta, is_live_if_type};
use crate::collect::resource::IndexCache;
use crate::core::{
    INTERFACE_NAME_MAX_CHARS, SnmpReader, clean_snmp_text, probe_oid_values,
    truncate_to_column_width,
};
use crate::vendor;
use crate::vendor::registry::RegistryError;

/// 探测失败：系统组无响应，或 profile 注册表在运行期不可用。
#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("设备系统组无响应: {0}")]
    SystemGroup(String),
    #[error("SNMP profile 注册表不可用: {0}")]
    Registry(#[from] RegistryError),
}

// OID 常量（公共 MIB；资源组 OID 全部由 profile 注册表声明）
use crate::core::oids::{
    if_descr, if_high_speed, if_name, if_oper_status, if_speed, if_type, sys_descr, sys_object_id,
};

// 探测入口

/// 设备识别单一入口（实时探测与趋势轮询共用）：静态双通道优先，全未命中
/// 时预取注册表探测 OID 走探测通道。识别失败回落 generic。
pub async fn identify_with_probe<R: SnmpReader>(
    reader: &R,
    object_id: Option<&Oid>,
    descr: Option<&str>,
) -> Result<vendor::Identity, RegistryError> {
    let identity = vendor::identify(object_id, descr, None)?;
    if identity.profile.id != vendor::registry::GENERIC_ID {
        return Ok(identity);
    }
    let registry = vendor::registry::registry()?;
    let probe_oids = registry.probe_oids();
    if probe_oids.is_empty() {
        return Ok(identity);
    }
    let values = probe_oid_values(reader, probe_oids).await;
    let lookup = |oid: &Oid| values.get(oid).cloned();
    let probed = vendor::identify(object_id, descr, Some(&lookup))?;
    if probed.profile.id != vendor::registry::GENERIC_ID {
        tracing::debug!("SNMP 探测通道识别 profile: {}", probed.profile.id);
        Ok(probed)
    } else {
        Ok(identity)
    }
}

/// 探测设备实时画像：系统组 GET + 识别 + 端口清单 walk。
///
/// 只读、无副作用；建议每 30 分钟或索引失效时重新调用一次。
pub async fn probe<R: SnmpReader>(reader: &R) -> Result<DeviceProfile, ProbeError> {
    // 系统组两个标量分别 GET：SNMPv1 下任一 OID 不存在会让整包 GET 报错，
    // 分开请求可保留另一字段继续识别；两者都无响应才判定不可达。
    let object_id = get_one(reader, sys_object_id())
        .await
        .and_then(|value| value.as_oid().cloned());
    let descr_value = get_one(reader, sys_descr()).await;
    let descr = descr_value
        .as_ref()
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if object_id.is_none() && descr.is_none() {
        return Err(ProbeError::SystemGroup("系统组 GET 无有效值".to_string()));
    }

    // 识别：先静态双通道（前缀/关键词/正则）；全未命中且注册表存在探测
    // 规则时，预取探测 OID 值后走探测通道（LibreNMS snmpget 语义，
    // 每探测周期仅此一次 GET 批）
    let identity = identify_with_probe(reader, object_id.as_ref(), descr).await?;

    let ports = discover_ports(reader).await;

    tracing::debug!(
        "SNMP 实时探测完成: profile={}, brand={}, platform={}, os_version={}, ports={}",
        identity.profile.id,
        identity.brand,
        identity.platform.unwrap_or("unknown"),
        identity.os_version.as_deref().unwrap_or("-"),
        ports.len()
    );

    Ok(DeviceProfile {
        identity,
        cache: IndexCache::new(),
        ports,
        // 实际采集口确定后由 LiveCollector 探测该口的 HC 计数器。
        use_hc: false,
    })
}

// 端口清单

/// 端口静态清单：ifName/ifDescr、ifType、ifHighSpeed/ifSpeed 与 ifOperStatus。
async fn discover_ports<R: SnmpReader>(reader: &R) -> Vec<PortMeta> {
    // 六列同属 ifTable/ifXTable，互不依赖：并发下发，避免串行 RTT 叠加
    let (names, descrs, types, high_speeds, speeds, opers) = tokio::join!(
        walk_column(reader, if_name()),
        walk_column(reader, if_descr()),
        walk_column(reader, if_type()),
        walk_column(reader, if_high_speed()),
        walk_column(reader, if_speed()),
        walk_column(reader, if_oper_status()),
    );

    let mut indexes: Vec<u32> = names
        .keys()
        .chain(descrs.keys())
        .copied()
        .filter(|idx| {
            types
                .get(idx)
                .and_then(Value::as_u32)
                .and_then(|t| i32::try_from(t).ok())
                .is_some_and(is_live_if_type)
        })
        .collect();
    indexes.sort_unstable();
    indexes.dedup();

    let ports: Vec<PortMeta> = indexes
        .into_iter()
        .map(|if_index| {
            // 名称口径与端口台账同步（device_interfaces.name）一致：
            // 优先 ifDescr、其次 ifName，截断到列宽，均缺失时以 if{ifIndex} 占位
            let name = descrs
                .get(&if_index)
                .and_then(Value::as_str)
                .and_then(|s| clean_snmp_text(Some(s)))
                .or_else(|| {
                    names
                        .get(&if_index)
                        .and_then(Value::as_str)
                        .and_then(|s| clean_snmp_text(Some(s)))
                })
                .map(|s| truncate_to_column_width(&s, INTERFACE_NAME_MAX_CHARS))
                .unwrap_or_else(|| format!("if{if_index}"));
            // 速率归一：ifSpeed 饱和值（Gauge32 4294967295）与 0 视为未知，
            // 与趋势路径共用同一口径
            let speed_bps = match high_speeds.get(&if_index).and_then(Value::as_u64) {
                Some(mbps) if mbps > 0 => Some(mbps.saturating_mul(1_000_000)),
                _ => speeds
                    .get(&if_index)
                    .and_then(Value::as_u64)
                    .and_then(crate::core::speed::normalize_if_speed_bps),
            };
            PortMeta {
                if_index,
                name,
                speed_bps,
                oper_up: opers.get(&if_index).and_then(Value::as_u32) == Some(1),
            }
        })
        .collect();
    // 端口上限截断在 LiveCollector::new 中执行（需先解析采集端口，
    // 保证配置端口不被截掉）
    ports
}

// 工具

/// walk 一列并返回 `行索引 → 值`（异常值跳过）。
///
/// 与资源解释器共用同一份单弧 walk 原语，避免两套实现的口径漂移。
pub(crate) async fn walk_column<R: SnmpReader>(reader: &R, base: Oid) -> BTreeMap<u32, Value> {
    crate::collect::resource::walk_indexed_column(reader, &base)
        .await
        .into_iter()
        .filter_map(|(mut index, value)| {
            // ifTable/ifXTable 列均为单段 ifIndex；复合后缀不属于这些列。
            (index.len() == 1).then(|| (index.remove(0), value))
        })
        .collect()
}

/// 定向 GET 单值（异常值视为缺失）。同样复用资源解释器原语。
pub(crate) async fn get_one<R: SnmpReader>(reader: &R, oid: Oid) -> Option<Value> {
    crate::collect::resource::get_one(reader, &oid).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_snmp::{Oid, Value, VarBind};

    /// 内存 OID 快照 mock：get 精确匹配，walk 返回子树（含子弧）。
    struct MockSnmpReader {
        data: Vec<(Oid, Value)>,
    }

    impl MockSnmpReader {
        fn new(data: Vec<(Oid, Value)>) -> Self {
            Self { data }
        }
    }

    impl SnmpReader for MockSnmpReader {
        async fn get_many(&self, oids: &[Oid]) -> Result<Vec<VarBind>, String> {
            oids.iter()
                .map(|oid| {
                    self.data
                        .iter()
                        .find(|(o, _)| o == oid)
                        .map(|(o, v)| VarBind::new(o.clone(), v.clone()))
                        .ok_or_else(|| "noSuchName".to_string())
                })
                .collect()
        }

        async fn get_many_classified(
            &self,
            oids: &[Oid],
        ) -> Result<Vec<VarBind>, crate::core::SnmpGetError> {
            self.get_many(oids)
                .await
                .map_err(crate::core::SnmpGetError::Transport)
        }

        async fn walk(&self, base: &Oid) -> Result<Vec<VarBind>, String> {
            Ok(self
                .data
                .iter()
                .filter(|(o, _)| o.starts_with(base))
                .map(|(o, v)| VarBind::new(o.clone(), v.clone()))
                .collect())
        }
    }

    fn oid(s: &str) -> Oid {
        Oid::parse(s).unwrap()
    }

    fn snmp_str(s: &str) -> Value {
        Value::from(s)
    }

    #[tokio::test]
    async fn 探测_华为设备_识别与端口() {
        let data = vec![
            (
                oid("1.3.6.1.2.1.1.2.0"),
                Value::ObjectIdentifier(oid("1.3.6.1.4.1.2011.2.23.1")),
            ),
            (
                oid("1.3.6.1.2.1.1.1.0"),
                snmp_str("Huawei S5720 Versatile Routing Platform Software"),
            ),
            // 端口：ifName/ifType/ifHighSpeed
            (oid("1.3.6.1.2.1.31.1.1.1.1.1"), snmp_str("GE0/0/1")),
            (oid("1.3.6.1.2.1.2.2.1.3.1"), Value::Integer(6)),
            (oid("1.3.6.1.2.1.31.1.1.1.15.1"), Value::Gauge32(1000)),
        ];
        let profile = probe(&MockSnmpReader::new(data)).await.unwrap();
        assert_eq!(profile.identity.profile.id, "yunshan");
        assert_eq!(profile.identity.brand, "Huawei");
        assert_eq!(profile.ports.len(), 1);
        assert_eq!(profile.ports[0].name, "GE0/0/1");
        // 识别结果携带解析后的采集计划（huawei 族链 + generic 兜底）
        let cpu = profile.identity.plan.family(crate::vendor::Family::Cpu);
        assert!(!cpu.candidates.is_empty());
    }

    #[tokio::test]
    async fn 探测_未知设备走generic兜底() {
        let data = vec![
            (
                oid("1.3.6.1.2.1.1.2.0"),
                Value::ObjectIdentifier(oid("1.3.6.1.4.1.99999.1")),
            ),
            (oid("1.3.6.1.2.1.1.1.0"), snmp_str("Some Generic Device")),
        ];
        let profile = probe(&MockSnmpReader::new(data)).await.unwrap();
        assert_eq!(profile.identity.profile.id, "generic");
        assert_eq!(profile.identity.brand, "generic");
    }

    #[tokio::test]
    async fn 探测_系统组无响应报错() {
        let result = probe(&MockSnmpReader::new(Vec::new())).await;
        assert!(matches!(result, Err(ProbeError::SystemGroup(_))));
    }

    #[tokio::test]
    async fn 探测_probe通道_预取值裁决() {
        // 静态证据全未命中 → 探测 OID 预取 → 命中 abbups
        let mut data = vec![
            (
                oid("1.3.6.1.2.1.1.2.0"),
                Value::ObjectIdentifier(oid("1.3.6.1.4.1.99998.1")),
            ),
            (oid("1.3.6.1.2.1.1.1.0"), snmp_str("Unknown Agent")),
        ];
        data.push((
            oid("1.3.6.1.4.1.53973.1.1.1.1.1.1.0"),
            snmp_str("ABB UPS agent v1"),
        ));
        let profile = probe(&MockSnmpReader::new(data)).await.unwrap();
        assert_eq!(profile.identity.profile.id, "abbups");
    }

    #[tokio::test]
    async fn 探测_ports截断与去重() {
        // 名称优先 ifDescr；ifType 过滤虚拟口与子接口
        let data = vec![
            (
                oid("1.3.6.1.2.1.1.2.0"),
                Value::ObjectIdentifier(oid("1.3.6.1.4.1.99999.1")),
            ),
            (oid("1.3.6.1.2.1.1.1.0"), snmp_str("Some Generic Device")),
            (oid("1.3.6.1.2.1.2.2.1.2.1"), snmp_str("GE0/0/1")),
            (oid("1.3.6.1.2.1.31.1.1.1.1.1"), snmp_str("Gi0/0/1")),
            (oid("1.3.6.1.2.1.2.2.1.2.2"), snmp_str("Vlan1")),
            (oid("1.3.6.1.2.1.2.2.1.2.3"), snmp_str("GE0/0/1.100")),
            (oid("1.3.6.1.2.1.2.2.1.3.1"), Value::Integer(6)),
            (oid("1.3.6.1.2.1.2.2.1.3.2"), Value::Integer(131)),
            (oid("1.3.6.1.2.1.2.2.1.3.3"), Value::Integer(53)),
        ];
        let profile = probe(&MockSnmpReader::new(data)).await.unwrap();
        assert_eq!(profile.ports.len(), 1);
        assert_eq!(profile.ports[0].name, "GE0/0/1");
    }
}
