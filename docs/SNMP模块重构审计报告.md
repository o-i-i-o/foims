# SNMP 模块重构独立审计报告

- 审计对象：`crates/foims-snmp` 重构（方案文档 `docs/SNMP模块重构方案.md`，提交区间 `97a84da6..HEAD` 及其后续 Step5/Step6）
- 对照基准：`librenms/`（LibreNMS 源码快照，os_detection 825 个 yaml、os_discovery 718 个 yaml）
- 审计时间：2026-11-29
- 审计方式：
  1. 用 `librenms/` 快照重跑旧生成脚本，核对旧 Rust 数据相对上游的完整性；
  2. 从 `97a84da6^` 恢复旧 `community/*.rs`、`os_discovery.rs`、`profiles_default.toml`，用独立解析器逐条核对旧数据 → 新 TOML；
  3. 对照 LibreNMS PHP 原版（`LibreNMS/OS/*`、`LibreNMS/Modules/*`、`includes/discovery/*`）审语义；
  4. 关键实现缺陷用临时单测实证复现（复现后已回滚，仓库无改动）。
- 结论摘要：**转译与数据骨架成立（识别规则无实质丢失、前缀 936 条守恒），但存在 2 个会静默丢数的 P0 级实现缺陷；方案 §4.3 承诺的 3 个吸收模块仅落地 1 个（且非全量）。当前状态不宜宣称「按方案完成」。**

---

## 一、缺陷总表

| 编号 | 级别 | 问题 | 核验状态 |
|---|---|---|---|
| P0-1 | 阻断 | 内存 pool 候选角色索引错位，92 条候选取数失败/错位 | 已用单测实证 |
| P0-2 | 阻断 | ENTITY-SENSOR 表基 OID 写成 `99.7.1`（应为 `99.1.1.1`） | 已比对 RFC/同仓/上游 PHP |
| P1-1 | 高 | 趋势路径从不调用 `temp` 族，305 个 profile 的温度规则不生效 | 已复核调用点 |
| P1-2 | 高 | 导入脚本正则双重转义，`hiveos-wireless` 永久失联 | 已比对旧源与 TOML 字节 |
| P1-3 | 高 | 21 个 OS 的 96 条采集规则未迁移，原因未落盘 | 已用独立脚本复算 |
| P1-4 | 高 | 方案承诺的 transceiver / device_state 未实现，VLAN 未补厂商差异 | 已核对目录与模块清单 |
| P2-1 | 中 | `dlink`、`arbos` 内存候选顺序被重排，口径与 LibreNMS 不同 | 已比对 TOML 与旧源 |
| P2-2 | 中 | 温度过滤 `(0,200]`，丢弃 0℃ 与负温 | 已核对代码 |
| P2-3 | 中 | 传感器定向分支硬编码 `Temperature` 且忽略 `filter` | 已核对代码 |
| P2-4 | 中 | 趋势/实时温度口径不一致（实时有、趋势无） | 同 P1-1 |
| P2-5 | 中 | 传感器无名称/无阈值；实体仅 11 列 | 已核对代码 |
| P2-6 | 中 | 流量仅上报前 24 口（存量问题） | 已核对代码 |
| P3-1 | 低 | 前缀重复组已达 30 组，注册表注释仍写 29 | 已复算 |
| P3-2 | 低 | 识别并列裁决注释与实现不一致 | 已核对代码 |
| P3-3 | 低 | 旧生成脚本残留且不可运行；一次性导入脚本未归档 | 已运行验证 |
| P3-4 | 低 | 启动期以外的 `panic!`（注册表不变量） | 已核对代码 |
| P3-5 | 低 | 未知设备表以完整 `sysDescr` 为唯一键，存在行膨胀风险 | 设计评审 |

