# SNMP Trap 与 Agent 服务配置 DB 化及热重载设计

> 状态：设计稿（未实施）
> 范围：`[snmp.trap]` 与 `[agent]` 两段配置的存储迁移与运行时热重载
> 不在范围：`[database]`、`[jwt]`、`[server.listen]`、`[init]`、`[i18n]`、`[snmp.live]`、`[ipmi]`

---

## 1. 目标与结论

### 1.1 目标

1. 将 SNMP Trap 接收与 Agent 上报服务的配置从 `/etc/foims/config.toml` 迁移到数据库
   `system_configs`，与 SMTP / Webhook / LDAP / SSO / 告警阈值等既有配置面统一。
2. 配置保存后**无需重启进程**即生效；监听参数（端口/地址/开关）变化时由监管任务重建监听器。
3. 迁移后 Trap v3 USM 密码由 TOML 明文改为 AES-256-GCM 密文落库。

### 1.2 结论

- 存储迁移**无表结构变更**：`system_configs(config_type,key,value)` 已存在且 `check.rs` 已登记，
  不需要新表、不需要 `upgrade/` DDL，也不需要改 `foims-init`。
- 热重载**不能只靠共享配置槽**：`SharedConfig`（`ArcSwap<Config>`）只保证「值可即时读取」，
  Trap 的 `NotificationReceiver` 与 Agent 的 `quinn::Endpoint` 都是启动时一次性构建，
  必须引入「配置变更通知 + 监管任务重建」。
- 保留期、离线倍数这类被系统定时任务消费的参数，当前在启动时播种进 `scheduled_tasks`
  并被任务闭包捕获，运行时改 DB 任务行**不会生效**（调度器重载只读 `NOT is_system`），
  需一并改造，否则「热重载」名不副实。

---

## 2. 现状与约束

### 2.1 现状

| 组件 | 定义 | 启动装配 | 当前热更能力 |
|---|---|---|---|
| Trap 接收 | `crates/foims-common/src/config.rs` `SnmpTrapConfig` | `src/main.rs` 调用 `start_trap_receiver`，传入配置克隆 | 无（全部冻结） |
| Agent 上报 | 同文件 `AgentConfig` | `src/main.rs` 调用 `report_server::spawn_report_server_task` | 部分：令牌、payload 上限、上报地址每请求读取 |
| 保留期/离线倍数 | `AgentConfig` 字段 | `src/main.rs` `seed_system_tasks` 写入 `scheduled_tasks.config` | 无（重启才重算） |

已经按「读取时取最新值」实现的字段（本次改造可直接沿用该模式）：

- `agent.enrollment_token`：`crates/foims-agent-service/src/ingest.rs` `ingest()` 每请求读共享槽；
- `agent.max_report_bytes`：`crates/foims-agent-service/src/report_server.rs` `ReportContext::max_report_bytes`；
- `agent.use_public_url` / `agent.report_url_override`：`crates/foims-agent-service/src/api.rs` 组包时读取；
- `snmp.timeout_secs` / `snmp.retries`：`AppState::store_config` 同步调用 `set_snmp_tuning`。

### 2.2 为什么监听器必须重建

- `crates/foims-agent-service/src/trap.rs` `build_receiver()`：community 白名单、USM 用户表、
  authoritative engine 全部固化在 `NotificationReceiver` 实例中，`start_trap_receiver()` 只在启动时调用一次。
- `crates/foims-agent-service/src/report_server.rs` `spawn_report_server_task()`：`quinn::Endpoint`
  在 spawn 时按 `agent.bind_endpoint()` 构建，之后不再读取地址与开关。

### 2.3 约束

- 项目无迁移框架，数据库结构变更需同步 `foims-init` 与 `check.rs`；本次仅用 KV 表，无结构变更。
- 禁止惯性回退：配置读取失败、解析失败不允许静默替换为默认值后继续运行。
- `v1.0.0` 前接受破坏性变更，不为平滑过渡保留双读逻辑。
- 敏感值落库一律 AES-256-GCM（`foims_common::crypto::{encrypt_password_async, decrypt_password_async}`），
  回显一律掩码。

