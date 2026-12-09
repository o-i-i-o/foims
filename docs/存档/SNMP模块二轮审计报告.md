# foims-snmp 审计报告（第一轮：逻辑缺陷；第二轮：冗余代码、冗余业务逻辑、不必要回退与硬编码 OID）

- 审计范围：`crates/foims-snmp` 全 crate（约 12,400 行）+ 下游 `foims-agent-service`、`foims-resource` 中的跨 crate 重复实现。
- 审计方法：分模块并行全量通读 + 全仓 Grep 交叉验证（"无调用点"结论均已验证，含 tests 与下游 crate），关键 OID 结论经 oid-base/oidref 等权威 MIB 库比对，部分结论核对 async-snmp 0.18.1 库源码佐证。
- 依据规范：AGENTS.md「每个回退逻辑需评估，禁止惯性保留无效旧代码；v1.0.0 前禁止保留冗余兼容逻辑」。
- **核实说明（2026-12-02）**：本报告已逐条对照源码复核，OID 结论用 oidref 复核、`as_i32`/walk 异常语义对照 async-snmp 0.18.1 源码。核实结果：76 条中 75 条成立，1 条不成立（C-9），另有 2 处表述偏差、1 处修法遗漏（一-1），详见文末「三、代码核实结果」。

## 总览

| 轮次 | 维度 | 高及以上 | 中 | 低 | 合计 |
|------|------|----|----|----|------|
| 第一轮 | 逻辑缺陷（功能失效/数据错误/卡死） | 14 | 14 | 8 | 36 |
| 第二轮 | A 冗余代码 | 4 | 5 | 4 | 13 |
| 第二轮 | B 冗余业务逻辑 | 3 | 4 | 3 | 10 |
| 第二轮 | C 不必要回退 | 2 | 4 | 4 | 10 |
| 第二轮 | D 硬编码 OID/魔法数 | 2 | 2 | 3 | 7 |

最重要的问题集中在四处：**两个 MIB 表基址抄错导致 PoE/CDP 功能整体失效**（一-1/一-2）、**walk 双实现并存且口径相反**（二A-1）、**识别+探测流程跨 crate 双实现**（二A-2）、**ifTable/系统组 OID 十余处散落内联**（二D-1/D-2）。

---

# 第一轮：逻辑缺陷

## 致命：功能整体失效

| # | 位置 | 缺陷 |
|---|------|------|
| 1 | `collect/topology/poe.rs:34-42` | **PoE 表基址错误**。`pethPsePortTable` 实际是 `105.1.1.1`（Entry `.1`），代码写成 `105.1.3.1`——那是 `pethMainPseTable`（主电源表，单弧索引）。三列并集恒空，PoE 采集与断电事件永不出数（连模块头注释也写错）。修法：基址改 `105.1.1.1.{3,6,10}`。**核实补充（2026-12-02）**：实例 OID 为 11 弧前缀 + group + port = 13 弧，`poe.rs:65` 的 `arcs.len() >= 14` 会过滤掉全部行，须同步改为 `>= 13`，否则仅改基址仍零行 |
| 2 | `collect/topology/cdp.rs:25-28` | **CDP 表基址错误**。`cdpCacheTable` = `1.3.6.1.4.1.9.9.23.1.2.1.1`，代码写成 `23.1.1.1.1`（`cdpInterfaceEntry`，无列 4/6/7/8），walk 子树校验越界即终止 → CDP 邻居恒空。修法：基址改 `23.1.2.1.1.{4,6,7,8}` |
| 3 | `debug/mib.rs:171-178` | **MIB 符号标注失效**。`name_of` 仅点分精确匹配，而响应 OID 必带实例后缀（`.0`、`.idx`），永不相等 → name 恒为空串，排障功能形同虚设。修法：改最长前缀匹配 |

## 高：采集结果错误或卡死