> 修复状态（2026-11-29，v0.96.0 全量修复）：P0-1、P0-2、P1-1、P1-2、P1-3、P2-1、P2-2、P2-3、P2-5（补 name；阈值/dBm 仍缺，随 P1-4 延后项说明）、P2-6、P3-1~P3-5 已修复并补/改单测；P1-4 的 VLAN 厂商回退已实现（Cisco VTP / 华为 L2VLAN），transceiver 与设备状态（电源/风扇/HA/堆叠）经确认为正式范围变更（方案 §4.3 已记录），不作为缺陷。校验：workspace clippy `-D warnings` 与 `cargo test -p foims-snmp`（115 项）通过。另（v0.96.1）清理不再使用的辅助脚本 `gen_vendor_rule_draft.py`（产出旧 Rust `VendorRule` 草稿且引用的方案文档已删除）与 `snmp_test.sh`（含硬编码测试口令），一次性导入脚本保留在 `da-scripts/archive/`。

---

## 二、P0 缺陷

### P0-1 内存 pool 候选角色索引错位

- 位置：`crates/foims-snmp/src/collect/resource/mem.rs:180-190`（`compute_pool`），调用点 `:71`（定向采样）、`:152`（发现模式）。
- 机理：`compute_pool` 用 `roles.iter().position()` 取得角色在**4 元全量数组**中的下标（name=0/used=1/free=2/total=3），再用该下标访问 `values`；而两个调用方构造的 `values` **只压入已声明角色**（定向采样甚至不含 name 列）。只要目标角色之前存在未声明角色，下标即错位。
- 实证（临时单测，已回滚）：
  - `used+free`（无 name，38 条）：`used` 读到 `free` 列 → 返回值不满足任何分支 → 候选 `Empty`，**发现模式必失败**；
  - `total+free`（无 name，32 条，含 `generic` 两条 UCD 内存）、`total+used`（21 条）：同样必失败；
  - `name+used+free`（`cisco`、`viptela`，1 条）：发现模式正确，**定向采样分支错位** → 实时路径每轮 `Empty`、缓存被删 → 实时内存隔轮丢失。
- 影响面：pool 候选共 92 条（`free+total` 32、`total+used` 21、`free+used` 38、`name+free+used` 1），分布于 11 个 profile 文件；`generic` 的 UCD 内存链失效（Linux 由 hrStorage ram 兜底，交换机无兜底）。
- 回归性质：旧实时路径 `MemRule::Pool` 按显式字段取值、实现正确；新版为**实时路径回退**。因热列走 COALESCE，外部表现可能是「内存曲线停滞」而非空白。
- 修复要点：`values` 与 `roles` 统一口径（按角色名逐个取值，或全量构造含 `None` 的 4 元数组），并补 3 类形状单测。

### P0-2 ENTITY-SENSOR 表基 OID 错误

- 位置：`crates/foims-snmp/src/collect/resource/sensors.rs:15`（`SENSOR_TABLE = [1,3,6,1,2,1,99,7]`）+ `:22-27`（拼接 `1, col`）。
- 事实：RFC 3433 `entPhySensorTable` 为 `1.3.6.1.2.1.99.1.1`、`entPhySensorEntry=…99.1.1.1`、列 `Type/Value=…99.1.1.1.1/.4`（11 弧）；同仓 `debug/mib.rs:113` 使用 `99.1.1.1.2`，LibreNMS `LibreNMS/OS/Traits/EntitySensorMib.php:105` 为 `.1.3.6.1.2.1.99.1.1.1.4.$index`。
- 影响：`sensors` 族与 `generic` 温度回退（`kind=entity_sensors`）静默为空；厂商私有温度列或 LM-SENSORS 路径可绕开（Cisco/Huawei/H3C 有厂商列，Linux 有 LM-SENSORS），两者都没有的设备则温度缺失。
- 修复要点：表基（9 弧）改为 `[1,3,6,1,2,1,99,1,1]`，由 `col_oid` 拼 `entry(.1)+列号` 得到正确的 11 弧列 OID（`…99.1.1.1.<col>`）；并补 OID 前缀断言测试。连带修正 `collect/topology/entity.rs` 的 `walk_sensor_columns`：原 12 弧（多一弧）同样取不到数据，改为 11 弧。