---

## 3. 存储设计

### 3.1 键位

| `config_type` | `key` | 内容 | 说明 |
|---|---|---|---|
| `snmp_trap` | `config` | JSON（见 3.2） | 整段替换，含 community / USM 用户 |
| `agent_service` | `config` | JSON（见 3.3） | 不含注册令牌 |
| `agent_service` | `enrollment_token` | 密文单值 | 令牌独立成行，避免与表单保存互相覆盖 |

令牌独立成行的理由：`AgentServiceCard` 保存时不携带令牌（仅系统设置页展示/重新生成），
与 `config` 同 JSON 会迫使每次保存做「读-改-写密文」，既增加泄露面也增加并发写坏风险；
独立行后重新生成是单条 UPSERT，语义与现有 `POST /api/agents/enrollment-token/regenerate` 一致。

### 3.2 Trap JSON 结构

```json
{
  "enabled": true,
  "bind_addr": "0.0.0.0",
  "port": 162,
  "communities": [
    { "community": "public", "username": "核心交换机" }
  ],
  "users": [
    {
      "username": "trapuser",
      "auth_protocol": "sha256",
      "auth_password_enc": "<AES-GCM Base64>",
      "priv_protocol": "aes128",
      "priv_password_enc": "<AES-GCM Base64>"
    }
  ],
  "cooldown_secs": 30
}
```

字段约束与现有校验保持同口径：

- `port` 必须满足 `is_valid_trap_port`（162 或 1025-65534）；
- `bind_addr` 非空；
- `auth_protocol` 为空表示 noAuth，`priv_protocol` 非空时 `auth_protocol` 必须非空；
- `cooldown_secs` 允许 0（表示不冷却）。

### 3.3 Agent JSON 结构

```json
{
  "enabled": true,
  "bind_addr": "[::]",
  "port": 9100,
  "max_report_bytes": 262144,
  "archive_retention_days": 30,
  "rollup_retention_days": 365,
  "snmp_event_retention_days": 30,
  "offline_factor": 3,
  "use_public_url": false,
  "report_url_override": ""
}
```

约束：`port` 满足 `is_valid_agent_port`；`max_report_bytes >= 1024`；三个保留期 1-3650；
`offline_factor >= 2`；`bind_addr` 非空。与 `src/system/config/store.rs` `validate_config_for_save` 现有规则一致。

### 3.4 敏感值与掩码语义

| 字段 | 落库 | 回显 | 保存时 |
|---|---|---|---|
| `users[].auth_password` / `priv_password` | AES-GCM 密文 | `***` | `***` 或空 → 按用户名匹配 DB 现值还原；新用户密码原样加密 |
| `enrollment_token` | AES-GCM 密文 | `***` | 空或 `***` → 保留 DB 现值 |
| 其余字段 | 明文 | 明文 | 整段覆盖 |

沿用现有 `mask_snmp_trap_secrets` / `restore_snmp_trap_secrets` 的语义，只把「磁盘配置」换成「DB 现值」。
解密失败必须返回错误（启动期 fail-fast，保存期 500），不允许以空密码降级运行。

### 3.5 存量配置的一次性导入（决策 D-1）

迁移版本首次启动时，若 `snmp_trap/config`、`agent_service/config` 行不存在，且 TOML 中仍有对应段，
则读取 TOML 值加密后写入 DB 并记日志；之后 DB 为唯一事实源。

- 该导入**只执行一次**，以「DB 行不存在」为触发条件，不做运行期回退；
- 下一个版本删除导入函数与 TOML 字段（明确标注 `#[deprecated]` 不采用，直接删除）；
- 若选择不导入，则存量部署升级后 Trap 白名单与 USM 用户清空、Agent 关闭，需人工重配。
  这是破坏性变更，需在发布说明中明确。