| # | 位置 | 缺陷 |
|---|------|------|
| 4 | `collect/resource/mod.rs:531-555` | **定向采样 Error 不丢缓存 → 族永久死锁**。行实例失效（v1 noSuchName/行被删）时每轮 Error→中止→缓存保留→永不重发现（Empty 才丢缓存）。修法：`selection=Some` 遇 Error 也丢该族缓存 |
| 5 | cpu.rs:86 / temp.rs:54 / sensors.rs:83 / storage.rs:47 | **定向分支空读数返回 Ok**，驱动视为成功且缓存保留 → 该族每轮空读永不重发现（mem.rs 的 finish_sum 归 Empty 是正确做法）。修法：空读数返回 `Err(Empty)` |
| 6 | `collect/resource/mem.rs:250` | **百分比列用 `as_i32` 提取**，async-snmp 的 `as_i32` 只匹配 `Value::Integer`，Gauge32/UInteger32 百分比行被静默剔除 → total 缩水、使用率失真，与 transform.rs 的 `as_u64` 口径不一致 |
| 7 | `collect/topology/traffic.rs:307-329` | **`walk_all` 脱离统一降级链**：直连 `bulk_walk`，无探针/GETNEXT 兜底，v1 设备被直接拒绝 → 流量与核数静默为空；且失败时保留部分结果造成各列截断、字段错位，与 walk.rs"截断结果不可信"口径矛盾（同功能双实现） |
| 8 | `collect/metrics.rs:338-347` | **walk 失败被当"接口消失"批量误报 vanished**。一轮瞬时 ifTable walk 抖动返回空集，所有上轮 up 的接口都会收到假 down 事件。修法：空集时跳过 vanished 补报 |
| 9 | `vendor/identify.rs:357-363` | **双通道聚合"同品牌无条件前缀胜出"与注释意图相反**：描述词命中更细的 OS 级 profile 会被前缀的品牌级粗前缀截胡，采集计划退化。修法：同品牌时比较具体度（前缀弧长/层级）取更具体者 |
| 10 | `collect/topology/cdp.rs:68-80` | **cdpCacheAddress 二进制地址被 UTF-8 lossy 转乱码落库**。首字节是协议类型，需按 `cdpCacheAddressType` 拆协议转点分 IP |
| 11 | `collect/topology/lldp.rs:306-322` | **chassis/port ID 子类型共用同一映射表**，但两表枚举不同：机箱 networkAddress(5) 被当文本渲染乱码、端口 networkAddress(4) 被渲染成假 MAC |
| 12 | `collect/topology/lldp.rs:157-161` | **lldpRemTable 索引硬编码 TimeMark 弧**，不含 TimeFilter 的设备行仅 13 弧，全被 `len>=14` 丢弃 → 邻居表空。修法：按 13/14 双形态解析 |
| 13 | `live/collector.rs:276-309` | **v1 设备整块 GET 失败（块内任一 OID 缺失）→ 在线设备被误判离线并退避**。建议块失败回退 `get_many_tolerant` 逐 OID |
| 14 | `events/api.rs:76-80` | **批量插入共享同一 `occurred_at`**，列表 `ORDER BY occurred_at DESC` 无唯一次序键 → OFFSET 分页跨页重复/丢行。修法：追加 `, id DESC` |

## 中：数据失真或边界误判

| # | 位置 | 缺陷 |
|---|------|------|
| 15 | `collect/topology/arp.rs:339-344` | **未知 MAC 接管已登记 IP 时零事件**——最关键的接入违规场景不发 unknown_device/arp_added |
| 16 | `collect/topology/arp.rs:105-111` | `dot1qTpFdbTable` 首索引是 `dot1qFdbId` 而非 VLAN id（多数实现恰好相等但无保证）；同 MAC 多 VLAN 后写覆盖，归属不确定 |
| 17 | `collect/topology/arp.rs:21` | 华为 `Vlanif10` 缺 "vlanif" 前缀，VLAN 解析回退失效 |
| 18 | `collect/resource/sensors.rs:147-152` | OperStatus 列整体缺失时所有行被判"非 ok"剔除 → 整个 ENTITY-SENSOR 候选弃用 |
| 19 | `collect/topology/entity.rs:194-235` | 传感器值未按 `sensor_scale` 缩放（毫摄氏度差千倍）且输出无排序 |
| 20 | `collect/resource/storage.rs:118-131` | 无 used>total 钳制，usage_percent>100 可入库 |
| 21 | `collect/resource/transform.rs:45` | 温度只拦 `>200` 与 `=-127`，`<-273.15℃` 照单入库 |
| 22 | `collect/walk.rs:399-411` | 库层把异常值（NoSuchObject 等）当 walk 终止且不下发，`is_exception` 分支是死代码；异常提前终止与正常收齐在 foims 层不可区分 → 稀疏表静默丢行 |
| 23 | `vendor/identify.rs:193-198` | `is_platform_agent` 按整个企业号屏蔽（IBM/Oracle/VMware/Microsoft 既是 agent 也是硬件厂商号），这些企业下的 sysObjectID profile 永不命中 |
| 24 | `vendor/identify.rs:540` | `ProbeOp::Regex` 运行时 `Regex::new` 失败静默返回 false（每轮重编译），profile 写错正则永不命中且无报错 |
| 25 | `live/profile.rs:179-186` | 端口截断按 ifIndex 砍到 128 不保留目标口，`monitor_if` 被砍后静默回落首端口——**流量监控跑在错误端口上** |
| 26 | `events/mod.rs:147-200` | 抑制窗口"查询→过滤→插入"非原子，同设备并发任务双读各自落库重复通知 |
| 27 | `core/config.rs:68-78` | 探测 IP 选取 `ORDER BY created_at LIMIT 1` 无 tiebreaker，同事务插入时非确定 |
| 28 | `collect/sysinfo.rs:93-98` | extract_model 取"前两个含数字的词"，Linux 主机产出 `7.3.0-10-genericx86_64` 这类垃圾型号、Cisco 把版本号当型号 |