---

## 三、P1 缺陷

### P1-1 趋势路径从不调用 `temp` 族

- 位置：`crates/foims-snmp/src/collect/metrics.rs:137-190`（`read_resources` 只调用 `cpu/mem/storage/sensors`）；实时路径 `live/collector.rs:197` 有 `temp()`。
- 事实：profile 中仅声明 `temp`（无 `sensors`）的有 305 个；`sensors` 段仅 `generic` 1 个。
- 影响：交换机趋势温度为空、实时有值，与方案 Step4 验收口径「同一设备实时与趋势温度差异在允许误差内」冲突；趋势 `max_temp` 只能依赖 `generic` 的 LM-SENSORS 链。
- 说明：旧版趋势同样仅采 LM-SENSORS，故不是对旧版的回退，但属于**新实现自相矛盾**。
- 修复要点：`read_resources` 调 `reader.temp()`，以 `kind="temp"` 合并进 `sensors`。

### P1-2 导入脚本正则双重转义

- 位置：`crates/foims-snmp/src/vendor/profiles/community-g-i.toml:730`，值为 `^(Hive)?AP[\\w-]+...`（TOML 解析后正则实际含两个反斜杠）。
- 对照：旧源 `97a84da6^` 的 `community/os_h_n.rs` 为 Rust 字符串 `"^(Hive)?AP[\\w-]+..."`，值域是单反斜杠 `[\w-]`。
- 影响：`hiveos-wireless` 无前缀、唯一证据即该正则 → **永久无法识别**；`edgecos`、`ruckuswireless-unleashed` 描述通道失效（前缀仍可识别）。
- 修复要点：修正 3 条正则，并补「正则可编译 + 反斜杠自检」单测。

### P1-3 采集规则迁移缺口与不可追溯

- 事实（独立脚本复算）：旧 `os_discovery.rs` 共 404 个 OS；新 TOML 有 383 个 OS 承载采集（+ `generic`/3 个 group 层）；21 个 OS 未迁移，合计 **96 条规则**（cpu 5 / mem 4 / temp 87）。
- 构成：19 个「零证据但有采集」OS（如 `supercap`、`asrockrack`）+ `ecosdn`（cpu/mem/temp 各 1）+ `linux`（temp 3）。
- 问题：旧代码对零证据 OS 同样不可达，故**不构成能力损失**；但方案 §6.2 要求「显式记录丢弃原因」，导入脚本仅打印到 stdout，未生成可追溯报告。
- 注：`ecosdn`、`linux` 无识别规则，因此未进入新 TOML（`linux` 平台能力由 `generic` + 平台域吸收覆盖）。

### P1-4 方案承诺模块未落地

- 目录 `crates/foims-snmp/src/collect/topology/` 仅有 `arp/cdp/entity/lag/lldp/poe/ports/traffic/vlan`，**无 `transceiver.rs`、`device_state.rs`**。
- 方案 §4.3/附录 A 承诺吸收：entity-physical、transceivers（Cisco/Huawei/H3C 三套）、设备状态（重启/电源/风扇/HA/堆叠）、VLAN 厂商差异。
- 实际：entity 部分落地（标准 ENTITY-MIB，缺厂商映射与关键列）；transceiver、device_state 未落地；VLAN 仅有 Q-BRIDGE，无 Cisco VTP / 华为私有表回退，且**无偏差记录**。
- 偏差说明位置：`crates/foims-snmp/src/collect/topology/mod.rs:4-6`（仅覆盖 transceiver/device_state），`docs/dev_version.md` 有对应版本记录。
- 结论：属**主动缩减范围**，按方案原文与验收标准判定为「方案未完成」，而非实现 bug。

---

## 四、P2/P3 问题