**推荐：执行一次性导入**，避免生产升级静默丢失 Trap 白名单（Trap 白名单丢失会导致全部 v1/v2c 通知被拒）。

---

## 4. 读取路径

### 4.1 启动顺序调整

当前顺序（`src/main.rs`）：

```
Config::load()            // 403
日志/密钥检查              // 419-463
pool 创建                 // 469-481
Trap 启动                 // 499-507
... 任务播种/调度器        // 595-753
AppState::new             // 804
Agent 上报服务启动         // 831
```

调整为：

```
Config::load()                            // 仅文件段（trap/agent 段忽略或仅用于一次性导入）
日志/密钥检查
pool 创建
if pool: agent_service::config_store::load_into(&mut config, pool).await?
          // 读 DB → 解密 → 覆盖 config.snmp.trap / config.agent
          // DB 查询失败 / JSON 解析失败 / 解密失败 → log_error + 退出进程
          // 行不存在 → Default（Trap 关闭、Agent 关闭）+ 一次性导入（3.5）
Trap 启动                                 // 传入 SharedConfig + 变更通知
任务播种                                  // 保留期/离线倍数见 5.3
AppState::new                             // 已含 DB 覆盖后的配置
Agent 上报服务启动                         // 监督任务，见 5.2
```

初始化模式（`init.enabled = true`）无连接池：不读取 DB，Trap/Agent 均不启动（与现状一致）；
初始化完成后重启进程进入正常模式，此时才生成注册令牌并写库。

### 4.2 读取接口

新增 `crates/foims-agent-service/src/config_store.rs`（归属与 `alerts.rs` 相同的「配置面」职责）：

```rust
pub async fn load_into(config: &mut Config, pool: &PgPool) -> Result<(), AppError>;
pub async fn load_trap(pool: &PgPool) -> Result<SnmpTrapConfig, AppError>;
pub async fn load_agent(pool: &PgPool) -> Result<AgentConfig, AppError>;
pub async fn save_trap(pool: &PgPool, config: &SnmpTrapConfig) -> Result<(), AppError>;
pub async fn save_agent(pool: &PgPool, config: &AgentConfig) -> Result<(), AppError>;
pub async fn load_or_init_enrollment_token(pool: &PgPool) -> Result<String, AppError>;
pub async fn regenerate_enrollment_token(pool: &PgPool) -> Result<String, AppError>;
```

- `load_*` 返回解密后的明文结构（进程内使用，不落盘）；
- `save_*` 接收明文结构，内部加密后写库；
- 所有 upsert 统一 `ON CONFLICT (config_type, key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()`。

### 4.3 读取点矩阵

| 位置 | 改动 |
|---|---|
| `src/main.rs` `Config::load()` | 保留文件加载；新增 DB 覆盖（4.1） |
| `src/main.rs` 令牌生成块（438-456） | 删除文件写回，改为 `load_or_init_enrollment_token` |
| `src/system/config/store.rs` `load_effective_config` | 统一「文件加载 + DB 覆盖」helper，禁止各处自行拼装 |
| `src/system/config/basic.rs` `get_system_config` / `backup_config` | 继续读 `config_snapshot()`（已含 DB 值），掩码逻辑不变 |
| `crates/foims-agent-service/src/trap.rs` | 改为监督任务，配置由共享槽读取（5.1） |
| `crates/foims-agent-service/src/report_server.rs` | 改为监督任务（5.2） |

建议在 `foims_common::config` 增加：

```rust
pub async fn load_effective(pool: Option<&sqlx::PgPool>) -> Result<Config, ConfigLoadError>;
```

由主 crate 与 `src/system/config/store.rs` 共用，避免 7 处调用点重复「文件 + DB」合并逻辑。
`foims-common` 已有 `sqlx` 依赖，不新增依赖方向。

---

## 5. 热重载设计

### 5.1 配置变更通知

`SharedConfig` 是 `Arc<ArcSwap<Config>>`，没有变更订阅能力。新增轻量通知器，避免改变量类型别名：