## 低

- `collect/metrics.rs:364-367`：detect_reboot 未防 sysUpTime 32 位回绕（约 497 天），长运行设备必误报重启
- `collect/resource/mem.rs:276-279`：标量总量列仅与索引 0 join，多行 percent 表总量偏小
- `collect/resource/sensors.rs:229-231`：状态映射命中非数值文本反而归 0（语义倒挂）
- `collect/topology/lag.rs:168-183`：成员归属不在 ifType==161 集合时静默丢弃，无告警
- `core/reader.rs:34-36`：walk 错误仅 debug 日志，空集与失败不可区分
- `debug.rs:86-94`：非法 op 校验后置于建连，不可达时误报 session_failed
- `handlers.rs:117-126`：注释称"凭据不落明文"，但 username 明文入日志
- `events/mod.rs:161-166`：抑制键含 detail 全文**成立**；但「macs 数组不排序」**不成立**——arp 冲突的 macs 在 emit 前已 `sort/dedup`，且全仓未启用 serde_json `preserve_order`，键序稳定。仅「键含 detail 全文」会在同事件字段结构化差异时导致重复通知（2026-12-02 核实）

**第一轮总体判断**：鉴权构造、IPv6 目标、降级链、回绕限幅等核心口径设计良好，但存在三类系统性问题——① 两个表的 MIB 基址抄错（#1/#2，纯功能失效）；② 定向采样/缓存生命周期在 Error 与 Empty 两态上处置不对称导致卡死（#4/#5）；③ `walk_all` 绕过统一降级链形成双实现口径分裂（#7/#8）。

---

# 第二轮：冗余代码、冗余业务逻辑、不必要回退与硬编码 OID

审计维度：A 冗余代码 / B 冗余业务逻辑 / C 不必要的回退保底 / D 硬编码 OID 与魔法数字。

## A. 冗余代码

### A-1（高）双 walk 实现并存，能力与口径分裂
- `collect/walk.rs:118` `walk_varbinds`：探针 + GetBulk(Cr10)→Cr2→GETNEXT 降级链 + 120s 预算 + warn 告警 +「截断结果不可信一律按失败」。
- `collect/topology/traffic.rs:307` `walk_all`：直连 `bulk_walk`，无探针/降级/预算，失败仅 `debug!` 静默吞掉并保留部分结果（列错位）。
- 调用方分裂：拓扑/debug 走 `walk_varbinds`（debug.rs:141、lldp.rs:21 等），流量/核数/SnmpReader 走 `walk_all`（traffic.rs:102,126、metrics.rs:431、core/reader.rs:35）。
- **建议**：`walk_all` 并入 `walk_varbinds` 体系，删直连分支（同时解决第一轮 #7/#8）。

### A-2（高）识别+探测流程跨 crate 双实现
- `foims-agent-service/src/snmp_poll.rs:550-582` `identify_device` 与 `foims-snmp/src/live/profile.rs:80-103` 逐行重复（identify→generic→预取 probe_oids→二次 identify），且失败口径分裂：前者 OID 解析失败 `panic!`，后者 error+skip。
- **建议**：下沉到 foims-snmp 单一入口，agent-service 仅调用。