- **P2-1 内存候选顺序重排**：`dlink` 旧 `Percent→Pool`、新 `Pool→Percent`；`arbos` 旧 `Percent×2→PercentTotal×2`、新 `PercentTotal×2→Percent×2`（导入脚本按变体分组渲染）。P0-1 修复后该差异会改变取数口径。
- **P2-2 温度过滤过严**：`collect/resource/transform.rs:44` 仅保留 `(0,200]`，丢弃 0℃ 与负温；LibreNMS 仅剔除 >200 与哨兵值（`EntitySensorMib.php`）。
- **P2-3 传感器定向分支硬编码**：`collect/resource/sensors.rs:79` 固定 `SensorKind::Temperature` 且未应用 `filter`；当前实时路径不调 `sensors()`，属潜伏缺陷。
- **P2-5 传感器/实体语义降级**：解释器 `SensorReading.name` 恒传 `None`，台账 `SensorRecord.name` 亦恒 `None`（`entity.rs:223`）；无阈值、无 dBm；实体仅取 11 列（`entPhysical` 的 2/4/5/7/8/9/10/11/12/13/16），缺 `entPhysicalVendorType`/`MfgDate`/`Alias`/`ifIndex`（补光模块的前置条件）。
- **P2-6 流量 24 口上限**：`collect/topology/traffic.rs:30,182`，48/96 口交换机多数端口无速率（存量问题）。
- **P3-1 注释漂移**：`vendor/registry.rs:278-280` 写「29 组重复」，本次复算为 **30 组**（前缀条目 936、唯一 890）。
- **P3-2 注释漂移**：`vendor/identify.rs:337` 写「同长并列按关键词计数 → id 字典序」，实现 `tie_break`（`:460-474`）为「注册表顺序」。
- **P3-3 工具残留**：`da-scripts/gen_vendor_community.py:184` 仍按 7 元组解包、实际 `BUILTIN_BRANDS` 为 6 元组，直接运行报 `ValueError`；方案 §7 要求删除的两个生成脚本仍在，`da-scripts/import-os-profiles.py` 未归档。
- **P3-4 启动期外 panic**：`vendor/identify.rs:385`、`live/profile.rs:91` 依赖注册表不变量 `panic!`，严格讲不符合「所有失败必须处理」。
- **P3-5 未知设备表膨胀风险**：`crates/foims-snmp/src/unknown.rs` 以 `(sys_object_id, sys_descr)` 为唯一键，若设备描述含易变字段（uptime/版本号）会持续新增行。

---

## 五、转译完整性对账

### 5.1 识别规则

| 维度 | 旧数据 | 新 TOML | 结论 |
|---|---|---|---|
| 规则条目 | 808（内置 16 + 社区 792） | 754 个 `kind=os` | 54 条零证据条目跳过（抽查 `acano` 确认为零证据），无识别能力损失 |
| sysobjectid 前缀 | 936 | 936 | 逐条守恒（唯一 890，重复组 30） |
| descr_keywords | 182 | 184 | `h3c`/`comware` 重分配（净 0）+ `fortigate` 人工新增 2 |
| descr_regex | 61 | 61 | 数量守恒，其中 3 条损坏（见 P1-2） |
| probe 检查 | 31 | 31 | 全部保留，op 映射正确；其中 3 条 `value` 为 Python 列表字面量（如 `['ZD', 'zd']`），与 `starts/has` 逐值比较语义不符，该 3 条探测永不命中（存量脏数据） |
| profile 总数 | — | 758 | 754 os + 3 group（cisco/huawei/h3c）+ `generic` ✅ |

上游口径：`os_detection` 825 个 yaml，其中 `type: server` 29 个按设计排除（`gen_vendor_community.py` 的 `type in ("server","unix")` 过滤）。旧数据相对当前快照是**严格子集**：上游新增 3 个 OS（`bdt-multistak`/`ecosdn`/`zscaler`）、33 处证据增补，无删除或改坏。

### 5.2 采集规则