```rust
// crates/foims-common/src/config.rs
#[derive(Clone)]
pub struct ConfigNotifier {
    tx: tokio::sync::watch::Sender<u64>,
}

impl ConfigNotifier {
    pub fn new() -> Self;
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64>;
    pub fn bump(&self); // send_modify(|v| *v = v.wrapping_add(1))
}
```

- `AppState::store_config` 在 `config.store(...)` 后调用 `notifier.bump()`；
- `AppState` 持有 `Arc<ConfigNotifier>`，启动时传给 Trap / Agent 监督任务；
- 直接改库（不经 API）不会触发重载，当前单实例架构下不处理；多实例部署时再改为 DB 轮询或
  `LISTEN/NOTIFY`（列为开放问题 Q-1）。

### 5.2 Trap 监管任务

`start_trap_receiver` 改为：

```rust
pub fn start_trap_receiver(
    pool: sqlx::PgPool,
    config: SharedConfig,
    changes: watch::Receiver<u64>,
    shutdown: ShutdownReceiver<()>,
);
```

内部状态机：

```
active: Option<{ fingerprint, receiver, local_addr }>
desired = config.load().snmp.trap.clone()

loop select:
  变更信号 => desired = 重新读取
  shutdown => return
  receiver.recv() => 处理通知（读取当前 desired 的 cooldown_secs）
  重试定时器 => 若 active 指纹 != desired 指纹，重试重建
```

差异分级：

| 变化字段 | 处理 | 说明 |
|---|---|---|
| 仅 `cooldown_secs` | 不重建 | 处理函数每包从共享槽读取；冷却表保留 |
| `communities` / `users` / `enabled` / `bind_addr` / `port` | 重建 | 指纹变化即重建 |

重建顺序：

1. `enabled = false` → 丢弃监听器，进入等待态；
2. 端点（`bind_addr:port`）变化 → **先构建新监听**，成功后替换并关闭旧监听（零中断）；
   新监听失败 → 保留旧监听，记录错误，30 秒后重试，直到成功或被新配置替代；
3. 端点不变、仅认证/白名单变化 → 先关闭旧监听再构建；失败时按旧配置重建并记录错误，
   同样 30 秒后重试新配置（避免一次误配让 Trap 永久停摆）。

失败策略明确为「保留最后可用监听 + 有界重试 + 错误日志 + 状态可观测」，
不是静默回退到默认值，也不是让服务消失。

已接受的副作用：

- 重建会重新生成 v3 authoritative engine ID，发送方需重新发现（与进程重启语义一致）；
- 重建瞬间的 inform 可能超时，由发送侧重试；
- 重建会清空来源冷却表，理论上可产生少量重复站内通知（窗口极短，接受）。

### 5.3 Agent 上报监管任务

`spawn_report_server_task` 改为 supervision loop：

```
loop select:
  变更信号 => desired = config.load().agent
  重试定时器
  shutdown
  当前 endpoint 的 accept() => 处理连接
```

重建判据仅为 `(enabled, bind_addr, port)` 三元组指纹；`max_report_bytes`、`enrollment_token`、
`use_public_url`、`report_url_override` 保持每请求读取，不触发重建。

重建顺序与 Trap 一致：端点变化先绑定新 endpoint 再关闭旧 endpoint；同端点参数不变则不重建。
证书物料（`ensure_agent_certs`）仍在监督任务启动时准备一次；证书轮换触发的服务端重载**不在本次范围**（Q-2）。

### 5.4 定时任务参数（保留期 / 离线倍数）

现状：`seed_system_tasks` 把 `offline_factor`、三个保留期写入 `scheduled_tasks.config`，
`add_system_job` 的闭包在注册时捕获该值；调度器运行期重载只查 `NOT is_system`，
因此改 DB 任务行不会生效。

方案对比：

