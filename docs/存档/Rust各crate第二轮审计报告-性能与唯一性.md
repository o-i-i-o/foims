# FOIMS Rust 各 crate 第二轮审计报告：性能与数据唯一性

- 审计日期：2026-12-05
- 审计范围：根 crate 与 15 个子 crate，共 16 个审计单元。
- 审计目标：仅关注程序性能与数据唯一性/并发正确性，包括 N+1、事务与锁、批量写入、内存增长、唯一约束、规范化、upsert 业务键、并发检查与写入窗口。
- 审计方式：逐函数阅读 SQL、事务边界和调用链，对照 `foims-init` 建表代码、唯一索引、触发器、外键和导入规格；必要时沿调用方与前端/模型契约交叉核实。
- 验证边界：本次为只读静态审计，未修改代码，未运行编译、数据库并发复现、EXPLAIN 或压测。“已确认”指源码路径、SQL 与 DDL 成立；并发时序基于 PostgreSQL READ COMMITTED、MVCC、外键和唯一索引行为推导，实际复现与影响量级仍需运行时验证。
- 与第一轮的关系：不重复第一轮的代码风格、死代码、错误层重复及已报告缺陷；第一轮已有的事务、认证流程和性能问题仅在与本轮主题直接相关时简要引用。

## 一、优先级定义

| 级别 | 含义 |
|---|---|
| 高 | 可破坏数据不变量、造成数据静默丢失或错关联，或导致明显可用性风险，建议优先处理。 |
| 中 | 在特定并发时序、数据规模或部署形态下成立，影响明确，应排入近期整改。 |
| 低 | 主要为可量化的性能优化或防御性收紧，建议结合实测与业务确认处理。 |
| 待验证 | 是否成为实际瓶颈取决于数据量、图规模、硬件或真实执行计划，不应仅凭静态阅读直接加索引或重构。 |

## 二、建议优先修复的问题