| 维度 | 旧数据 | 新 TOML | 结论 |
|---|---|---|---|
| 承载采集的 OS | 404 | 383（+generic/group 层） | 21 个 OS 未迁移，共 96 条规则（cpu5/mem4/temp87） |
| 内置品牌采集库 | cisco/huawei/h3c 3 家 | 并入 3 个 group | 抽查 cisco 的 `cpmCPUTotal`、`ciscoMemoryPool`、`ciscoEnvMonTemperature` 均保留，字段等价 |
| `generic` | — | 手工编写 | 与旧实时公共链（UCD/hrStorage/ENTITY-SENSOR/LM-SENSORS）一致 |

说明：旧/新候选计数口径不同（新 TOML 含 `generic` 与 group 层，如 cpu 198 / mem 158 / temp 808），故以「OS 归属 + 规则条数」对账，不以候选总数直接相减。

### 5.3 可复现性

按原目录结构用旧数据复跑 `import-os-profiles.py`：25 个产物中 23 个字节一致；差异仅 `h3c.toml`（comware/h3c 关键词拆分）、`community-d-f.toml`（fortigate 补词）两处人工后续修改，均有 `docs/dev_version.md` 记录；`generic.toml` 与 `profiles/mod.rs` 非脚本产物。

---

## 六、LibreNMS 复杂行为对照

| 能力 | LibreNMS 实现 | FOIMS 实现 | 结论 |
|---|---|---|---|
| 物理实体（标准） | `LibreNMS/Modules/EntityPhysical.php`、`OS/Traits/EntityMib.php` | `collect/topology/entity.rs`（11 列） | 部分覆盖 |
| 实体厂商映射 | `OS/Shared/Cisco.php`、`OS/Vrp.php`（板卡 BOM/类型覆盖） | 无厂商分支 | 部分覆盖 |
| 标准传感器 | `OS/Traits/EntitySensorMib.php`（描述/阈值/dBm） | `resource/sensors.rs`（OID 基址错）+ 台账 `entity.rs` | 实现但语义不同 |
| 光模块 | `Modules/Transceivers.php`、`Cisco.php:733`、`Vrp.php`、`Comware.php` | 无 | 未实现 |
| 重启检测 | `Modules/Core.php`（sysUpTime/engineTime/hrSystemUptime 取最大） | `collect/metrics.rs`（仅 sysUpTime，上轮 >300s） | 部分覆盖 |
| 电源/风扇/HA/堆叠 | `Cisco.php` ENVMON/FRU/StackWise、`includes/discovery/entity-state.inc.php` | 无 | 未实现 |
| VLAN | Q-BRIDGE + Cisco VTP/端口 VLAN + 华为私有表 | `topology/vlan.rs` 仅 Q-BRIDGE | 部分覆盖（未补差异） |
| LAG | `Modules/PortsStack.php`（dot3adAgg） | `topology/lag.rs`（标准 + 华为变体 + 哨兵/空表记忆） | 完全覆盖 |
| 端口属性 | `includes/discovery/ports.inc.php`（ifDescr/ifName/ifAlias/ifType） | `topology/ports.rs`（无 ifAlias/ifName/ifType） | 部分覆盖 |
| 流量计数器 | ifHCInOctets 优先 | `topology/traffic.rs`（HC 优先、32 位回绕、合理性护栏） | 部分覆盖（24 口上限） |
| LLDP/CDP | 核心模块 | `topology/lldp.rs`、`cdp.rs` | 基本覆盖 |
| ARP/FDB | `Modules/FdbTable.php` + Cisco 逐 VLAN FDB | `topology/arp.rs`（FDB 仅用于 VLAN 映射） | ARP 覆盖 / FDB 未实现 |
| PoE | `includes/polling/ports/port-poe.inc.php` | `topology/poe.rs`（标准 3 列 + Cisco 实测功率） | 部分覆盖 |