### A-3（高）列 walk 三胞胎同构实现
- `cdp.rs:23-64` / `poe.rs:33-72` / `entity.rs:242-283`：列号→OID match + `client.walk` + 异常过滤 + 尾弧键映射，三份同构，且均绕过 `walk_varbinds`（丧失降级/预算能力）。
- **建议**：walk.rs 提通用 `walk_column_map(client, base, key_arcs)`，三处收敛。

### A-4（高）死代码：transform.rs `numeric`
- `collect/resource/transform.rs:92-97` `pub fn numeric` 全仓零调用点（temp.rs:44、sensors.rs:193/224/239 实际引用 mod.rs:476 的同名 `pub(super) numeric`）。已 Grep 验证。
- **建议**：删除；同一概念两个同名实现本身就违反「同一功能多实现」规范。

### A-5（中）死代码：`From<SwitchConfigError> for SnmpError`
- `core/config.rs:28-36`：全仓无转换点（所有调用方均在 AppError 上下文）。已 Grep 验证。`get_device_ip_address`、`SwitchConfigError` 的 pub 导出（lib.rs:21、core/mod.rs:25）也无下游使用者。
- **建议**：删该 From impl，收缩导出面。

### A-6（中）`Registry::plan()` 仅测试使用
- `vendor/registry.rs:496/540/654/669`、`vendor/mod.rs:44`，生产路径全走 `plan_or_generic`。
- **建议**：降 `#[cfg(test)]` 或 `pub(crate)`。

### A-7（中）`CUSTOM_FUNCTIONS` 整链休眠
- `vendor/registry.rs:33` 恒为空：全仓无注册函数、无内置 TOML 使用 `custom=`（仅测试与文档引用），`CandidateKind::Custom` 链路不可达。
- **建议**：v1.0.0 前删除或显式标注预留依据。

### A-8（中）假 VarBind 包裹 5 处
- device.rs:36、storage.rs:113、sensors.rs:42/227、mem.rs:150 用 `VarBind::new(oid, v)` 包裹后调 `varbind_text`，而该函数（mod.rs:461）只用 `vb.value`。
- **建议**：改为按 `&Value` 提取文本的函数签名。

### A-9（中）exec_column 三胞胎 / mem 求和重复
- cpu.rs:66-121 / sensors.rs:214-290 / temp.rs:39-102 同一骨架（定向 get_rows→filter_map、walk+缓存、标量 get_one），仅单值变换不同；mem.rs:230-306 与 309-383 求和主体约 25 行重复。
- **建议**：抽公共列执行器与共享求和函数。

### A-10（低）`normalize_mac` 纯转发别名
- `core/mod.rs:440`：仅转发 `foims_common::net::normalize_mac`，注释自称"历史调用点别名"，违反「v1.0.0 前禁止冗余兼容逻辑」。调用点：events/api.rs:166、arp.rs:345/482、foims-resource/device/mac.rs:19。
- **建议**：删别名，调用点直连 foims-common。

### A-11（低）其他死防御/小重复
- `resource/mod.rs:453-454`：`NoSuchObject | NoSuchInstance => None` 分支与 `is_exception()` 守卫重复（async-snmp 0.18.1 的 is_exception 已覆盖）。
- `resource/mod.rs:448`：`ExecArgs.cache: Option` 恒为 `Some`（唯一构造点 mod.rs:191，全仓无 `cache: None`），cpu.rs:166 的 `if let Some` 恒真。建议改 `&IndexCache` 直传。
- `lldp.rs:27-36`：`for_each` 的 Result 通道死代码——5 个闭包恒返 `Ok(())`，`?` 永不触发。
- `ports.rs:156-162` ↔ `vlan.rs:46-52`：bp_to_if 构造逐字重复。

### A-12（低）恒等字段
- `metrics.rs:155-158`：`DiskRow.device` 与 `mount` 同源同值恒等，JSON 输出两个恒等键。建议合并。

### A-13（低）导出面过宽
- `metrics.rs:42,46` `pub use` 导出 `IfaceCounters/NetRate/CpuCounters` 无外部具名使用；`collect/mod.rs:4-6` 的 walk/sysinfo/topology/resource 无外部使用者；`NET_SNMP_ENTERPRISE`（vendor/mod.rs:18）仅内部使用。建议降 `pub(crate)`。