| 优先级 | 位置 | 问题与影响 |
|---|---|---|
| 高（并发时序待复现） | [triggers.rs:77-113](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/triggers.rs#L77-L113)、[position.rs:190-246](file:///home/oi-io/foims/crates/foims-resource/src/position.rs#L190-L246) | 同柜 U 位重叠检查与 BEFORE 触发器均为普通查询，未锁 cabinet 行，也没有区间排他约束。并发插入不同名称的重叠机位时，双方可能都看不到对方未提交行，最终同时提交重叠区间。 |
| 高（并发时序待复现） | [position.rs:580-602](file:///home/oi-io/foims/crates/foims-resource/src/position.rs#L580-L602)、[workstation.rs:455-487](file:///home/oi-io/foims/crates/foims-resource/src/workstation.rs#L455-L487) | 删除机位/工位时先检查设备占用、后删除，但未先锁父行。设备若在 COUNT 后挂靠提交，删除仍会继续，FK `ON DELETE SET NULL` 会静默清空设备归属。 |
| 高（并发时序待复现） | [organization.rs:750-799](file:///home/oi-io/foims/crates/foims-organization/src/organization.rs#L750-L799)、[employee.rs:133-169](file:///home/oi-io/foims/crates/foims-organization/src/employee.rs#L133-L169) | 组织删除开始未锁组织行，员工创建仅做普通 EXISTS。并发时序下，新员工可能被 `ON DELETE CASCADE` 静默删除，或创建请求收到 FK 23503；房间、子组织并发也可能产生 FK 错误。 |
| 高 | [user.rs:295-306](file:///home/oi-io/foims/crates/foims-auth/src/user.rs#L295-L306)、[user.rs:372-407](file:///home/oi-io/foims/crates/foims-auth/src/user.rs#L372-L407) | 末位 admin/secadmin 保护只覆盖删除路径，不覆盖角色更新与禁用。删除路径已有咨询锁、目标行锁和计数，但更新路径未共用，两个并发降权/禁用请求可能使管理员数量归零。 |
| 中高 | [metrics_aggregator.rs:103-129](file:///home/oi-io/foims/crates/foims-agent-service/src/metrics_aggregator.rs#L103-L129) | 主机级 `ts <= watermark` 会丢弃乱序补报、跨桶晚到帧和同秒不同样本，即使桶仍在滞留期；已 flush 桶收到样本后又被 `ON CONFLICT DO NOTHING` 丢弃，造成指标点缺失。 |
| 中高 | [export.rs:440-451](file:///home/oi-io/foims/crates/foims-data-management/src/export.rs#L440-L451)、[export.rs:549-574](file:///home/oi-io/foims/crates/foims-data-management/src/export.rs#L549-L574)、[backup.rs:19-50](file:///home/oi-io/foims/crates/foims-data-management/src/backup.rs#L19-L50) | 全量导出把每表 JSON、全部 CSV、文件列表和 ZIP 字节同时驻留内存；`pg_dump.output()` 也完整收集 stdout。大库或全量导出存在 OOM 风险。 |
| 中高 | [resolve.rs:287-319](file:///home/oi-io/foims/crates/foims-data-management/src/import/resolve.rs#L287-L319) | 拓扑成员所属连接仅按设备对与类型取最早一条，未使用端口和 label，也不校验成员设备、side 与连接端点。同一设备对存在多条物理连接时可能错挂，并撞 `(connection_id, device_port_id)` 唯一约束。 |
| 中高 | [entity.rs:115-198](file:///home/oi-io/foims/crates/foims-resource/src/device/entity.rs#L115-L198)、[cdp.rs:83-89](file:///home/oi-io/foims/crates/foims-resource/src/device/cdp.rs#L83-L89) | 同设备并发采集无互斥或采集代次：旧批次的 `NOT ANY(seen)` 删除可能删掉新批次仍看到的实体，CDP 还可能基于过期基线生成错误事件。 |

## 三、分 crate 审计结果

### 1. 根 crate（`src/`）

#### 任务日志无限增长且缺少匹配索引

- **中**：[logs.rs:12-16](file:///home/oi-io/foims/crates/foims-data-management/src/logs.rs#L12-L16) 的日志清理目标只有 `operation_logs`、`login_logs` 和 `notifications`；全仓未发现 `DELETE FROM task_logs`，手动清理与定时清理均不覆盖它。
- [scheduled_task.rs:508-527](file:///home/oi-io/foims/src/system/scheduled_task.rs#L508-L527) 又按 `task_name` 过滤、按 `start_time DESC` 排序并做 COUNT。[indexes.rs:31-44](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/indexes.rs#L31-L44) 没有 `task_logs` 索引。
- 建议：将任务日志纳入保留期清理；增加 `(task_name, start_time DESC)` 与 `(start_time DESC)` 索引。大分页是否改游标应结合实际查询深度决定。

#### 配置文件非原子写入

- **中**：[store.rs:198-217](file:///home/oi-io/foims/src/system/config/store.rs#L198-L217) 直接 `tokio::fs::write` 截断覆盖 config.toml，写后读取校验无法防止写入中崩溃或断电造成的半文件。
- 建议：同目录临时文件写入、fsync、rename，并保留原文件权限；必要时保留上一份可启动备份。

#### 通知已读更新放大写入

- **低**：[notification.rs:132-135](file:///home/oi-io/foims/src/log/notification.rs#L132-L135) 的批量已读没有 `read = false` 条件，会重复更新全部历史已读行，放大 WAL 与锁竞争。
- 建议：仅更新未读行；是否增加 `(user_id, read, created_at DESC)` 或未读部分索引，应结合列表查询 EXPLAIN 决定。

### 2. `foims-common`

- **中低**：[rate_limit.rs:218-244](file:///home/oi-io/foims/crates/foims-common/src/rate_limit.rs#L218-L244) 的“先查后插”不是原子操作。并发首请求可同时 miss 并各自插入新桶，削弱突发期限流。建议使用 `DashMap::entry` 原子占用后计数。
- `PgPool::clone()` 只克隆连接池句柄，成本较低；`get_conn` 的连接数指标更新也不是主要热点，不列为性能缺陷。
- 第一轮的限流加权公式、PoolConfig 钳制、pgpass 转义和密钥文件权限问题不在此重复。

### 3. `foims-models`

- 未发现独立的数据库唯一性缺陷。用户、组织、设备等唯一约束必须以 DDL 为准，不能仅因请求模型没有 validator 就判断“数据库无唯一约束”。
- 模型层需要配合统一标识符规范化：用户名字段长度校验允许首尾空格，`validate_username_no_at` 只禁止 `@`，不会 trim；邮箱同样没有统一小写化。

### 4. `foims-auth`

#### 用户名/邮箱规范化与唯一索引、登录口径不一致

- **中高**：[users.rs:7-10](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/users.rs#L7-L10) 为普通大小写敏感 UNIQUE；创建用户原样写入（[user.rs:145-199](file:///home/oi-io/foims/crates/foims-auth/src/user.rs#L145-L199)），登录只对输入 trim（[login/mod.rs:61-110](file:///home/oi-io/foims/crates/foims-auth/src/login/mod.rs#L61-L110)）。
- 直接调用 API 创建 `" alice"` 后，无法以 trim 后的 `alice` 登录；大小写不同的邮箱可重复，造成身份标识与密码重置目标歧义。
- 建议：创建、更新、LDAP/SSO 自动建号、登录统一 trim/lower，或使用 citext/表达式唯一索引，并制定存量清洗方案。

#### 外部账号并发首登的冲突处理过粗

- **中**：[token.rs:432-464](file:///home/oi-io/foims/crates/foims-auth/src/login/token.rs#L432-L464) 把任意 23505 都视为邮箱冲突，然后以相同用户名和占位邮箱重试；若实际冲突来自 username，会再次撞唯一约束并返回 500。
- 建议：按约束名区分 username/email 冲突；username 冲突应重查既有行，或使用原子 upsert 消除“先查后插”窗口。

#### 密码历史校验存在并发窗口

- **中**：[password_policy.rs:158-184](file:///home/oi-io/foims/crates/foims-auth/src/password_policy.rs#L158-L184) 在更新事务外读取当前密码与最近历史，也未锁用户行。两个并发改密可同时基于旧历史通过，最后写入覆盖。
- 建议：在改密事务内锁用户行，并重查当前密码和最近 N 条历史。

#### 每请求鉴权数据库往返

- **低中**：[middleware.rs:75-108](file:///home/oi-io/foims/crates/foims-auth/src/login/middleware.rs#L75-L108) 先查吊销 token，再查用户状态与吊销点。可合并为一条 CTE/联接查询。
- 不建议为性能直接缓存吊销状态或用户启用状态，除非具备主动失效机制，否则会改变“禁用/吊销立即生效”的安全语义。

### 5. `foims-organization`

- 组织删除与员工挂靠、房间/子组织创建的并发竞态见第二节。
- **低**：[organization.rs:417-474](file:///home/oi-io/foims/crates/foims-organization/src/organization.rs#L417-L474) 创建组织时沿父链最多执行 10 次串行 SELECT。可利用父行已有层级字段，或用递归 CTE 一次取得深度。
- **低**：[organization.rs:760-794](file:///home/oi-io/foims/crates/foims-organization/src/organization.rs#L760-L794) 删除前用 COUNT 判断子组织、房间、员工是否存在，只为比较是否大于零。非展示场景可改 `EXISTS/LIMIT 1`，减少大组织下的扫描。
- **低**：组织与模板名称未统一 trim。直接调用 API 可让 `"a"` 与 `"a "` 并存并绕过同名预检；应统一规范化后再查重与写入。
- 已核实：`organizations(parent_id,name)` 与 `employees(org_id,name)` 均为 `UNIQUE NULLS NOT DISTINCT`，`org_templates.name` 也有 UNIQUE；`type_path` 不唯一属于正常业务（同一类型可有多个兄弟节点），不是缺陷。

### 6. `foims-resource`：设备域

#### 同设备并发采集缺少串行化或代次控制

- **中高**：[entity.rs:115-198](file:///home/oi-io/foims/crates/foims-resource/src/device/entity.rs#L115-L198) 的逐行 upsert 与 `NOT ANY(seen_ent)` 删除、[cdp.rs:83-89](file:///home/oi-io/foims/crates/foims-resource/src/device/cdp.rs#L83-L89) 的旧基线 diff 都假设同一设备只有一轮同步。
- 手动同步、定时任务和不同采集路径并发时，旧批次可能后删除新批次仍看到的实体，或基于过期邻居基线产出新增/消失事件。
- 建议：按设备串行化采集与落库；若必须允许并发，则引入采集代次/完成时间，禁止旧批次覆盖或删除新批次结果。

#### 逐行 upsert 与 SAVEPOINT 拉长采集事务

- **中**：[entity.rs:119-198](file:///home/oi-io/foims/crates/foims-resource/src/device/entity.rs#L119-L198) 等路径每行一次数据库往返，ARP、MAC、传感器同步也有类似结构。记录较多时，数据库往返和事务持续时间随数量线性增长。
- 建议：批量 `VALUES` upsert；错误隔离可按批或按行保留，不必每行一个 SAVEPOINT。实施时应保留现有“单行失败不拖垮整轮采集”的语义。

#### 机位是否允许一位多设备需要业务确认

- **待业务确认**：[devices.rs:52-56](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/devices.rs#L52-L56) 只限制工位与机位互斥，没有 `position_id` 唯一约束；创建设备也只检查机位存在及房间一致（[crud.rs:237-257](file:///home/oi-io/foims/crates/foims-resource/src/device/crud.rs#L237-L257)）。
- 若业务要求“一位一机”，当前可重复或并发上架多台设备，应增加唯一索引并在创建/移动时锁机位；若允许一个 U 位区间内放置多台设备，则不应视为缺陷。

#### 设备名称未 trim

- **低**：[crud.rs:268-275](file:///home/oi-io/foims/crates/foims-resource/src/device/crud.rs#L268-L275) 与 `(room_id,name)` 唯一索引均按原始文本，`"SW1"` 与 `" SW1 "` 可并存。建议与组织、用户等资源统一名称规范化口径。

### 7. `foims-resource`：IP、房间、机柜与机位

- U 位重叠、删除机位/工位的并发竞态见第二节。
- **中**：[batch.rs:97-250](file:///home/oi-io/foims/crates/foims-resource/src/ip/batch.rs#L97-L250) 最多 500 条，每条串行执行 IP 查重、设备/房间、网段、网卡及 INSERT 等多次往返。建议批量预取设备、网卡、网段和已占用 IP，再分批写入。
- **待 EXPLAIN**：[list.rs:191-215](file:///home/oi-io/foims/crates/foims-resource/src/ip/list.rs#L191-L215) 的 count/data 均展开多表视图，默认时间排序、状态过滤及 `host()/inet` 地址排序可能无法利用现有索引。应基于真实数据量和执行计划补复合/部分索引，避免盲目新增。
- **低**：[options.rs:24-34](file:///home/oi-io/foims/crates/foims-resource/src/options.rs#L24-L34) 的九类下拉均无 LIMIT/分页，设备等表增长后每次全量读取并排序。建议增加搜索、分页或数量边界。
- 已确认：自动 IP 分配有同子网咨询锁（[assign.rs:236-264](file:///home/oi-io/foims/crates/foims-resource/src/ip/assign.rs#L236-L264)），且 [ips.rs:19](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/ips.rs#L19) 有 `uq_interface_ips_ip_address` 全局唯一约束，不存在“并发自动分配重复 IP 且无兜底”的问题。

### 8. `foims-snmp` 与 `foims-ipmi`

- 除落库批量化和设备级并发外，未发现新的业务键与唯一索引错配；接口、实体、传感器、VLAN、LAG、PoE、LLDP、ARP 的冲突目标基本匹配。
- **待压测**：IPMI 实时采集在短周期内完整枚举 SDR 并逐传感器读取，实时与 5 分钟轮询使用独立信号量，同设备可能并发。设备/BMC 较多时可能放大会话与请求压力，需结合真机数量、BMC 性能和采集耗时决定是否增加设备级互斥、SDR 缓存或降频。
- 第一轮已报告的重复 walk、实体两次会话、电源状态降级、凭据合并和 cipher 回退问题不在此重复。

### 9. `foims-agent-service`

#### 指标聚合水位丢弃乱序与同秒样本

- **中高**：见第二节。修复时应区分“重复重放”与“晚到有效样本”，按桶维护水位/序号；对已落库桶需明确采用合并、幂等忽略还是禁止晚到策略，不能继续依赖主机全局最大时间。

#### 滚降版本依赖可被删除的源行最大 ID

- **中**：[tasks.rs:296-353](file:///home/oi-io/foims/crates/foims-agent-service/src/tasks.rs#L296-L353) 以 `_src_max_id = max(id)` 判断是否有迟到 5 分钟桶需要重滚；[tasks.rs:149-152](file:///home/oi-io/foims/crates/foims-agent-service/src/tasks.rs#L149-L152) 又会按保留期删除源行。
- 在保留期边界或人工清理后，小时内 `max(id)` 可能变化，触发不必要的重滚；若源行已只剩子集，`rollup_metrics` 会用剩余子集覆盖已有 1h 汇总。
- 建议：使用独立脏小时表、持久化高水位或明确的数据源版本，不把“删除后的最大 id”当作完整性依据。

#### flush 串行逐行写入

- **中**：[metrics_aggregator.rs:148-178](file:///home/oi-io/foims/crates/foims-agent-service/src/metrics_aggregator.rs#L148-L178) 按 host-bucket 串行逐行 await，失败桶全部回推并在下一轮重试。DB 中断或积压时吞吐可能不足，内存持续增长。
- 建议：批量写入、限制每轮重试量，并增加退避/熔断和积压指标。

#### 通知刷新无法使用主键索引

- **低**：[persist.rs:31-43](file:///home/oi-io/foims/crates/foims-agent-service/src/alert_episode/persist.rs#L31-L43) 使用 `id::text = ANY(string_to_array(...))`，主键列被函数包装。通知表增大后，静默窗口刷新可能退化为全表扫描。
- 建议：直接绑定 `Uuid[]`，写成 `id = ANY($1::uuid[])`。

- 已确认：`host_metrics_history(agent_id, granularity, collected_at)` 唯一索引与 5min/1h 两处 `ON CONFLICT` 完全匹配，未发现重复时间点问题。

### 10. `foims-init`

- **中**：[database_ops.rs:130-144](file:///home/oi-io/foims/crates/foims-init/src/handlers/database_ops.rs#L130-L144) 及数据库导入路径只在入口消费验证码，备份、删库、重建和 psql 阶段没有统一操作锁。两个先后通过验证的请求可交错执行。
- 建议：以初始化操作级互斥锁覆盖完整流程，而不是只保护验证码检查。由于这些接口仅在 init 模式开放，严重度低于普通业务并发问题。
- 第一轮的“普通索引被当唯一索引校验”和 IPv6 URL 问题不在此重复。

### 11. `foims-data-management`

- **中高**：拓扑成员连接解析错配风险见第二节。
- **中**：[import/mod.rs:216-253](file:///home/oi-io/foims/crates/foims-data-management/src/import/mod.rs#L216-L253) 的导入循环逐行执行“查键 + 写入 + 校验”，IP 归属、设备位置、组织父链和功率 SUM 等仍有大量逐行查询。大文件会产生明显往返开销和长事务。建议批量预载引用与上下文，将校验改为集合查询。
- **中低**：导入 upsert 普遍先 SELECT 后 INSERT，没有 `ON CONFLICT`。并发导入同一不存在键时，一方可能撞唯一约束并使整批回滚。建议原子 upsert，或按约束名进行有限冲突重试。
- **低**：[cabinets.rs:33](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/cabinets.rs#L33) 的 `UNIQUE(cabinet_id,name)` 不覆盖 NULL，游离机位可同名重复。当前 API 已强制 cabinet_id（[position.rs:182-188](file:///home/oi-io/foims/crates/foims-resource/src/position.rs#L182-L188)），但导入和存量结构仍需关注。若保留可空模型，应改为 `NULLS NOT DISTINCT` 并先清理存量。
- 导出与备份内存风险见第二节。

### 12. `foims-visualization`

#### 布局全量覆盖保存的并发丢失更新

- **中低**：[layout.rs:153-194](file:///home/oi-io/foims/crates/foims-visualization/src/layout.rs#L153-L194) 未锁房间，也没有 revision。两个客户端同时保存时，一方的删除与 upsert 可覆盖另一方结果，最终状态不等于任一请求的完整期望状态。
- 若产品要求多人协作，应锁父行或引入版本号；若明确采用“最后写入者生效”，可降低优先级并在接口文档中说明。

#### 自动发现节点插入存在并发唯一冲突

- **中低**：[topology.rs:846-871](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L846-L871) 使用 `INSERT ... SELECT ... WHERE NOT EXISTS`，没有 `ON CONFLICT`。并发自动发现可能同时判断节点缺失，败者撞 `topology_nodes.device_id` 唯一约束。
- 建议：增加 `ON CONFLICT DO NOTHING`，并将节点补建与连线清理放入同一事务。

#### 大图路径展开与 ARP 子查询需实测

- **待验证**：[topology.rs:305-371](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L305-L371) 每次从全部物理接口和双向线缆递归最多 8 跳，再全量去重；稠密大图可能出现路径膨胀。
- [topology.rs:181-183](file:///home/oi-io/foims/crates/foims-visualization/src/topology.rs#L181-L183) 的每节点最新 ARP 相关子查询只有 `(device_id)` 索引（[indexes.rs:22](file:///home/oi-io/foims/crates/foims-init/src/schema/tables/indexes.rs#L22)），节点多时需逐设备排序。
- 建议：先用真实图规模和 EXPLAIN 验证，再决定增加 `(device_id, updated_at DESC)`、批量 LATERAL，或物化/缓存派生连接关系。

### 13. `foims-scheduler`

- 已核实 `scheduled_tasks.name` 有 UNIQUE，系统任务播种的 `ON CONFLICT(name)` 正确。
- `task_type` 允许用户创建多个同类型计划任务，不应强制唯一。
- 本轮新增问题主要是 `task_logs` 保留与索引，已在根 crate 章节列出；手动/到期执行锁边界属于第一轮已知问题。

### 14. `foims-notify`

- **低中**：IP 变更、设备换机、agent episode、Trap 等通知存在“先 LIKE 查重、再逐管理员 INSERT”的重复查询。可统一批量抑制查询与批量收件人行构造。
- 合并时必须保留差异：Trap 的单条失败隔离、agent episode 需要回写通知 ID、不同事件的收件人角色范围不同。
- 邮件失败阻断 Webhook 是第一轮已知问题，不在此重复。

### 15. `foims-x509-management`

- 本轮未发现新的唯一键错配或明显数据库性能热点。
- 证书、nginx 配置文件的并发读改写及检查后删除属于文件系统竞态，可与配置原子写统一考虑加锁和 rename 前复查，但优先级低于上述数据库数据不变量问题。

### 16. `foims-services`

- 未发现新的性能或唯一性问题。
- `ManagedService`、`ServiceOp`、systemd 状态解析与服务操作均有实际调用，不属于高频数据库路径。

## 四、已排除的疑似误报

以下结论经 DDL、索引或调用链核实不成立，或已有兜底：

1. **“用户、组织、设备完全没有唯一约束”不成立。** `users.username/email`、`organizations(parent_id,name)`、`employees(org_id,name)`、`devices(room_id,name)`、`org_templates.name`、`scheduled_tasks.name` 均有真实唯一约束。问题主要是规范化不一致、更新路径竞态和冲突处理，而不是“数据库完全没有唯一性保护”。
2. **IP 自动分配并非无锁裸查。** 同子网自动分配使用咨询锁，`interface_ips.ip_address` 也有全局唯一索引。
3. **指标与多数采集表的冲突目标匹配。** `host_metrics_history`、设备接口、实体、传感器等 upsert 的 `ON CONFLICT` 列与真实唯一索引一致。
4. **`PgPool` clone 不是显著性能问题。** 它是连接池句柄克隆，不应按普通深拷贝报告。
5. **`type_path` 不唯一不是缺陷。** 同一组织类型允许对应多个实际组织节点。
6. **机位多设备是否违反唯一性取决于业务基数。** DDL 只保证空间挂载点互斥，未声明一位一机；在产品确认前不能直接认定为重复数据缺陷。

## 五、建议整改顺序

1. **第一批：数据不变量竞态。** 修复 U 位重叠、position/workstation/organization 删除与挂靠竞争、末位管理员更新保护；统一父行锁顺序，避免引入死锁。
2. **第二批：指标与采集正确性。** 修复聚合器乱序水位、滚降版本依据、同设备采集互斥或代次控制。
3. **第三批：标识符规范化与原子写入。** 统一用户、组织、设备名称的 trim/大小写口径；处理外部账号首登、密码历史和并发导入的 upsert 冲突。
4. **第四批：大数据量与长期运行风险。** 清理 `task_logs` 并补索引；导出/备份流式化；导入、批量 IP 和指标 flush 批量化。
5. **第五批：需实测的索引与拓扑优化。** 用真实数据、EXPLAIN 和压测验证 IP 列表、日志搜索、ARP 子查询、拓扑展开及 IPMI 采集压力，避免盲目加索引或过度缓存。

完成代码修改后，应按项目规范执行 `cargo fmt`、全 workspace clippy 和测试；若修改请求/响应模型或数据库结构，还需同步生成 TS 类型、更新 `foims-init` 建表代码与 `check.rs` 校验清单，并按 `docs/dev_version.md` 更新版本记录。

## 六、后续验证建议

- 对 U 位重叠、父资源删除、组织删除、末位管理员、外部账号首登和密码历史编写并发集成测试，使用两个事务精确控制时序。
- 对指标乱序、同秒样本、跨桶晚到、保留期清理后的重滚编写确定性单元/集成测试。
- 对导出与备份使用接近生产规模的数据集测量峰值内存；对批量导入和 flush 测量数据库往返、事务时长与积压恢复能力。
- 对 IP 列表、任务日志、ARP 子查询和拓扑路径获取真实 EXPLAIN（ANALYZE/BUFFERS），再决定索引或物化方案。