§4.4「不做清单」核对：未发现无线/BGP/OSPF/VRF/QoS/NAC/SLA 采集声明，通过。

---

## 七、修复优先级建议

1. P0-1（`compute_pool`）+ P0-2（`SENSOR_TABLE`）：改动小、影响面大，补回归单测后立即提交；
2. P1-1（趋势接 `temp` 族）+ P1-2（3 条正则）；
3. P1-3：补生成遗留报告；P1-4：明确 transceiver/device_state/VLAN 是「补实现」还是「正式改 §4.3 范围」；
4. P2 系列随对应能力补齐；P3 清理脚本与注释。

## 八、审计局限

- 未在真实 Cisco/Huawei/H3C 设备上验证（缺陷均为静态分析与单测实证）；
- `librenms/` 快照缺 `snmptranslate`，旧 mempools 规则（156 条）无法再生成对比，内存类上游对齐以 TOML 内部一致性为准；
- LibreNMS 行为对照基于代码阅读，未运行其 PHP 测试套件；
- 路径约定：代码路径省略前缀 `crates/foims-snmp/src/`（如 `collect/resource/sensors.rs`），LibreNMS 路径相对 `librenms/`；`os_discovery.rs`、`profiles_default.toml`、`community/*.rs` 为提交 `97a84da6^` 的历史文件，需 `git show` 查看；`transceiver.rs`、`device_state.rs` 为方案要求但未创建的文件，文中引用即指其缺失；
- 数据口径说明：前缀 936/唯一 890/重复 30、温度 305 个仅 temp 的 profile、pool 92 条、96 条未迁移规则（cpu5/mem4/temp87）、旧 404/新 383、keyword 182→184、probe 31、os_detection 825/os_discovery 718 均由本次命令直接复算；「上游新增 3 个 OS / 33 处证据增补」与「54 条零证据条目」来自独立核对脚本的全量比对，本次抽查复核（`acano` 确认为零证据）。

---

## 附录：未迁移采集规则清单（P1-3 追溯）

数据来源：提交 `97a84da6^` 的 `vendor/os_discovery.rs` 与 `vendor/community/*.rs`，用 `da-scripts/archive/import-os-profiles.py` 的解析器复算。旧采集 OS 共 404 个，其中 **21 个未迁移，合计 96 条规则（cpu 5 / mem 4 / temp 87）**。

丢弃原因：
- **零证据**：识别规则存在（在旧 `community/*.rs` 中）但无任何可转换证据（无前缀/关键词/正则/probe），导入时整体跳过；旧代码同样不可达，不构成能力损失。
- **无识别规则**：不在旧 `community/*.rs` 中（`ecosdn`、`linux`），新注册表无承载 profile；`linux` 平台能力由 `generic` + 平台域吸收覆盖。

| OS | 原因 | 规则（cpu/mem/temp） |
|---|---|---|
| airos-af-ltu | 零证据 | cpu1 |
| asrockrack | 零证据 | temp28 |
| dsm | 零证据 | temp2 |
| ecosdn | 无识别规则 | cpu1,mem1,temp1 |
| ibm-imm | 零证据 | temp1 |
| iboot | 零证据 | temp2 |
| ihse-draco | 零证据 | temp1 |
| linux | 无识别规则 | temp3 |
| mlos-atd | 零证据 | cpu1,mem1,temp1 |
| montclair-edfa | 零证据 | temp3 |
| papouch-quido | 零证据 | temp1 |
| planet-pdu | 零证据 | temp1 |
| primekey | 零证据 | temp1 |
| quantastor | 零证据 | temp2 |
| raritan-pdu | 零证据 | temp1 |
| secureplatform | 零证据 | cpu1,temp1 |
| spectracool | 零证据 | temp4 |
| supercap | 零证据 | temp30 |
| supermicro-bmc | 零证据 | temp3 |
| zenitel-vsdevice | 零证据 | temp1 |
| zyxelusg | 零证据 | cpu1,mem2 |
