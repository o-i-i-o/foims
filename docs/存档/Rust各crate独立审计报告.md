# FOIMS Rust 各 crate 独立审计报告

- 审计日期：2026-12-04
- 审计范围：根 crate 与 15 个子 crate，共 16 个审计单元、275 个 Rust 文件、89,416 行（含测试）。
- 审计目标：逐 crate 分析代码逻辑，找出重复逻辑、无必要别名、纯中转逻辑、冗余代码、不必要回退及过宽导出。
- 审计方式：逐模块静态阅读，结合全仓 Grep、调用链、DDL、前端载荷和关键依赖实现交叉验证。
- 验证边界：本次为只读审计，未修改代码，未运行编译、数据库集成测试或真机验证。“已确认”指源码与调用链成立，不代表已完成运行时复现；涉及厂商行为、空集语义和产品预期的项目单独标注。
- 复核修订：2026-12-04 已对全部结论逐项对照源码复核（含 sqlx 0.9.1 依赖源码、建表 DDL 与前端载荷）。优先修复表 16 项均属实；据此修订三处表述——限流权重方向说明与修复建议（第一节）、阈值查询缓存描述（8 章，实际无缓存）、IPMI `cipher_suite` 回退方向（16 章，实为按 sha1 风格套件 3）。

## 一、建议优先修复的问题