| 方案 | 做法 | 优点 | 缺点 |
|---|---|---|---|
| A | 保存配置时 UPSERT `scheduled_tasks` 行 | 改动小 | 运行中的闭包仍持旧值，**不生效**，除非重建 job |
| B | 执行器运行时读共享配置 | 单一事实源，立即生效 | 需给执行器注入 `SharedConfig`，任务页不再展示有效参数 |

**推荐 B**：

- `AgentOfflineTaskExecutor::new(shared_config, base_interval_secs)`；
- `AgentHistoryCleanupTaskExecutor::new(shared_config)`；
- `execute()` 内读 `config.load().agent.{offline_factor, archive_retention_days, ...}`；
- 播种时这两个任务的 `config` 只保留真正属于任务本身的参数（如离线基准间隔），
  不再写入配置派生值；任务页展示为空属预期，避免「展示值 ≠ 生效值」的双轨。

不保留「任务 config 覆盖优先」的旧语义：系统任务只读，覆盖能力仅来自手改 DB，
在热重载目标下它与配置源冲突，按项目规则删除而非兼容。

### 5.5 并发与一致性

- 配置写入继续持 `AppState::config_write_lock`（现有写锁），保证「读-合并-校验-写库-刷新共享槽」原子；
- DB 单行 JSON 整段替换，Trap 与 Agent 分两行，互不阻塞；
- 监督任务读到的新配置一律来自 `SharedConfig`，不直接查库，避免与写事务时序竞争；
- 重载失败只影响对应组件，不阻塞 API 与其他任务。

---

## 6. API 契约

### 6.1 保持不变的接口

- `GET /api/system/config`：`snmp.trap` 与 `agent` 段结构不变（含掩码），前端零改动；
- `PUT /api/system/config`：请求/响应结构不变，后端改为写 DB；
- `GET /api/agents/enrollment-token`、`POST /api/agents/enrollment-token/regenerate`：改读写 DB 行；
- `GET/POST /api/system/config/restore`：恢复时 `snmp.trap`、`agent` 写入 DB。

### 6.2 校验与错误

- `validate_config_for_save` 保留，作为「写库前唯一校验点」；
- 端口非法、保留期越界、令牌格式非法 → 400 `server.common.invalid_param`；
- DB 读写失败 → 500 `server.db.operation_failed`；
- 加密失败 → 500（不得以明文落库）。

### 6.3 可选增强（决策 D-4）

`GET /api/system/config` 增加只读字段，便于前端提示「已生效 / 重载失败」：

```json
{
  "snmp": { "trap": { "...": "...", "effective_bind": "0.0.0.0:162", "reload_status": "ok" } },
  "agent": { "...": "...", "effective_bind": "[::]:9100", "reload_status": "pending_retry" }
}
```

该字段不参与写入。若不改前端，至少应通过日志与 `reload_status` 提供可观测性。

---

## 7. 安全

- Trap USM 密码、注册令牌：AES-256-GCM 密文落库，密钥沿用现有进程密钥（`ensure_encryption_key`）；
- 日志禁止输出密码、令牌明文（现有 Trap 日志只输出用户名，保持）；
- `PUT /api/system/config` 权限保持 `SysAdminUser`；令牌查看/重生成保持 `AdminOrSecAdminUser`；
- 备份文件中的 `snmp.trap.users` 密码与令牌继续以 `***` 导出；恢复时以 DB 现值还原，
  防止「恢复旧备份」把已轮换令牌改回；
- 迁移后 TOML 不再保存敏感值，`config.toml.example` 移除对应明文示例与注释。

---

## 8. 影响面清单