## B. 冗余业务逻辑

### B-1（高）会话构造样板重复 14 处
- `Client::builder + construction_timeout + request_timeout + retry + connect` 出现在 core/mod.rs:462、debug.rs:73、collect/* 9 处、agent-service snmp_poll.rs:467 / live_poll.rs:589。
- **建议**：core 提统一 `open_session(params)`；顺带消除各处超时/重试口径漂移风险。

### B-2（高）接口名概念两种 OID 且命名误导
- lldp.rs:61 变量名 `if_name_oid` 实为 **ifDescr**(2.2.1.2)；arp.rs:33 用真 **ifName**(31.1.1.1.1)；cdp/poe/lag 注释均为 ifDescr。同一概念两种 OID + 错误命名。
- **建议**：统一 OID 或如实命名；随 D-1 集中常量解决。

### B-3（高）事件元数据三处平行 match
- events/mod.rs 的 `should_notify`(80)、`notification_body_key`(92)、`notify_event` params(224) 对同 5 类事件各维护一份，新增事件需改三处，漏改即静默丢通知。
- **建议**：合并为单张事件元数据表（常量驱动）。

### B-4（中）`SnmpParamsLegacy` 名不副实
- core/mod.rs:231：全仓仅此一个参数结构，无并存实现，"Legacy" 暗示的旧实现并不存在。
- **建议**：改名 `SnmpParams`。

### B-5（中）探测默认口径散落
- "v2c" 默认 4 处（core/mod.rs:151、handlers.rs:65/77、debug.rs:46）、port 161 默认 3 处、探测超时 5 秒双写（debug.rs:28 常量 vs handlers.rs:112 魔法数，注释互指"口径一致"却无共享来源）。
- **建议**：core 定义 `DEFAULT_PORT/DEFAULT_VERSION/PROBE_TIMEOUT` 常量。

### B-6（中）handlers 合并与 to_snmp_params_async 平行实现
- handlers.rs:54-86 九字段 `req.or(db)` 合并与 `DeviceForSnmp::to_snmp_params_async` 各写一份凭据组装。
- **建议**：抽共享构造辅助。

### B-7（中）定向/发现失败口径分裂（与第一轮 #5 同根源）
- 定向全空返回 `Ok(vec![])`（cpu.rs:90、sensors.rs:118、temp.rs:65、storage.rs:76），发现路径同等条件返回 `Err(Empty/Invalid)`。同一"候选失效"概念两种语义。

### B-8（中）"generic" 字面量 6 处
- registry.rs:26 已有私有 `GENERIC_ID`，unknown.rs:26、live/profile.rs:84/98、agent-service snmp_poll.rs:556/569 均写死字符串。
- **建议**：pub 化常量或加 `is_generic()`。

### B-9（低）test_snmp 硬编码中文 Ok 文案
- core/mod.rs:487-503 异常分支返回硬编码中文字符串，与 `SnmpError` 文档「文案一律 i18n key」口径分裂。
- **建议**：改 msg key（成功提示类 key）。

### B-10（低）跨 crate 复制与工具归属
- `get_device_ip_address` 在 foims-snmp/core/config.rs:64 与 foims-ipmi/core/config.rs:52 SQL 逐字相同；`truncate_to_column_width`（core/mod.rs:395）本质是通用列宽工具却放 snmp crate，且 `truncate_opt_to_column_width` 未从 lib.rs 导出（调用点走深层路径）。
- **建议**：提 foims-common。

## C. 不必要的回退/保底

### C-1（高）Probe 正则运行期编译且失败静默 false
- vendor/identify.rs:540：`Regex::new(...).is_ok_and(...)`——运行期每轮重编译、失败静默不命中，与 descr_regex 启动期编译（model.rs:697）口径不一致。现场 profile 正则写错则该 profile 永不命中且无任何报错。（与第一轮 #24 同根源）
- **建议**：`parse_probe` 期编译存 `Regex`，坏正则启动失败。

### C-2（高）plan_or_generic 双层不可达兜底
- vendor/registry.rs:60/107-110：generic 必有 plan（validate_and_resolve 为每条 profile 建链），第二层 `empty_plan()` 砍掉一层。同类：`parse_probe` 已校验 OID 但 Probe 只存 String，运行期两处再 parse 各备失败分支（vendor/model.rs:664）——Probe 应直接存 `Oid`。

### C-3（中）sensors 状态文本解析失败静默归 0.0
- sensors.rs:231：`text.parse::<f64>().unwrap_or(0.0)`，而 0 常是合法状态值，掩盖故障。同文件 :157-158 scale 缺失静默按 1:1、无效 scale `unwrap_or(1.0)` 无日志。
- **建议**：解析失败返回 None 走 Invalid；scale 缺失记 debug。

### C-4（中）Pick::Sum 退化 Max
- vendor/model.rs:1004 仍解析 `pick="sum"`，但 profiles 无使用且执行时静默变 Max——不可达分支 + 口径分裂。
- **建议**：删除解析或显式报错。

### C-5（中）arp.rs `simplify_ipv6` 不可达兜底
- arp.rs:292-296：`unwrap_or_else` 回退不可达（输入由 hex 拼接必可解析），惯性兜底。同类：lldp.rs:103-109 PortIdSubtype 整型列下 `as_bytes` 首字节回退基本不可达。

### C-6（中）metrics 磁盘 used 缺失回退 0
- metrics.rs:159-161：used 缺失按 0 计，total>0 时面板显示 0% 而非"缺失"。
- **建议**：used 缺失时整行丢弃。

### C-7（低）mem.rs 不可达解构分支
- mem.rs:41/233/312：dispatch（:19-31）已保证 kind，`else return Unsupported` 不可达。同类：`placeholder_column`（model.rs:970）不可达占位。

### C-8（低）cpu.rs skip 注释与实现不符
- cpu.rs:65 注释称"skip 仅 value 维度"但 exec_column 无 skip_hit 调用（已验证 CPU 候选现无 skip，属潜伏不一致）。temp.rs:77/storage.rs:115 均应用。建议补应用或改注释。

### C-9（低）vlan.rs Cisco 设备每轮白走华为表
- vlan.rs:106-115 厂商私有表回退本身是已评估的真实业务回退（合规）。**核实（2026-12-02）：该回退日志已是 `debug!`，原「每轮 log_warn、建议降 debug」不成立**；现存噪声仅来自辅助表 walk 失败日志。

### 正面结论（合规，建议保留）
- `get_many_tolerant` 批量退逐 OID（v1 noSuchName 依据 + debug 日志）、锁中毒兜底（core/mod.rs:92/101）、build_auth 半配置显式报错、generic"未知设备"降级（日志齐全、PlatformCaps::ALL 有注释依据）、vlan 厂商私有表回退、lag TTL 记忆、cdp/poe 列缺失降级——均为有依据、有留痕的合规回退。

## D. 硬编码 OID 与魔法数字

### D-1（高）ifTable/ifXTable 列 OID 十余处内联重复
- ifDescr 六处：lldp.rs:61、cdp.rs:103、poe.rs:135、lag.rs:102、ports.rs:127、live/profile.rs:44。
- ifName 两处：arp.rs:33、live/profile.rs:41。
- ifHCInOctets 等 ifXTable 双份：live/profile.rs:49-57（函数封装）与 collector.rs:235-263（裸 oid!）。
- 其他散落：lag.rs:102,108、cdp.rs:103、poe.rs:135、arp.rs:33、traffic.rs:102,126。
- **建议**：新建 `core/oids.rs`（或 oids 子模块）集中定义 ifTable/ifXTable/ifName/dot1q/entity/lldp/cdp/poe 各表基址与列，统一 `oid!` 宏风格（当前 resource 模块用裸数组 `Oid::new`、topology 用 `oid!`，构造风格也分裂）。集中化同时修复第一轮 #1/#2 的基址抄错。

### D-2（高）系统组 OID 多文件重复
- sysDescr `1.3.6.1.2.1.1.1.0` 四处：core/mod.rs:471、collect/sysinfo.rs:46、live/profile.rs:36、agent-service/snmp_poll.rs:514。
- sysObjectID 三处：sysinfo.rs:47、profile.rs:32、snmp_poll.rs:480。
- sysName 两处：sysinfo.rs:75、snmp_poll.rs:496。
- **建议**：随 D-1 一并集中，导出给 agent-service。

### D-3（中）entPhysicalName 三份
- sensors.rs:33（`PHYSICAL_NAME` 常量）、topology/entity.rs:96、entity.rs:204（`oid!` 宏）各写一份 `1.3.6.1.2.1.47.1.1.1.1.7`。
- **建议**：提 crate 内共享常量。

### D-4（中）表列基址以 match 内联 + 调用点裸列号
- poe.rs:34-42 match 内联基址、调用点传裸列号 3/6/10（poe.rs:140-142），语义全靠注释（且第一轮 #1 已证实该模式掩盖了基址抄错）；cpu.rs:131 UCD 基 OID `[1,3,6,1,4,1,2021,11]` 写在函数体（同文件 UCD_CPU_ARCS 已提 const，风格不一致）；metrics.rs:398,402（swap）、416-418（laLoad）内联。
- **建议**：统一「const 基址 + 具名列函数」模式。

### D-5（低）dot1d / dot1q OID 双份
- dot1dBasePortIfIndex：ports.rs:132 / vlan.rs:42；dot1qVlanStaticEgressPorts：ports.rs:134 / vlan.rs:57。

### D-6（低）WALK_MAX_REPETITIONS 两处定义值不同
- walk.rs:23 = 10（附华为丢包实测依据）vs traffic.rs:33 = 20（无探针/降级保护）。同一常量两个值、两个口径。
- **建议**：traffic 复用 walk.rs 常量（随 A-1 合并自然解决）。

### D-7（低）其他魔法数
- `"temp"` 契约词三处硬编码字面量（metrics.rs:178,205,285）；`1..=4094` VLAN 范围散落 vlan.rs:93/150、ports.rs:91/168；环回 ifType 24（traffic.rs:150,170）仅注释未提常量；`EVENT_INTERFACE_MAX_CHARS=100`（events/mod.rs:104）与建表 VARCHAR(100) 靠注释耦合，宜纳入 check.rs 校验；`PROFILE_DIRS`（registry.rs:23）与 `foims_common::CONFIG_PATHS` 仅注释级一致。

---

# 整改顺序（两轮合并）

1. **致命修复**（一行基址/几行改动即恢复功能）：第一轮 #1（PoE 基址 + 长度判断 `>=14`→`>=13`）、#2（CDP 基址）、#3（MIB 前缀匹配）。
2. **零风险清理**（随手可做）：第二轮 A-4/A-5/A-10/A-11/A-12/A-13 死代码与死导出删除；C-2/C-5/C-7 不可达兜底删除。
3. **采集可靠性修复**：第一轮 #4/#5（定向采样 Error/Empty 处置，连带二 B-7）、#8（vanished 误报）、#13（v1 误判离线）、#14（分页）、#22（稀疏表丢行）。
4. **常量集中化**（一轮机械改动）：新建 OID 常量模块收二 D-1~D-5，B-5/B-8/D-6/D-7 常量收敛；顺带修二 B-2（接口名 OID 统一）。
5. **双实现合并**（需回归验证）：二 A-1+B-1 walk 收敛与会话样板统一（连带解决一 #7）、A-2 识别流程下沉、A-3 列 walk 提通用函数、B-3 事件元数据合并。
6. **回退口径修正**：二 C-1 正则启动期编译（连带一 #24）、C-3/C-6 吞错改显式、一 #9（identify 聚合具体度比较）。
7. **数据校验补齐**：一 #6/#10/#11/#15/#18/#19/#20/#21/#28 等数据失真类逐项修。
8. **命名与归属**：二 B-4 改名、B-9 i18n 化、B-10 工具移 foims-common（涉及下游 crate，改动面大，可最后做）。

---

# 三、代码核实结果（2026-12-02）

- 核实方法：按模块对照源码全量复核；OID 结论用 oidref/RFC MIB 复核；`as_i32` 语义与 walk 异常终止行为对照 async-snmp 0.18.1 源码确认。
- 核查结论：两轮共 76 条，**75 条成立、1 条不成立（二 C-9）、2 处表述需修订、1 处修法遗漏（一-1）**。

## 3.1 逐项状态

| 范围 | 条目 | 状态 |
|------|------|------|
| 第一轮 | 致命 #1 | 成立；**修法需补 `arcs.len() >= 14` → `>= 13`**（见 3.3） |
| 第一轮 | 致命 #2、#3 | 成立 |
| 第一轮 | 高 #4～#14 | 全部成立 |
| 第一轮 | 中 #15～#28 | 全部成立 |
| 第一轮 | 低（8 条） | 7 条成立；#8「抑制键含 detail + macs 不排序」部分不成立（见 3.3） |
| 第二轮 | A-1～A-13 | 全部成立 |
| 第二轮 | B-1～B-10 | 全部成立 |
| 第二轮 | C-1～C-8 | 全部成立 |
| 第二轮 | C-9 | **不成立**：回退日志已是 `debug!`，非 `log_warn`（见 3.3） |
| 第二轮 | D-1～D-7 | 全部成立 |

## 3.2 关键证据摘录

- 一-1：`poe.rs` 基址为 `105.1.3.1.{3,6,10}`；oidref 证实 `pethPsePortEntry=105.1.1.1`、`pethPsePortAdminEnable=105.1.1.1.3`，`105.1.3.1` 确为 `pethMainPseTable`。**另：正确实例 OID 为 13 弧，代码 `>=14` 同样会丢行。**
- 一-2：`cdp.rs` 用 `23.1.1.1.1`；oidref 证实 `cdpCacheTable=1.3.6.1.4.1.9.9.23.1.2.1`。改为 `23.1.2.1.1` 后，现有 `>=15` 判断匹配 16 弧实例。
- 一-3：`debug/mib.rs` `name_of` 为全等匹配，而调用方传入带实例后缀的 OID，name 恒空。
- 一-4/5：`resource/mod.rs` 的 `on_failure(Error)` 不丢缓存；cpu/temp/sensors/storage 定向空读返回 `Ok`，仅 mem 的 `finish_sum` 归 `Empty`。
- 一-6：`mem.rs` 百分比列用 `as_i32`；async-snmp `Value::as_i32` 仅匹配 `Integer`，Gauge32/UInteger32 被剔除。
- 一-7/8、二 A-1/D-6：`traffic.rs` 的 `walk_all` 直连 `bulk_walk`（max_rep=20），无探针/降级/预算，失败仅 `debug!` 并保留半表；`metrics.rs` vanish 判定未对空集短路。
- 一-9/23/24、二 C-1：`identify.rs` 同品牌聚合无条件取前缀；`is_platform_agent` 屏蔽整企业号；Probe 正则运行期 `Regex::new` 失败静默 false。
- 一-22：async-snmp `client/walk.rs` 对任一 exception 直接 `Done` 终止且不下发，`foims-snmp` 的 `is_exception` 分支为死代码。
- 一-25：`live/profile.rs` 按 ifIndex 截断 128；`live/collector.rs` 目标口被截后回落首端口。
- 二 A-2：`foims-agent-service/snmp_poll.rs` 的 `identify_device` 与 `live/profile.rs` 重复，且前者 OID 解析失败 `panic!`。
- 二 C-2：`Probe.oid` 存 `String`，`parse_probe` 期已校验但运行期两处再解析；`plan_or_generic` 的 `empty_plan()` 不可达。
- 二 C-4：`model.rs` 仍解析 `pick="sum"`，执行时在 `resource/mod.rs` 退化为 Max。
- 二 B-10：`foims-snmp/core/config.rs` 与 `foims-ipmi/core/config.rs` 的探测 IP 查询 SQL 逐字相同。

## 3.3 核实发现需修订之处

1. **一-1 修法遗漏**：除基址改 `105.1.1.1.{3,6,10}`，还必须把 `poe.rs:65` 的 `arcs.len() >= 14` 改为 `>= 13`；否则基址修对后仍会因长度判断过滤掉全部 13 弧实例行。整改顺序第 1 条已同步。
2. **二 C-9 不成立**：`vlan.rs` 厂商私有表回退处已经是 `debug!`，原「每轮 `log_warn`、建议降 debug」与代码不符；现存噪声仅来自辅助表 walk 失败日志。
3. **一-低-#8 部分不成立**：arp 冲突的 macs 在 emit 前已 `sort/dedup`，且全仓未启用 serde_json `preserve_order`，键序稳定；仅「抑制键含 detail 全文」成立（同事件字段结构差异时会重复通知）。
4. **一-12 的“无 TimeMark 设备仅 13 弧”属现场推断**：代码只能确认硬编码了 14 弧与固定下标（12/13），无法从静态代码证明某些设备会省略 TimeMark，需现场抓包验证。

> 说明：本次核实为静态代码复核，未连接真实设备；涉及具体厂商设备行为（一-12、一-13、一-25 等）的结论仍需实验室回归确认。