| 优先级 | 位置 | 问题与影响 |
|---|---|---|
| 高 | [rate_limit.rs:84-103](file:///home/oi-io/foims/crates/foims-common/src/rate_limit.rs#L84-L103) | 当前窗口计数乘的是剩余时间权重（`1 - elapsed/W`），方向与标准滑动窗口估算相反。窗口走到 90% 时，请求计数会衰减到约 10%，可能在未换窗时提前恢复额度，削弱登录/IP 限流。标准修法是当前窗口乘已流逝比例（保守修法是当前计数取全值、只折算上一窗口）；现有单测只覆盖 elapsed≈0 场景，恰好覆盖不到该缺陷。 |
| 高 | [scheduler.rs:361-422](file:///home/oi-io/foims/crates/foims-scheduler/src/scheduler.rs#L361-L422)、[scheduled_task.rs:346-471](file:///home/oi-io/foims/src/system/scheduled_task.rs#L346-L471) | 到期派发在执行前提交事务并释放 advisory lock，手动执行却持锁到结束；进程内集合又不能跨实例互斥。两条路径可能同时执行同一任务。 |
| 高 | [check.rs:739-761](file:///home/oi-io/foims/crates/foims-init/src/check.rs#L739-L761)、[check.rs:1041-1054](file:///home/oi-io/foims/crates/foims-init/src/check.rs#L1041-L1054) | 必需索引统一强制 `indisunique`，但 `idx_host_metrics_history_granularity_time` 是普通索引。健康库也会被判结构不完整，状态接口长期误报并重复走补建。 |
| 高 | [ip/list.rs:143-157](file:///home/oi-io/foims/crates/foims-resource/src/ip/list.rs#L143-L157) | 非法 `subnet_id/device_id` 被静默转为 `None`，非法机位片段被丢弃；全部非法时过滤条件消失，分页可能退化为全量 IP。应返回 400，不能扩大结果集。 |
| 高 | [batch.rs:97-112](file:///home/oi-io/foims/crates/foims-resource/src/ip/batch.rs#L97-L112)、[batch.rs:237-258](file:///home/oi-io/foims/crates/foims-resource/src/ip/batch.rs#L237-L258) | 单条查询/INSERT 出错后继续使用同一事务，但没有 SAVEPOINT。PostgreSQL 事务进入 aborted 状态后，后续语句和最终提交都会失败，“逐条收集错误”无法成立。 |
| 高 | [crud.rs:745-815](file:///home/oi-io/foims/crates/foims-resource/src/device/crud.rs#L745-L815)、[update.rs:11-140](file:///home/oi-io/foims/crates/foims-models/src/models/device/update.rs#L11-L140) | `DeviceUpdate` 没有 `template_id`，前端编辑时提交该键会被 serde 静默忽略，模板关联修改无效；品牌、型号、序列号、卖方仍是单层 Option + `COALESCE`，显式 `null` 无法清空。 |
| 高 | [email_code.rs:304-308](file:///home/oi-io/foims/crates/foims-auth/src/login/email_code.rs#L304-L308)、[two_factor.rs:254-256](file:///home/oi-io/foims/crates/foims-auth/src/login/two_factor.rs#L254-L256)、[LoginPage.vue:300-405](file:///home/oi-io/foims/frontend/src/pages/LoginPage.vue#L300-L405) | 邮箱验证码成功后进入 2FA，前端把密码置为空串并复用本地 2FA 接口；该接口强制要求密码，第二阶段必然失败。需要短期“邮箱首因素已验证”challenge，而不是继续提交空密码。 |
| 高 | [sso.rs:455-463](file:///home/oi-io/foims/crates/foims-auth/src/sso.rs#L455-L463)、[sso.rs:553-582](file:///home/oi-io/foims/crates/foims-auth/src/sso.rs#L553-L582) | SSO state 在换码和 TOTP 校验前即被一次性删除，授权码也只能使用一次；缺少 TOTP 后，POST 重试仍携带原 code/state，无法完成。应在 OIDC 首因素成功后另发短期 2FA challenge。 |
| 高 | [organization.rs:670-682](file:///home/oi-io/foims/crates/foims-organization/src/organization.rs#L670-L682)、[org_template.rs:436-449](file:///home/oi-io/foims/crates/foims-organization/src/org_template.rs#L436-L449) | 组织节点和模板描述使用单层 Option，SQL 又以 `COALESCE` 保留旧值；前端清空时明确提交 `description: null`，结果无法清空。房间、网络、区域、机位也有同类问题，但部分需要先把模型改为双层 Option。 |
| 中高 | [dispatch.rs:21-29](file:///home/oi-io/foims/crates/foims-notify/src/dispatch.rs#L21-L29) | `push` 中邮件发送使用 `?`，SMTP 失败会提前返回，Webhook 不再执行。应先尝试两个渠道，再返回/记录邮件错误，避免邮件故障扩大为所有外部通知丢失。 |
| 中高 | [utils.rs:13-21](file:///home/oi-io/foims/crates/foims-init/src/utils.rs#L13-L21)、[db.rs:307-321](file:///home/oi-io/foims/crates/foims-common/src/db.rs#L307-L321) | 初始化连接串直接拼接裸 IPv6 host，而 common 已在普通连接池路径补方括号。纯 IPv6 数据库的初始化、连接测试、备份恢复可能失败。应抽取唯一的 PostgreSQL URL 构造函数。 |
| 中高 | [runtime.rs:178-213](file:///home/oi-io/foims/crates/foims-agent-service/src/alert_episode/runtime.rs#L178-L213)、[persist.rs:100-116](file:///home/oi-io/foims/crates/foims-agent-service/src/alert_episode/persist.rs#L100-L116) | episode 在通知 await 后把旧克隆整体回插，并发上报、实时采集、补扫和 flush 可能互相覆盖计数、通知 ID，并重复触发 open/renotify。需要按 host+metric 串行化，或引入版本号/CAS。 |
| 中高 | [ingest.rs:449-467](file:///home/oi-io/foims/crates/foims-agent-service/src/ingest.rs#L449-L467) | 指标先写入内存聚合器，再提交数据库事务。提交失败时内存桶仍保留；新主机回滚后，flush 可能因 agent 外键不存在持续失败。应移到 commit 成功之后。 |
| 高 | [spec.rs:552-585](file:///home/oi-io/foims/crates/foims-data-management/src/spec.rs#L552-L585)、[spec.rs:448-472](file:///home/oi-io/foims/crates/foims-data-management/src/spec.rs#L448-L472) | 拓扑连接导入键遗漏源/目标端口且包含 label，同设备对不同物理端口会互相覆盖；线缆键遗漏 endpoint 类型，也未规范化 A/B 方向。应与实际唯一索引和 API 排序口径统一。 |
| 中高 | [main.rs:709-738](file:///home/oi-io/foims/src/main.rs#L709-L738) | 系统任务播种或注册失败仅记录日志，调度器仍继续启动，可能缺少备份、清理等关键任务。与代码注释“视为启动异常”不符；应中止启动或明确降级策略。 |
| 中高 | [certificate.rs:280-285](file:///home/oi-io/foims/src/system/certificate.rs#L280-L285)、[ca.rs:589-599](file:///home/oi-io/foims/crates/foims-x509-management/src/ca.rs#L589-L599) | 证书导入先替换 CA；随后叶子证书/私钥校验失败时，旧 CA 私钥已被删除、新 CA 已写入，无法回滚。应先完整校验并暂存，再统一提交文件变更。 |

## 二、分 crate 审计结果

### 1. 根 crate（`src/`）

#### 重复逻辑

- 登录日志按有无搜索词复制 count/list 两套 SQL；操作日志的 count 使用固定 `$1..$5`，列表又用 QueryBuilder 重写过滤条件，见 [login.rs:46-91](file:///home/oi-io/foims/src/log/login.rs#L46-L91)、[operation.rs:82-158](file:///home/oi-io/foims/src/log/operation.rs#L82-L158)。应抽共享 `push_filters`，让 count 与列表复用。
- 系统配置脱敏在 GET、更新响应、备份中复制三份，见 [basic.rs:83-88](file:///home/oi-io/foims/src/system/config/basic.rs#L83-L88)、[basic.rs:222-228](file:///home/oi-io/foims/src/system/config/basic.rs#L222-L228)、[basic.rs:266-270](file:///home/oi-io/foims/src/system/config/basic.rs#L266-L270)。建议统一 `mask_secrets(&mut Config)`。
- 手动执行与到期派发重复计算耗时、状态、日志 JSON 和任务结果，见 [scheduled_task.rs:391-488](file:///home/oi-io/foims/src/system/scheduled_task.rs#L391-L488)、[scheduler.rs:424-487](file:///home/oi-io/foims/crates/foims-scheduler/src/scheduler.rs#L424-L487)。应抽取执行记录模型，但保留两条路径不同的事务边界。
- 数据管理路由多数是“权限提取器 + clone state + 错误转换”，权限和审计不是冗余；可在错误类型统一后减少 `.map_err(AppError::from)`，不宜删除 handler。

#### 别名与中转

- `test_smtp_connection as test_smtp` 没有消歧必要，见 [routes/mod.rs:24-31](file:///home/oi-io/foims/src/routes/mod.rs#L24-L31)。
- `init_start_time` 只是 `record_start_time` 的一层包装，见 [runtime.rs:8-18](file:///home/oi-io/foims/src/system/config/runtime.rs#L8-L18)，可合并。
- `AppState` 的 trait 转发属于依赖倒置和状态访问必需代码，不建议按“纯中转”删除。

#### 其他问题

- ping 启动失败被错误归入 `AppError::Database`，且内部错误详情不会返回客户端，见 [debug.rs:39-49](file:///home/oi-io/foims/src/debug.rs#L39-L49)。
- ping 输出解析依赖英文 `packet loss`、`min/avg/max`，未固定 `LC_ALL=C`，非英文环境可能误判，见 [debug.rs:160-183](file:///home/oi-io/foims/src/debug.rs#L160-L183)。
- 单条通知已读先 SELECT 再 UPDATE，存在竞态；可直接按 `id + user_id` 更新并检查 `rows_affected`，见 [notification.rs:100-116](file:///home/oi-io/foims/src/log/notification.rs#L100-L116)。
- 运行日志 open/seek/read 失败全部返回空列表，与“读错误转接口错误”的注释不符，见 [live.rs:110-140](file:///home/oi-io/foims/src/log/live.rs#L110-L140)。
- 日志文件名只精确到分钟且使用 `File::create`，同分钟重启会截断本轮日志，见 [log/mod.rs:138-145](file:///home/oi-io/foims/src/log/mod.rs#L138-L145)。

### 2. `foims-common`

- **高**：限流当前窗口计数错误衰减，见优先修复表。
- **中**：pgpass 未转义反斜杠和冒号，含这些字符的密码会导致 `psql/pg_dump` 认证失败；现有测试还固化了含冒号密码的原文期望，见 [pgpass.rs:47-74](file:///home/oi-io/foims/crates/foims-common/src/pgpass.rs#L47-L74)。
- **中**：`OpenOptions::mode(0600)` 只约束新建文件，不会收紧已存在的宽权限密钥文件，见 [crypto.rs:81-95](file:///home/oi-io/foims/crates/foims-common/src/crypto.rs#L81-L95)。
- **低中**：`PoolConfig::from` 将 `min_connections` 静默钳到 `max_connections`，使 `validate()` 中 `min > max` 的拒绝分支对该入口不可达；应明确“拒绝”还是“归一化”，见 [db.rs:230-240](file:///home/oi-io/foims/crates/foims-common/src/db.rs#L230-L240)、[db.rs:269-281](file:///home/oi-io/foims/crates/foims-common/src/db.rs#L269-L281)。
- 其余 `api`、`msg`、`net`、`pagination`、`org_levels`、`x509` 等模块未发现需要单列的重复实现。

### 3. `foims-models`

- **三态契约不统一**：部分模型已是 `Option<Option<T>>`，部分仍是单层 Option。涉及房间描述、网络描述/DNS、区域描述/CIDR 列表、机位描述、组织描述及设备文本字段。应先定义每个字段“缺省、null、空数组/空串”的语义，再统一模型与 UPDATE。
- 网络 CIDR/网关在模型校验和 handler 中重复解析，且 `req.validate()` 在前，使 handler 的专用错误分支大多不可达，见 [network.rs:160-216](file:///home/oi-io/foims/crates/foims-models/src/models/network.rs#L160-L216)、[network.rs:310-350](file:///home/oi-io/foims/crates/foims-resource/src/network.rs#L310-L350)。
- `NetworkCardCreate/Update`、`DeviceLldpCreate` 仅在自身测试中构造，未发现生产调用或生成的 TS 类型；删除前仍应确认是否属于仓外 API 契约。
- `ApiResponse` 再导出仅根程序一处使用，可改为直接引用 `foims_common::ApiResponse`，见 [mod.rs:377-379](file:///home/oi-io/foims/crates/foims-models/src/models/mod.rs#L377-L379)。
- `validate_email_opt` 仅测试调用；IPMI 两个签名相同的校验包装可合并。`validate_role` 等被 validator 路径使用的导出不能按普通死导出删除。

### 4. `foims-auth`

- **高**：邮箱验证码后的 2FA 登录断链；SSO TOTP 重试断链，见优先修复表。
- **中**：`send_two_factor_code` 写入 `two_factor_email_code` 并发送“两步验证码”，但本地/外部 TOTP 登录只校验 `two_factor_secret`；该邮箱码实际由邮箱主登录流程消费。需要实现独立的第二因素校验，或删除当前无效端点，见 [two_factor.rs:479-573](file:///home/oi-io/foims/crates/foims-auth/src/login/two_factor.rs#L479-L573)。
- **中**：LDAP/SSO 配置查询失败被记录后返回 `None`，登录侧会当作“未配置”，掩盖数据库故障，见 [ldap.rs:63-76](file:///home/oi-io/foims/crates/foims-auth/src/ldap.rs#L63-L76)、[sso.rs:120-133](file:///home/oi-io/foims/crates/foims-auth/src/sso.rs#L120-L133)。
- **中**：2FA 密码错误只写 fail2ban，不写 `login_logs`；各登录端点的“fail2ban + 审计日志 + warn”样板重复十余次，应先抽统一失败记录函数再替换。
- **重复**：用户列表 count/SELECT/排序分支重复；LDAP、SSO、密码策略、fail2ban 的 KV upsert 事务复制四份，可沉淀 common 批量 KV 写入。
- **导出/死代码**：`JwtUtils::generate_secure_secret` 仅自身测试调用；`AccountAdminUser`、`SysAdminUser` 的 crate 根再导出无仓内引用，但类型本身仍承担权限提取。`AdminOrSecAdminUser` 实际用于注册令牌接口，不能一并删除。
- `jwt::hash_password` 再导出仍被 auth 内部使用；若删除旧路径，应把内部 import 改为 `foims_common::crypto::hash_password`，而不是删除哈希函数。

### 5. `foims-organization`

- 组织节点和模板描述的 null 清空问题见优先修复表。
- 同一 `org_type` 解析在树构建、列表、创建中有三份，且静默回退策略不一致；建议共享批量解析函数并统一损坏数据处理口径。
- `get_available_org_types` 对非对象 levels、非数组 children、非字符串 child 全部静默跳过，可能返回残缺类型清单，见 [org_template.rs:30-51](file:///home/oi-io/foims/crates/foims-organization/src/org_template.rs#L30-L51)。
- 用户与员工手机号 trim、空串转 None、格式校验重复，仅错误 key 不同；可共享规范化与格式判定，调用方映射各自错误。
- `parent_type_path`、`type_path_index` 仅自身测试调用；`child_type_path` 有真实生产调用，不能一起删。
- `pub(crate) use organization::blank_to_none` 只服务 `crate::blank_to_none` 路径，可让 employee 直接引用 `crate::organization::blank_to_none` 后删除中转。

### 6. `foims-resource`

#### 设备域

- 模板关联被忽略、文本字段无法清空、保存为模板后创建响应仍使用旧 `template_id`，见 [crud.rs:421-475](file:///home/oi-io/foims/crates/foims-resource/src/device/crud.rs#L421-L475)。
- 网口同步先清理空网卡，再执行保留网口从网卡 A 迁移到 B 的 UPDATE；迁移后没有再次清理，A 可能成为孤儿网卡，见 [nic.rs:236-243](file:///home/oi-io/foims/crates/foims-resource/src/device/nic.rs#L236-L243)、[nic.rs:346-366](file:///home/oi-io/foims/crates/foims-resource/src/device/nic.rs#L346-L366)。
- SNMP 端口全部校验失败时 `port_rows` 为空，但仍执行 `push_values` 批量 INSERT。SQLx 0.9.1 对空迭代器只生成 `VALUES`，并带调试断言，见 [interface.rs:658-758](file:///home/oi-io/foims/crates/foims-resource/src/device/interface.rs#L658-L758)。
- 上述 VALUES UPDATE/INSERT 文本随端口数变化，却未按规范 `.persistent(false)`。
- 七处采集同步重复“逐行 SAVEPOINT + 成功/回滚 + 计数日志”，适合抽小助手，不应泛化整条采集或 upsert 逻辑。
- 设备详情列清单、模板预填查询、创建模板并回写设备的代码在创建与更新路径重复；可提取列常量和模板保存辅助。
- 端口、LLDP、主机监控和 agent 轮询的管理地址 SQL 排序不一致；公共 `device_probe_ip` 已带 `id` tiebreaker。批量轮询可保留 LATERAL，但应补相同排序，避免 N+1。
- 设备类型白名单在 resource 与 models 各有一份，应收口共享常量；数据库 CHECK 作为独立边界保留。

#### IP / 房间 / 机柜 / 网络

- 非法过滤参数扩大结果集、批量事务无 SAVEPOINT，见优先修复表。
- MAC 同步预检和原子 UPDATE 都带 `di2.device_id != 当前设备`，但唯一索引是全表唯一；同设备其他网口的 MAC 冲突会漏判并最终撞约束。两处应只排除当前 `iface_id`，见 [mac_sync.rs:328-345](file:///home/oi-io/foims/crates/foims-resource/src/ip/mac_sync.rs#L328-L345)、[mac_sync.rs:363-377](file:///home/oi-io/foims/crates/foims-resource/src/ip/mac_sync.rs#L363-L377)。
- 网络区域 CIDR 只校验格式和重复，不校验 `ipv4_cidrs`/`ipv6_cidrs` 的地址族，见 [network_region.rs:102-125](file:///home/oi-io/foims/crates/foims-resource/src/network_region.rs#L102-L125)。
- 网络更新在双 CIDR 都清空时会把所有 IP 判为越界；无 IP 时又可成功，与创建端“至少一个 CIDR”及前端校验不一致，见 [network.rs:730-764](file:///home/oi-io/foims/crates/foims-resource/src/network.rs#L730-L764)。
- 机柜更新无论是否换房都调用 `sync_devices_room`，普通改名/调容量也会承担额外锁和检查；应仅在房间实际变化时调用，见 [cabinets.rs:539-547](file:///home/oi-io/foims/crates/foims-resource/src/cabinets.rs#L539-L547)。
- IP 明细投影在 IP 列表、机位、工位、拉取和网卡模块重复五份，可提取固定列清单和按父实体查询的共享函数。
- 房间网段创建/更新重复逐网段查重、插入；请求内重复 `subnet_id` 会撞唯一约束而不是返回 400。建议入口去重并批量校验/写入。
- `assign.rs` 与 `batch.rs` 的网卡解析、active IP 写入和房间网段探测重复，可复用现有助手并统一错误分类。
- 房间、机柜、patch panel 的差量同步骨架重复，最多提取 ID 集合与删除差异计算；各域占用检查和字段更新应保留。
- `room/validators.rs` 三个函数只是固定参数转发 `ensure_unique_name`，可让调用点直接使用共享助手，统一两套调用风格。
- `helpers.rs` 的 `subnet_id=None` 放行分支在仓内四个调用点均为 `Some`，可将参数改为 `Uuid` 并收紧可见性。

#### 需业务确认

- 指定子网的 MAC 同步会把未被本次交换机观察到的所有 active IP 置 inactive。如果只拉取一台或 ARP 表不完整，可能误判其他设备，见 [mac_sync.rs:281-315](file:///home/oi-io/foims/crates/foims-resource/src/ip/mac_sync.rs#L281-L315)。需确认“单交换机观测”是否代表全网判活权威。
- VLAN/LAG/PoE/ENTITY 在空 `seen` 时跳过删除，而 MAC 会清空、LLDP/CDP 将空结果视为异常。需明确各采集器“空表”到底是真实状态还是采集不完整。

### 7. `foims-snmp`

- 趋势路径先执行全类型 `sensors()`，随后 `temp()` 又走同一批 ENTITY-SENSOR 表；两个 Family 缓存不共享，造成 Type/Scale/Precision/Value/Status/Name 六列重复 walk。建议同轮共享原始传感器行或选择结果。
- `collect_cores` 每轮再次 walk `hrProcessorLoad`，而 generic CPU 候选也会采集同一 OID；核数还只接受 `as_i32()`，可能漏掉 Gauge32/UInteger32。
- 实体与传感器同步分两次建会话，且都读取 `entPhysicalName`，可复用名称映射或合并同会话采集。
- 内存 pool 发现对主值列也使用容错 walk；瞬时失败可能被当成“不支持”，继续尝试后续候选。至少 used/free/total 主值列应有 checked 路径。
- 同品牌识别只比较 sysObjectID 深度，纯 sysDescr 命中的 OS 细分 profile 可能输给前缀命中的粗级 profile。
- FDB 到 VLAN 的映射缺失时仍把 FdbId 直接写成 VLAN；无法证实时应保留 `None`，不要猜测。
- **死配置元数据**：`Candidate.limits` 只解析不消费，`Column.value` 被大量 TOML 填写但执行期不读取，`CandidateKind::Device` / `ResourceReader::device()` 无生产调用，空 `CUSTOM_FUNCTIONS` 链仍保留。v1 前应决定“接入真实消费”或删除，避免制造配置有效的假象。
- ENTITY 和 ifTable/ifXTable 仍有部分列号内联，可只收敛跨模块重复项，不必为每一列增加函数。
- `SnmpParams::retry`、`SnmpTuning::retry/retry_with_timeout`、`SwitchConfigError` 及若干 root re-export 无下游具名使用，可收紧可见性。
- 旧报告中的 `normalize_mac` 纯转发别名在当前代码中已不存在；多项历史 OID、walk 和数值问题也已修复，不应再按旧清单重复计算。

### 8. `foims-agent-service`

- episode 并发覆盖和事务提交前写聚合器，见优先修复表。
- 阈值查询的瞬时 DB 错误会和"未配置/JSON 损坏"一样返回默认禁用（`load_thresholds` 无缓存，每轮评估实时查询，错误只影响当轮）；应区分 DB 错误并重试或显式告警，避免告警静默失效，见 [alerts.rs:228-252](file:///home/oi-io/foims/crates/foims-agent-service/src/alerts.rs#L228-L252)。
- 历史接口先在 SQL 抽样到约 600 点，再调用 Rust `sample_series`，后者在生产路径基本不可达（SQL 已抽样到上限，二次抽样基本为空转）；SQL 的 `ceil` 分桶排除最新点属边界情形推断，未逐点验证。建议只保留一种抽样并显式保证末点，见 [agents_api.rs:540-603](file:///home/oi-io/foims/crates/foims-agent-service/src/agents_api.rs#L540-L603)。
- 证书续期请求体上限使用 `max_report_bytes`；当该值调到允许的 1 KiB 下限时，合法 PEM 请求可能在解析前被 413。应使用独立固定小上限，见 [report_server.rs:399-405](file:///home/oi-io/foims/crates/foims-agent-service/src/report_server.rs#L399-L405)。
- `handle_renew` 的 `_ctx` 完全未使用，却迫使测试构造完整 `ReportContext`，可删除该参数，见 [renew.rs:38-44](file:///home/oi-io/foims/crates/foims-agent-service/src/renew.rs#L38-L44)。
- `load_trap`、`load_agent` 无调用，实际启动走 `load_into`、保存走 `read_*`，可删除这两个包装。
- 指标聚合器的 hosts/watermark/fingerprint 没有回收逻辑，反复删除并以新 UUID 注册会持续增长；应按 active 主机对账，或只保留精简去重水位。
- SNMP/IPMI 轮询的信号量、JoinSet、计数和离线翻转基本同构，可抽通用编排，但协议采集和指标构造应保留。
- 管理员收件人 SQL 有两份，另在 notify 中还有 admin/secadmin 版本。合并时必须保留角色范围差异：Trap/agent 含 sysadmin，公共 `active_admin_ids` 不含。
- 删除监控主机是否同步清理 Agent 实时快照需产品确认；SNMP/IPMI worker 已有自己的注册表清理路径，不能一概视为未使用。

### 9. `foims-init`

- 普通索引被当唯一索引校验、IPv6 URL 缺少方括号，见优先修复表。
- `validate_table_columns` 只在数据库文件导入后调用；初始化建库和状态检查只查表/视图/索引。旧库缺列时可能被判完整，而 `CREATE TABLE IF NOT EXISTS` 不会补列，见 [init.rs:41-54](file:///home/oi-io/foims/crates/foims-init/src/handlers/init.rs#L41-L54)、[status.rs:99-116](file:///home/oi-io/foims/crates/foims-init/src/handlers/status.rs#L99-L116)。
- `pg_dump` 参数、空输出检查、安全写文件、文件名重试和半成品清理与 data-management 的 backup 重复，建议下沉 common。
- 删除数据库前先查一次是否存在，随后 `DROP IF EXISTS` 又连接执行；建库路径也有重复查库/收权。可统一“确保库存在”的连接 helper。
- `BCRYPT_COST` 无调用；`CreateOutcome` 的返回值在两个 handler 中均被忽略，可简化为 `Result<(), AppMessage>`。
- `ApiResponse` 再导出无调用。`url_encode_component`、`PgPassFile` 的再导出仍被 crate 内部使用，可改为直接引用 common 后删除旧路径，但不能按“完全无调用”处理。
- `InitError::Unauthorized` 没有生产构造点，可随错误层一起清理；`Forbidden` 有实际使用。

### 10. `foims-data-management`

- 组织导入只要求 `type_path` 能被任意模板解析，没有要求子节点继承父节点的 `template_id`；根节点也只要求“不含点”，而 API 要求根路径为 `"0"`。这可能产生跨模板父子树和非法根路径，见 [import/mod.rs:991-1051](file:///home/oi-io/foims/crates/foims-data-management/src/import/mod.rs#L991-L1051)。
- 拓扑连接和线缆业务键问题见优先修复表。
- 引用解析把设备查询等所有错误映射成“未找到/格式错误”，数据库故障会被转成 400；应只转换明确的格式或未找到错误，其余 `DataError` 原样传播，见 [resolve.rs:224-229](file:///home/oi-io/foims/crates/foims-data-management/src/import/resolve.rs#L224-L229)。
- `DataProvider::decrypt_password` 只有 trait 声明和 `AppState` 实现，无调用；可删除，`encrypt_password` 必须保留。
- 凭据列清单在 export/import 各维护一份；一个无 `await` 的脱敏函数在导出循环中逐行 `.await`，可改同步并共用常量。
- 表元数据分两次查询列信息和默认值，可一次 SELECT 完成。
- `DataError` 与 `AppError` 高度同构，同时实现 `IntoResponse` 和到 `AppError` 的转换，形成两套响应出口。建议直接复用 `AppError`，或提取共享错误分类/响应宏。

### 11. `foims-x509-management`

- CA 读取的权限/IO 错误会被当成 `None`，最终可能向前端返回 `ca_not_found`，与“不能把 IO 故障伪装成 404”的注释矛盾，见 [ca.rs:713-742](file:///home/oi-io/foims/crates/foims-x509-management/src/ca.rs#L713-L742)。建议返回 `Result<Option<_>, _>` 并传播非 NotFound 错误。
- 证书导入先改 CA、后验证叶子证书对的问题见优先修复表。
- CA 与证书生成的六个 DN 字段 trim/过滤/写入重复，可抽公共 DN 构造。
- “取首张 PEM 证书并解析”重复三处，可共享解析函数，但保留 CA 校验、私钥匹配和列表降级各自的错误语义。
- 原子写临时文件、fsync、继承权限、rename、清理在 CA、nginx 和 init 中有三份实现，可下沉 common。
- `CertManagerError` 只是 `AppError` 的 Validation/Conflict/NotFound/Internal 子集，可随错误层统一。
- 一个仅测试使用的证书命名 helper 已与生产的 `cert_stem_for + write_cert_pair_exclusive` 形成平行实现，建议让测试直接覆盖真实写入函数。

### 12. `foims-visualization`

- 反向物理连线可绕过应用预检和唯一索引：只对设备对做 LEAST/GREATEST，没有同步交换两端端口，见 [topology.rs:743-757](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L743-L757)。应将“设备+端口”作为整体规范化，或同时检查两个方向。
- 拓扑节点的 ARP IP 只按 `updated_at DESC` 排序，同批多行时间相同会不确定；且 `ip_address::TEXT` 可能带掩码。建议增加 `id` 次排序并统一 `host()`，见 [topology.rs:172-191](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L172-L191)。
- 自动发现会删除所有 `auto_discovered=true` 的物理连线，而 CSV 导入也允许写该列，可能删除导入数据。应移除一次性清理或增加可靠来源标识，见 [topology.rs:873-880](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L873-L880)。
- 空布局 ID 列表的删除分支在生产调用链不可达，因为请求校验要求至少一项；应决定允许空保存并放开校验，或删除死分支。
- 机柜查询用 `cabinet_id = ANY($1)` 后又以机位 ID 作为不可能的 None 回退，可改为非空 UUID 行类型。
- `VisualizationError::status_code/IntoResponse` 仅测试使用，handler 实际统一转 `AppError`；`Internal` 无生产构造，`ApiResponse` 再导出无外部消费。可直接复用 `AppError`，删除重复响应层。

### 13. `foims-scheduler`

- 手动/到期任务互斥锁口径不一致，见优先修复表。
- 手动执行与到期派发的结果分类、耗时、日志 JSON、状态写回重复，且事务语义不同。建议抽“执行结果 + 耗时 + details”构造函数，事务提交仍分别处理。
- 手写 cron 匹配器约 280 行，而现有 `tokio-cron-scheduler` 已使用 `croner`，并公开 `Cron::find_next_occurrence`。当前实现还有约 366 天扫描上限，`0 0 29 2 * *` 这类稀疏合法表达式可能计算失败并按一小时退避。建议用同一 parser 配置收敛，但保留现有输入校验和 i18n 错误映射，并补 2 月 29 日、5/6 字段、`L`、星期 7 等回归测试。
- `models.rs` 不定义模型，只为旧路径重导出 `ScheduledTask/TaskLog/DatabaseConfig`，并包含针对外部模型的序列化测试。可让使用方直接依赖 `foims-models`/`foims-common` 后删除该中转模块。
- `AtomicBool` 重叠守卫在模块级和 `add_system_job` 闭包内各定义一次，可复用 `SyncRunningGuard`。
- `task_advisory_lock_key` 与根程序手动执行路径重复，应放入 scheduler 共享，避免两处哈希算法以后漂移。

### 14. `foims-notify`

- `push` 的邮件失败阻断 Webhook 是首要问题，见优先修复表。
- `test_webhook_target` 与正式发送各自 match 三种渠道并调用相同发送函数，可抽 `send_to_target(target, title, body)`，同时保留测试与正式发送不同的错误传播策略。
- `SmtpConfigError::NotConfigured` 从未构造；“无配置”实际通过 `Ok(None)` 表达。可删除该变体并简化读取函数签名。
- IP 变更、设备换机、agent episode、Trap 都在逐管理员写站内通知；SNMP 事件已使用批量原语。可统一“收件人 ID → 批量行”的构造，但必须保留 Trap 的单条失败隔离和 agent episode 需要回写通知 ID 的差异。
- `send_notification_webhook` 只在 crate 内由 dispatch 调用，可收紧为 `pub(crate)`；是否保留公开 API 仍需考虑仓外调用。
- 未发现无意义的语言别名；`NotifyLang` 与系统日志语言是不同契约，不应强行合并。

### 15. `foims-services`

- 未发现整块死代码或无业务意义的服务抽象；`ManagedService`、`ServiceOp`、状态解析和 systemd 特例都有实际调用。
- `systemctl_show`、`systemctl_op`、`systemctl_restart_self` 仅 crate 内使用，可改为 `pub(crate)`。
- crate 根的 `ServicesError/ServicesResult` 再导出在仓内没有具名引用，但错误转换仍被 `?` 使用，不能删除错误类型或 `From` 实现。
- `find_unit_file`、`require_unit_file`、`SYSTEMD_UNIT_DIRS` 的根再导出主要是路径便利；若收紧导出，需先确认没有仓外运维工具直接依赖。
- 各 restart/reload/enable 方法重复 `require_unit_file + systemctl_op`，但重复很短且语义清楚，不建议再增加一层泛型封装。

### 16. `foims-ipmi`

- **中高**：设备只配置用户名或密码其中一项时，`to_ipmi_params_async` 返回 `None`，handler 随后用请求字段做 `or` 合并，会把设备已存在的另一项也丢掉，导致“只补一项仍报凭据缺失”。应分别保留 `username/password/auth_algo` 选项，完成请求覆盖后再统一校验，见 [core/mod.rs:39-61](file:///home/oi-io/foims/crates/foims-ipmi/src/core/mod.rs#L39-L61)、[handlers.rs:49-66](file:///home/oi-io/foims/crates/foims-ipmi/src/handlers.rs#L49-L66)、[handlers.rs:142-168](file:///home/oi-io/foims/crates/foims-ipmi/src/handlers.rs#L142-L168)。
- **中**：电源状态读取失败被降级为 `false`，随后作为确定的关机状态进入实时摘要和报告，见 [collect/mod.rs:88-101](file:///home/oi-io/foims/crates/foims-ipmi/src/collect/mod.rs#L88-L101)。应改三态或让本轮采集失败，不能把未知展示为关机。
- **中**：`cipher_suite` 对除 `sha256` 外的任意字符串都静默按套件 3（sha1 风格）处理；测试请求模型 `IpmiTestRequest` 又没有 validator 白名单（DeviceCreate/DeviceUpdate 有），非法算法可直接到达。应在请求校验和参数构造处显式拒绝。
- **中**：Get Sensor Reading 未检查响应 data[1] 的 “reading unavailable” 位；SDR 记录达到 512 上限后直接返回 Ok，可能得到静默截断的传感器清单。需按真机报文补充判断和不完整标记。
- **重复**：handler 手工复制 `guard_probe_ip` 的组播、链路本地、私网/ULA 判断，且日志仍使用 SNMP key，见 [handlers.rs:73-106](file:///home/oi-io/foims/crates/foims-ipmi/src/handlers.rs#L73-L106)。应直接复用 [net.rs:282-322](file:///home/oi-io/foims/crates/foims-common/src/net.rs#L282-L322)。
- `test_ipmi` 返回硬编码中文成功摘要，而前端只消费成功状态，不使用 `summary`；建议删除该载荷或改为规范 i18n 消息。
- `IPMI_LAN_PORT` 仅导出、无实际使用；`IpmiLiveSnapshot::failure` 未发现生产调用；`DecryptedIpmiCredentials` 只在内部使用。可收紧可见性或删除。
- `IpmiErrorExt` 只有 `Message(AppMessage)` 一个变体，且 `From<AppError>` 未见使用；可评估直接返回 `AppMessage`/`AppError`，但协议错误映射本身有价值，不建议连同删除。

## 三、共性结构问题

1. **错误层多套平行实现**  
   `DataError`、`VisualizationError`、`InitError`、`SchedulerError`、`ServicesError`、`CertManagerError` 与 `AppError` 高度同构，重复 SQLx 分类、HTTP 状态码、日志脱敏和 `From` 转换。  
   建议先统一 `DataError`、`VisualizationError`、`CertManagerError` 这三个纯子集；`InitError` 保留初始化所需语义，`SchedulerError` 保留任务执行分类，但可复用 common 的消息提取与转换辅助。

2. **旧路径再导出较多**  
   `scheduler::models`、`models::ApiResponse`、`init::ApiResponse`、`data-management::ok_json/DatabaseConfig`、`visualization::ApiResponse`、`auth::jwt::hash_password` 等都属于历史路径或内部便利层。  
   清理时应区分：
   - 完全无消费者：可直接删除；
   - crate 内部仍使用：先改 import，再删再导出；
   - validator 宏路径或仓外公共 API：不能仅凭 Grep 删除。

3. **SQL 过滤与行查询重复**  
   登录/操作日志、用户、网络、IP 明细、设备详情都存在 count/list 或详情/更新前后双套 SQL。优先抽 `push_filters`、固定列清单和单行读取函数，不要先引入复杂 ORM 或通用查询框架。

4. **重复通知与同步样板**  
   通知批量写入、SAVEPOINT、采集同步计数、轮询编排可局部收敛；但必须保留各业务不同的失败隔离、事务和收件人角色，不能为了“统一”改变语义。

## 四、建议整改顺序

1. **第一批：确定性数据/安全缺陷**  
   限流公式、任务互斥、初始化唯一索引、IP 过滤与批量事务、设备/组织字段清空、邮箱 2FA 与 SSO、PostgreSQL URL/pgpass。

2. **第二批：告警与导入一致性**  
   episode 并发、聚合器提交时机、通知双渠道、IPMI 凭据与电源状态、导入业务键和组织模板继承、CA 导入顺序。

3. **第三批：三态契约与 SQL 去重**  
   统一所有更新模型的“缺省/null/空值”语义，重新生成 TS 类型；再抽过滤条件、列清单、SAVEPOINT 和执行记录。

4. **第四批：死代码与导出面**  
   删除确认无消费的旧 re-export、测试专用 DTO、SNMP 死 profile 元数据和未使用包装；公共 `pub` API 删除前保留仓外调用确认。

完成代码修改后，应按项目规范执行 `cargo fmt`、全 workspace clippy 和测试；若修改请求/响应模型，还需运行 `bash da-scripts/gen-ts-types.sh` 并同步版本记录。本次仅审计，因此未触发这些步骤。