| 文件 | 改动 |
|---|---|
| `crates/foims-common/src/config.rs` | 新增 `ConfigNotifier`、`load_effective`；移除文件段的启动校验（改为 DB 加载后校验） |
| `crates/foims-agent-service/src/config_store.rs` | 新增：DB 读写、加解密、掩码还原、令牌初始化 |
| `crates/foims-agent-service/src/trap.rs` | 监督任务 + 差异分级 + 重试 |
| `crates/foims-agent-service/src/report_server.rs` | 监督任务 + endpoint 重建 |
| `crates/foims-agent-service/src/tasks.rs` | 两个执行器注入 `SharedConfig`，运行时读取 |
| `src/main.rs` | 启动合并 DB 配置、令牌初始化、监督任务入参、播种调整 |
| `src/app_state.rs` | 持有 `Arc<ConfigNotifier>`，`store_config` 触发通知 |
| `src/system/config/`（store/basic） | 写库替代写文件、掩码还原来自 DB、备份/恢复分支 |
| `config.toml.example` | 删除 `[snmp.trap]` 与 `[agent]` 段 |
| `src/i18n/{zh,en}.yml` | 新增重载/导入/失败相关日志键 |
| `frontend/src/components/system/{SnmpTrapCard,AgentServiceCard}.vue` | 预期不改；若采纳 D-4 则增加生效状态展示 |
| `crates/foims-init` / `check.rs` / `upgrade/` | 无改动（KV 表已存在） |

---

## 9. 测试计划

### 9.1 单元测试

- 差异分级：仅 `cooldown_secs` 变化不重建；`communities/users/port/enabled` 变化触发重建；
- 加解密往返：USM 密码与令牌 `encrypt → decrypt` 一致；掩码 `***` 还原命中同名用户，
  未命中置空；
- 校验：非法端口、保留期、`offline_factor` 被拒；合法边界通过；
- 一次性导入：DB 无行 + TOML 有值时写入；DB 有行时不覆盖。

### 9.2 数据库集成测试

- `save_trap → load_trap` 字段一致（密码为解密后明文）；
- 令牌重新生成后 `load_or_init_enrollment_token` 返回新值，旧值不再匹配；
- 并发保存两段配置互不覆盖（Trap 与 Agent 分属两行）。

### 9.3 手工验收

1. 修改 Trap community 白名单并保存，秒级内发送 Trap：按新白名单接受；
2. 修改 Trap 端口并保存：日志出现重建成功，旧端口停止响应，新端口可收；
3. 保存非法端口被拒，监听器保持原端口；
4. 关闭再开启 Agent 上报：`/agent/v1/report` 从拒连恢复为可上报；
5. 修改保留期与 `offline_factor`，不重启：下一次任务执行使用新值（对比任务日志参数）；
6. 服务重启后配置仍来自 DB，`config.toml` 中无 trap/agent 段；
7. 配置备份/恢复：密码与令牌不以明文出现在 JSON 中，恢复后令牌未回滚。

---

## 10. 版本与发布

- 未新增表/列：无需 `upgrade/1.0/` SQL，无需 `check.rs` 变更；
- 属功能增强，按 `docs/dev_version.md`：主版本 y 段 +1，`Cargo.toml` c+1；
  `foims-common`、`foims-agent-service` crate 版本同步递增；前端仅在采纳 D-4 时联动 `package.json`；
- 发布说明需写明：升级后 Trap/Agent 配置以 DB 为准，TOML 对应段不再生效（或已被一次性导入）。

---

## 11. 决策与开放问题

| 编号 | 事项 | 推荐 |
|---|---|---|
| D-1 | 存量 TOML 配置是否一次性导入 DB | 导入，且仅一次，下一版本删除导入代码 |
| D-2 | 保留期/离线倍数的热更实现 | 方案 B：执行器运行时读共享配置，删除任务 config 覆盖语义 |
| D-3 | 重载失败策略 | 保留最后可用监听 + 30s 有界重试 + 错误日志 |
| D-4 | 是否在 GET 配置中暴露生效状态 | 建议增加只读 `effective_bind/reload_status` |
| Q-1 | 未来多实例部署如何同步配置 | 当前不处理；届时改 DB 轮询或 `LISTEN/NOTIFY` |
| Q-2 | 证书轮换是否触发 Agent 服务重载 | 本次不处理，单列后续需求 |
| Q-3 | `[snmp.live]` 是否一并迁移 | 本次不迁；其 worker 生命周期同样需要监督任务，单独评估 |
