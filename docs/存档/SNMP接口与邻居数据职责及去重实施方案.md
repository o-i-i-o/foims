# SNMP 接口信息与邻居表的数据职责及去重实施方案

- 版本：v1.3（2026-12-09，补充邻居 MAC 的本机学习接口归属与 FDB 整合设计）
- 实施状态：P0（DB 扩展列、MAC/IF-MIB/IP-MIB 采集、if_index 幂等同步、自身接口 IP、
  管理口纠偏、前端端口页改为服务端同步）与 P1-1（邻居 self 过滤）已落地；
  IPv6 自身地址与定时编排留待后续。
- 关联审计：[snmp-逻辑缺陷审计-2026-12-08.md](snmp-逻辑缺陷审计-2026-12-08.md) 第五轮 E1/E2/E4/D1/D2
- 目标：接口拉取将包含 MAC/IP、邻居表也包含 IP/MAC 时，明确两者职责边界，
  用最少的表和规则消除「重复数据」与「互相覆盖」；并用「探测 IP 所在接口」作为
  管理锚点，自动纠正人工默认网口名（`eth0` → `GE0/1`），给出可落地的采集、
  落库、纠偏、迁移与回归方案。

---

## 1. 结论先行

**两类数据语义不同，不应合并，也不应互相删除：**

| 数据 | 语义 | 归属表 | 典型来源 |
|---|---|---|---|
| 接口 MAC | **设备自身**物理口的 MAC（ifPhysAddress） | `device_interfaces.mac_address` | IF-MIB |
| 接口 IP | **设备自身**接口上配置的地址 | `interface_ips` | IP-MIB |
| 邻居 IP/MAC | **设备学到的对端**地址（ARP/NDP） | `snmp_neighbor_entries` | IP-MIB 邻居表 |

所以：

1. 接口拉取里的 IP/MAC 是「**我**的地址」；邻居表里的 IP/MAC 是「**我看到别人**的
   地址」。同一组 IP/MAC 只有在「设备把自己的地址也学进了 ARP/NDP」时才会
   同时出现，这叫 **self entry**，用本机接口集合过滤即可。
2. 纳管设备 B 的端口 MAC 同时出现在「B 的接口表」和「交换机 A 的邻居表」，这
   **不是重复数据**，而是同一条物理事实的两个观测面；由后续 MAC-IP 匹配层
   （D3）消费，绝不能把邻居行搬进接口表，也不能反过来。
3. `interface_ips` 的 `mac_address` 是视图字段，来自
   `device_interfaces.mac_address`（`ip_with_details` 定义，
   `foims-init/src/schema/tables/views.rs` L14-26），MAC **只存一份**，天然不会
   在 IP 表重复。
4. 设备必须先配置 IP 才能 SNMP 拉取；该 IP 就是唯一的管理锚点。拉取成功后，
   在设备自身 IP-MIB 中反查该 IP 的 ifIndex，**自动纠正人工默认网口名**
   （如前端默认 `eth0` → 实际 `GE0/1`），只改拥有该管理 IP 的那一行，不改业务口。

**最简洁的总体方案：**

- 采集器仍保持两个、职责单一：`端口+接口地址` 采集器 与 `邻居表` 采集器；
- 新增一个轻量编排层负责「按设备同步哪些 section」，采集器本身不合并；
- 只加必要的列：`device_interfaces.if_index/if_name/if_alias/if_type`、
  `interface_ips.source`；
- 去重不靠跨表比对删除，而靠 **稳定幂等键 + self 过滤 + 冲突不抢占**。

---

## 2. 现状与约束（方案的事实基础）

### 2.1 现有采集与落库

| 环节 | 现状 | 位置 |
|---|---|---|
| 端口采集 | ifDescr/ifAdminStatus/ifOperStatus/ifHighSpeed/ifSpeed + VLAN；无 MAC/IP/ifAlias/ifType/ifIndex 输出 | `crates/foims-snmp/src/collect/topology/ports.rs` L107-190 |
| 端口模型 | 无 if_index/mac/ip 字段 | `crates/foims-models/src/models/device/snmp.rs` L11-21 |
| 端口落库 | 按 `(device_id, name)` UPDATE+INSERT，无删除；MAC 硬编码 None | `crates/foims-resource/src/device/interface.rs` L600-625、L709-758 |
| 邻居采集 | ARP + NDP → `(ip, mac, interface, vlan)` | `crates/foims-snmp/src/collect/topology/neighbor_table.rs` L169-268 |
| 邻居落库 | `UNIQUE(device_id, ip_address, mac_address)`，采集成功即清理陈旧行 | `crates/foims-resource/src/device/mac.rs` L83-145 |
| 接口 IP 表 | `interface_ips`：`subnet_id NOT NULL`、`ip_address` 全局唯一 | `crates/foims-init/src/schema/tables/ips.rs` L8-20 |
| 接口 MAC 唯一性 | **全局**归一化唯一索引（一物理网卡只允许一个网口） | `crates/foims-init/src/schema/tables/indexes.rs` L15-17 |
| 网段解析 | 手工分配按设备房间 `room_networks → network_cidrs` 匹配 | `crates/foims-resource/src/ip/assign.rs` L63-99 |
| 管理 IP 口径 | 设备最早创建的第一个接口 IP（探测/轮询/测试共用） | `crates/foims-common/src/db.rs` L61-77 |
| 人工默认网口名 | 前端新增网口默认 `eth0`，后续取未占用 `ethN` | `frontend/src/components/device/NetworkCardEditor.vue` L53、L222 |

### 2.2 四个硬约束

1. `interface_ips.subnet_id NOT NULL`：SNMP 发现的 IP 必须能解析到
   `network_cidrs` 行，否则不能落库（不允许自动创建网段）。
2. `device_interfaces.mac_address` 有全局唯一索引：同一归一化 MAC 全库只能出现
   一次；LAG/子接口/堆叠设备可能多口同 MAC，必须预处理，不能逐行硬写。
3. 端口同步当前无删除：端口改名/拔卡后旧行会残留；E2 要求以 `if_index` 为稳定键。
4. 人工网口名可能是前端默认值（`eth0/ethN`），与设备实际名不一致；但只有
   「拥有探测 IP」这一事实能无歧义地定位真实管理口，因此纠偏范围必须收窄到
   管理行（见 §5.4）。

---

## 3. 采集方法设计（不合并采集器）

### 3.1 采集器划分

| 采集器 | 产出 | 输入 MIB | 超时口径 |
|---|---|---|---|
| `collect_port_inventory` | 端口静态信息 + 自身接口 IP | IF-MIB + IP-MIB | 默认 SNMP 超时 |
| `collect_neighbor_table` | 邻居 IP↔MAC | ARP/NDP | `snmp.mac_scan_timeout_secs` |

**不合并的原因（避免过度设计）：**

- 失败隔离：邻居表大、易超时；邻居失败不应导致端口/IP 台账整批失败，反之亦然。
- 超时不同：MAC 扫描有独立超时配置，合并后只能取最大值。
- 语义不同：一个是设备自身事实，一个是外部观测；混在一个返回值里会让
  「部分失败」无法表达。
- 测试与复用：两个采集器可分别用 mock OID 快照单测。

### 3.2 编排层（新增，但很薄）

```
POST /devices/{id}/interfaces/sync-snmp   → 端口 + 接口 IP（同一事务）
POST /devices/{id}/macs/sync              → 邻居表（独立事务，保持不变）
[内部] sync_device_inventory(device_id, sections)
        ├─ ports+ips（一次 SNMP 会话，顺序：端口 → IP）
        ├─ neighbors（独立会话，独立失败）
        ├─ vlans / lldp / cdp / lag / poe / entities（沿用现有采集器）
        └─ 每个 section 单独记录成功/失败，互不阻断
```

- 手动入口：端口页签改调 `POST /interfaces/sync-snmp`（服务端权威同步，
  不再前端逐端口拼装）；其余页签仍调用各自接口。
- 自动入口（E16）：定时任务调用 `sync_device_inventory`，按 section 隔离失败；
  不要求把所有采集器合并成一个函数。
- 顺序约束：`ports` 必须先于 `ips`（IP 要挂到 `device_interfaces.id`）；
  `neighbors` 与二者无依赖，可独立执行。

### 3.3 端口 + 接口 IP 的单次采集流程

```
1. 建会话；
2. 并发 walk：
   a) ifDescr / ifName / ifAlias / ifType / ifAdminStatus / ifOperStatus /
      ifHighSpeed / ifSpeed / ifPhysAddress；
   b) IPv4: ipAdEntAddr + ipAdEntIfIndex；
   c) IPv6(P1): ipAddressIfIndex（从实例索引解析地址）；
   d) 现有 VLAN 相关列（dot1dBasePortIfIndex/dot1qPvid/egress）；
3. 以 ifIndex 为主键组装 PortRow { if_index, if_name, if_descr, if_alias,
   if_type, admin, oper, speed, mac }；
4. 过滤与规范化（见 §4）；
5. 以 ifIndex → IP 列表组装 SelfIpRow；
6. 返回 (ports, self_ips)，由资源域落库。
```

### 3.4 邻居采集的增量

`collect_neighbor_table` 逻辑不变，仅在返回前增加 **self 过滤**（需要调用方传入
本机 MAC/IP 集合，或由资源域在落库/diff 前过滤）：

```
self_macs = SELECT normalize(mac_address) FROM device_interfaces
             WHERE device_id = $1 AND mac_address IS NOT NULL AND mac_address <> ''
self_ips  = SELECT host(ip_address) FROM interface_ips
             JOIN device_interfaces di ON ... WHERE di.device_id = $1

entries.retain(|e| !self_macs.contains(&normalize(e.mac))
                 && !(self_ips.contains(&e.ip) && is_self_mac(e.mac)));
```

优先按 MAC 过滤（self ARP 一定带本机 MAC）；IP 判断只作为补充，避免误杀
「同 IP 不同 VRF」的邻居。

---

## 4. 规范化、过滤与冲突规则

### 4.1 MAC 规范化（统一使用现有 `foims_common::net::normalize_mac`）

丢弃：

- 空、非 6 字节（含 8 字节的 `ipv4z` 类异常编码）；
- 全 0（`00:00:00:00:00:00`）；
- 广播（`FF:FF:FF:FF:FF:FF`）；
- 组播（首字节最低位为 1，如 `01:00:5E:...`）；
- 全 F 以外的异常字面量（`NULL`/`N/A` 等，沿用 `clean_snmp_text`）。

保留：

- 单播、6 字节、非全 0 的 MAC；
- 设备自身接口 MAC（写入 `device_interfaces.mac_address`）；
- 邻居观测 MAC（写入 `snmp_neighbor_entries.mac_address`）。

### 4.2 接口 MAC 的写入策略（应对全局唯一索引）

按优先级从高到低：

1. **只在新建行时写入**；已有非空 `mac_address` 不覆盖（人工值优先）。
2. 同一设备同一批 ifPhysAddress 重复（LAG/子接口/堆叠）：
   - 仅保留 `ifType` 为物理以太网（6/62/117）且 `if_index` 最小的一行；
   - 其余行 MAC 置 NULL 并记 `duplicate_mac_skipped`（不是错误）。
3. 该 MAC 已被**其他设备/接口**占用（查询全局唯一索引）：
   - 不抢占、不报错；跳过该行 MAC，记 `mac_owned_elsewhere`；
   - 已有的邻居观测仍正常落 `snmp_neighbor_entries`（两表互不影响）。
4. 设备更换网卡导致 MAC 变化：
   - 首版不自动覆盖；记录 `mac_changed_detected` 日志/事件，交人工确认；
   - 若后续需要自动化，再加 `mac_source` 列（不在本方案首版范围）。

> 逐行 SAVEPOINT 的隔离方式沿用现有 `execute_row_isolated`，单行冲突不拖垮整批。

### 4.3 接口 IP 的写入策略（应对 `subnet_id NOT NULL` + 全局唯一）

1. **网段解析**（按顺序，取首个命中）：
   - 设备房间范围：`room_networks → network_cidrs`（与手工分配一致）；
   - 全局兜底：`network_cidrs` 中 `ip <<= cidr` 且掩码最长的一条；
   - 均未命中：跳过该 IP，计入 `ips_skipped_no_subnet`，**不自动创建网段**。
2. **地址过滤**：
   - 跳过 `127.0.0.0/8`、`::1`、`0.0.0.0`、组播/广播；
   - 跳过 IPv6 链路本地 `fe80::/10`（通常无对应管理网段，避免噪声）；
   - 跳过 ifType=24（softwareLoopback）的接口地址。
3. **冲突处理**（`ip_address` 全局唯一）：
   - 同接口已存在：刷新 `last_seen`、`status='active'`；
   - 已被**其他接口**登记：不移动、不覆盖，记 `ip_conflict`，跳过；
   - 人工登记（`source='manual'`）永远优先于 SNMP。
4. **落库语句**（示意）：

```sql
INSERT INTO interface_ips
    (id, device_interface_id, subnet_id, ip_address, ip_version, status,
     last_seen, created_at, updated_at, source)
VALUES ($1, $2, $3, CAST($4 AS INET), $5, 'active', $6, $6, $6, 'snmp')
ON CONFLICT (ip_address) DO UPDATE SET
    last_seen = EXCLUDED.last_seen,
    status = 'active',
    updated_at = EXCLUDED.updated_at
WHERE interface_ips.device_interface_id = EXCLUDED.device_interface_id;
-- rows_affected = 0 且行已存在 → 属于其他接口，记 ip_conflict 并跳过
```

5. **陈旧清理**：只删除本轮未观测到的 `source='snmp'` 行，手工行不动：

```sql
DELETE FROM interface_ips i
USING device_interfaces di
WHERE i.device_interface_id = di.id
  AND di.device_id = $1
  AND i.source = 'snmp'
  AND NOT (i.ip_address = ANY($2::inet[]));
```

> 选择删除而非置 `inactive`：接口 IP 是设备自身事实，删除后本轮观测即为准；
> 若需要历史审计，可改为 `status='inactive'`，语义与现有 IP 判活一致。

### 4.4 邻居表的去重边界

| 场景 | 是否去重 | 处理 |
|---|---|---|
| 设备自己 MAC 出现在自己的 ARP/NDP | 是 | self 过滤（§3.4） |
| 纳管设备 B 的端口 MAC 出现在交换机 A 的邻居表 | 否 | 保留；这是链路两端的同一事实，交 D3 匹配 |
| 同一 MAC 被多台交换机观测到 | 否 | 每台设备各保留一行（按 `device_id` 隔离） |
| 同一设备同 IP 多 MAC（VIP/漂移） | 否 | 现有 `(device_id, ip, mac)` 唯一键已支持，保留并报冲突事件 |
| 邻居 MAC 与某接口 MAC 相同但不同设备 | 否 | 仅 self 过滤同设备集合 |

**明确禁止：**

- 用 `device_interfaces.mac_address` 去删邻居表行；
- 用邻居表 MAC/IP 回写 `device_interfaces`/`interface_ips`；
- 对 `snmp_neighbor_entries` 做跨设备全局去重。

---

## 5. 表结构与模型改动（最小集）

### 5.1 DDL

```sql
-- 端口稳定键与 IF-MIB 扩展列
ALTER TABLE device_interfaces
    ADD COLUMN IF NOT EXISTS if_index INTEGER,
    ADD COLUMN IF NOT EXISTS if_name VARCHAR(64),
    ADD COLUMN IF NOT EXISTS if_alias VARCHAR(255),
    ADD COLUMN IF NOT EXISTS if_type INTEGER;

CREATE UNIQUE INDEX IF NOT EXISTS uq_device_interfaces_if_index
    ON device_interfaces(device_id, if_index)
    WHERE if_index IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_device_interfaces_name
    ON device_interfaces(device_id, name);

-- 接口 IP 来源（人工 / SNMP）
ALTER TABLE interface_ips
    ADD COLUMN IF NOT EXISTS source VARCHAR(16) NOT NULL DEFAULT 'manual';

ALTER TABLE interface_ips
    ADD CONSTRAINT chk_interface_ips_source
    CHECK (source IN ('manual', 'snmp'));

CREATE INDEX IF NOT EXISTS idx_interface_ips_interface_source
    ON interface_ips(device_interface_id, source);
```

说明：

- 保留现有 `UNIQUE(device_id, name)`；首版不删除，避免影响手工接口。
- `if_index` 为 NULL 的行（手工接口/历史数据）不参与唯一性。
- 所有结构变更同步 `foims-init` 建表与 `check.rs` 校验清单；迁移脚本放
  `upgrade/1.0/`（当前仓库只有该基准目录）。

### 5.2 模型与类型

| 文件 | 改动 |
|---|---|
| `foims-models/src/models/device/interface.rs` | `DeviceInterface` 增 `if_index/if_name/if_alias/if_type`（Option） |
| `foims-models/src/models/device/snmp.rs` | `SnmpPort` 增 `if_index/if_name/if_alias/if_phys_address/if_type`，并新增 `SnmpIpEntry` |
| `foims-models/src/models/ip.rs` | `IpDetail` 如需要可增 `source`（也可只在 SQL 内部使用） |
| `frontend/src/types/api/generated/` | 运行 `bash da-scripts/gen-ts-types.sh` 再生成，禁止手改 |

### 5.3 首轮同步的兼容策略（避免破坏历史行）

1. 新增列后，历史 SNMP 端口的 `if_index` 为 NULL；
2. 首次同步按 `(device_id, name)` 命中旧行并回填 `if_index` 及扩展列；
3. 未命中的才 INSERT；
4. 此后优先按 `(device_id, if_index)` 匹配，`name` 变化不再新建行；
5. 本轮采集未出现的 `if_index` 对应 SNMP 行做清理（手工行 `if_index IS NULL` 不动）。

### 5.4 管理 IP 锚定与人工端口名自动纠偏

#### 前提：探测成功即存在管理锚点

- SNMP 拉取的前置条件是设备已配置 IP；探测/轮询/测试统一使用
  `device_probe_ip`（`crates/foims-common/src/db.rs` L61-77）：**该设备创建时间
  最早的第一个接口 IP**。
- 前端新增网口的默认名是 `eth0`、后续 `ethN`
  （`frontend/src/components/device/NetworkCardEditor.vue` L53、L222），很可能与
  设备实际管理口名（`GE0/1`、`GigabitEthernet1/0/1` 等）不一致。
- 拉取成功后，在本次 IP-MIB 结果中查找 `ip == probe_ip` 的接口，记为
  `mgmt_port`。**设备自身地址表中应能反查到该地址**——这是「用该 IP 拉取成功」
  在 IP-MIB 上的必然投影。
- 例外：NAT/代理、SNMP 上下文/VRF 隔离、地址只存在于 SNMP 不可见的管理口时，
  IP-MIB 可能查不到 `probe_ip`。此时只记录 `mgmt_ip_not_found_on_device`，
  **不猜测、不改名**。
- 作用域：只有走设备库配置的同步端点（`get_device_snmp_config →
  device_probe_ip`）才触发纠偏；`test-snmp` 请求体临时覆盖 IP 的探测只返回
  连通性，不改台账。

#### 纠偏算法（只动管理行）

```
输入：device_id、probe_ip、discovered_ports（if_index/if_name/if_descr/if_type/mac/ips）
1. mgmt_port = discovered_ports 中 ips 包含 probe_ip 的项；多个命中时按
   （物理 ifType 优先，if_index 最小）取一个，并记录歧义告警。
2. canonical：优先 if_name；为空或超过 50 字符（`device_interfaces.name` 列宽
   VARCHAR(50)）时退用 if_descr；仍为空则 "if{if_index}"；清洗控制字符，
   最终超长截断到 50。
3. manual = interface_ips 中 ip = probe_ip 所属的 device_interfaces 行
   （即 device_probe_ip 选中的那一行）。
4. target 选择（按优先级）：
   a. 同设备已有 if_index = mgmt_port.if_index 的行；
   b. 同设备已有 name = canonical 且 (if_index IS NULL 或 = mgmt_port.if_index) 的行；
   c. manual 行。
5. 若 target != manual：把 manual 的 interface_ips 迁到 target（ip 冲突则删除
   manual 侧副本）、迁移 cable_links（逐条隔离，冲突时保留原连接并告警），
   删除 manual 行。这是历史重复导入的一次性合并；稳态不会触发。
6. 对 target：
   - name = canonical（若与同设备其他行重名且不是 target 自身，保留原名并记
     `mgmt_rename_skipped`）；
   - 回填 if_index / if_name / if_alias / if_type；
   - interface_role：原值 ∈ {business, 空} → management；已是 management 不变；
     其他显式角色（uplink/loopback/other）保留并记 `mgmt_role_kept`；
   - mac_address：仅当为空时写入（按 §4.2，全局唯一冲突则跳过）；
   - physical_type：ifType ∈ {24,53,131,136} → virtual；其余保持原值。
7. 其他 discovered_ports 正常按 if_index upsert，不参与改名。
```

#### 为什么这样最简洁

- **单一锚点**：探测 IP 是唯一能无歧义把「人工行」与「真实管理口」对应起来的
  事实，不靠名称猜测，也不需要给每个端口加 `name_source` 列。
- **原地改名**：优先复用 manual 行改 name/if_index，不新建行、不搬 IP、不触发
  `cable_links` 级联删除；只有历史上已经重复导入时才走 merge。
- **只动管理行**：业务口名称不被自动覆盖，避免把用户刻意保留的业务命名改掉。
- **幂等**：第二轮起 target 与 manual 已是同一行，步骤 4-6 退化为纯更新；
  端口循环按 if_index 命中，不会新增重复行。

#### 与现有代码的衔接

- `sync_ports_from_snmp`（`crates/foims-resource/src/device/interface.rs` L641）
  在现有「按 name upsert」之前增加上述纠偏；
- 纠偏必须发生在 INSERT 其他端口之前，否则同名端口会先插入、再撞唯一键；
- 纠偏后调用一次 `sync_snmp_host_ip`
  （`crates/foims-resource/src/device/host_monitor.rs` L23-50），保持
  `monitored_hosts.ip` 与 `device_probe_ip` 口径一致（IP 未变时无操作）。

#### 边界情况

| 场景 | 处理 |
|---|---|
| 管理行名称已正确 | 仅回填 if_index 等，不改名 |
| 管理口是 Vlanif/Loopback | 正常改名为逻辑口名，role=management，physical_type=virtual |
| probe_ip 在设备 IP-MIB 中不存在 | 记 `mgmt_ip_not_found_on_device`，跳过纠偏 |
| probe_ip 命中多个接口 | 物理口优先、if_index 最小；记录歧义 |
| canonical 与同设备其他行重名 | 保留原名 + `mgmt_rename_skipped`，交人工/后续同步 |
| 历史上同一 if_index 已有另一行 | 以该行为 target，合并 manual 后删除 manual |
| 管理行 MAC 已有值且与新采集不同 | 不覆盖，记 `mac_changed_detected` |
| 管理行被用户显式设为 uplink 等 | 保留角色，仅改名/回填 |
| 人工网卡（板卡）名不准确 | 不自动改；SNMP 无稳定的「板卡名」来源，保持原分组，避免误并 |

---

## 6. 端口同步的落库顺序与幂等

```
事务开始
0. probe_ip = device_probe_ip(device_id)；为空则跳过（本就无法发起 SNMP 拉取）
1. 解析/校验采集结果（过滤非法 MAC、非法 IP）
2. 管理 IP 锚定与人工管理行纠偏（§5.4）：定位/合并 target，改名 + 回填
3. 其余端口按 if_index（首轮兜底按 name）UPDATE/INSERT
4. 回读 if_index → device_interfaces.id 映射
5. 解析自身 IP 网段，UPSERT interface_ips(source='snmp')
6. 删除本轮未观测到的 source='snmp' IP
7. 按 if_index 清理本轮未出现的 SNMP 端口行（管理行保留）
8. sync_snmp_host_ip(device_id)
事务提交
```

邻居同步保持独立事务与现有「采集成功即清理陈旧行」语义，仅在 diff 前增加
self 过滤。

**事务边界建议：**

- `ports + ips` 同一事务：IP 依赖端口 id，且二者共同构成「接口台账」一次快照。
- `neighbors` 独立事务：表大、耗时、失败不应回滚接口台账。
- VLAN/LLDP/CDP/LAG/PoE/ENTITY 各自事务（沿用现状）。

---

## 7. API 与前端

### 7.1 API

- `POST /api/resources/devices/{id}/interfaces/sync-snmp`：
  - 行为扩展为「端口 + 自身接口 IP」；
  - 响应在现有端口数组外增加汇总：
    `{ saved, updated, removed, ips_saved, ips_deactivated, ips_conflict,
       ips_skipped_no_subnet, mgmt_renamed, mgmt_rename_skipped,
       mgmt_role_kept, mgmt_ip_not_found_on_device }`。
- `POST /api/resources/devices/{id}/macs/sync`：路径与语义不变；结果中增加
  `self_filtered` 计数（被过滤掉的本机条目数）。
- 新增可选内部编排 `sync_device_inventory`（供定时任务调用），不强制新增对外路由。

### 7.2 前端

- 端口页签的「从 SNMP 同步端口」已改为服务端同步，成功后统一失效设备查询；
  原前端预览/冲突决策流程（PortConflictModal）不再参与该按钮。
- 端口台账列增加：`ifIndex`（可选显示）、`ifAlias`、接口 IP 列表（来自
  `interface_ips`）；MAC 列复用现有 `mac_address`。
- 邻居页签不变；如需要，可标注「已过滤本机地址」。
- `DeviceInterface` 生成的 TS 类型同步更新；禁止手写重复类型。

---

## 8. 测试与回归

### 8.1 纯函数单测（优先，不依赖 DB）

1. MAC 过滤：6 字节、全 0、广播、组播、异常字面量；
2. 同批同 MAC 多端口：保留物理类型且 if_index 最小者，其余置空；
3. self 过滤：本机 MAC/本机 IP 的邻居条目被剔除，他机同 MAC 保留；
4. IP 解析：IPv4 `ipAdEnt*`、IPv6 `ipAddressIfIndex` 实例编码（复用现有
   `parse_ipnet_to_physical_index` 的解析思路）；
5. 网段解析优先级：房间网段优先，全局最长前缀兜底，无命中跳过。

### 8.2 集成/契约测试

1. mock SNMP：端口 + IP + 邻居三组数据，断言落库后
   `device_interfaces`/`interface_ips`/`snmp_neighbor_entries` 各自正确；
2. 唯一索引冲突：同 MAC 多口、IP 已被其他接口占用，断言单行跳过且整批成功；
3. 老数据兼容：先插入 `if_index IS NULL` 的 SNMP 行，首轮同步后回填；
4. 清理边界：手工 IP（source='manual'）不被删除；SNMP IP 消失后被删除；
5. 邻居 self entry 不进观测表；
6. 管理 IP 纠偏：手工 `eth0` 行拥有 probe_ip，实际管理口 `GE0/1`，
   断言同一行改名为 `GE0/1`、回填 if_index、原 IP 未丢、无新重复行；
7. 管理行名称已正确：不产生改名与额外写入；
8. probe_ip 不在 IP-MIB：不改名，`mgmt_ip_not_found_on_device` 计数为 1；
9. 历史重复行：manual 行与已有同 if_index 行合并后只剩一行，IP/cable 不丢；
10. 第二轮幂等：相同输入重复执行，不新增行、不改名、计数稳定。

### 8.3 验收命令

```bash
cargo fmt && cargo clippy --release --workspace --all-targets -- -D warnings
cd frontend && npm run typecheck && npm run build
bash da-scripts/gen-ts-types.sh   # 模型变更后
./da-scripts/pak.sh                # 全量回归
```

---

## 9. 实施顺序

| 阶段 | 内容 | 依赖 |
|---|---|---|
| P0-1 | 加列与索引（`if_index/if_name/if_alias/if_type`、`source`），同步 `foims-init`/`check.rs`/`upgrade/1.0/` | 无 |
| P0-2 | 端口采集扩展 MAC/ifName/ifAlias/ifType，模型与 TS 类型 | P0-1 |
| P0-3 | 端口同步改为 if_index 幂等键 + **管理 IP 锚定纠偏（§5.4）** + 首轮回填 + 陈旧清理 | P0-2 |
| P0-4 | IPv4 自身地址采集与 `interface_ips` 落库（source='snmp'、网段解析、冲突跳过） | P0-3 |
| P1-1 | 邻居 self 过滤 + 计数 | P0-4 |
| P1-2 | IPv6 自身地址（`ipAddressTable`） | P0-4 |
| P1-3 | 编排层 `sync_device_inventory` + 定时任务（E16） | P0/P1 各采集器 |
| P2 | 前端展示 ifAlias/IP、审计与统计 | P1 |

---

## 10. 非目标（明确不做）

1. 不自动创建 `network_cidrs` 网段；无匹配网段的 IP 只统计、不落库。
2. 不把邻居表数据合并进接口表，也不反向合并。
3. 不做跨设备 MAC 全局去重（多交换机观测同一 MAC 是正常现象）。
4. 不自动覆盖人工设置的接口 MAC/IP。
5. 不在首版引入 `mac_source`/IP 历史表；需要时再单独设计。
6. 不改变现有 LLDP/CDP/VLAN/LAG/PoE/ENTITY 的采集与落库语义（除 E10 的 LLDP
   唯一键问题另行处理）。
7. 不按名称相似度猜端口：只纠正「拥有探测 IP」的管理行，业务口名称一律不自动改。
8. 不在 IP-MIB 查不到 probe_ip 时根据 `eth0` 等默认名做推断，只留告警。
9. 不自动修改网卡（板卡）名称与分组：SNMP 无稳定的板卡名来源，首版只纠端口名。

---

## 11. 邻居 MAC 的本机学习接口归属（FDB 整合）

### 11.1 先回答：两类 MAC 现在已经能区分吗？

**存储层能区分，业务/展示层只区分了一半。**

| 维度 | 设备自身接口 MAC | 邻居 MAC（观测） |
|---|---|---|
| 含义 | 本设备端口/接口的物理地址 | 从本设备某个接口**学习到**的对端地址 |
| 来源 | IF-MIB `ifPhysAddress` | ARP/NDP（IP↔MAC）、FDB（MAC→本机桥端口）、LLDP |
| 归属表 | `device_interfaces.mac_address` | `snmp_neighbor_entries.mac_address` |
| 唯一性 | 全局归一化唯一（一个物理网卡只允许一个网口） | 不唯一，可被多台设备、多个端口同时观测 |
| 能否回写对方 | 禁止 | 禁止 |

现有实现中：

- 自身 MAC 由 `ports.rs` 采 ifPhysAddress，经端口同步写入 `device_interfaces`；
- 邻居 MAC 由 `neighbor_table.rs` 采 ARP/NDP，写入 `snmp_neighbor_entries`；
- 两者已经是不同表、不同语义，**不会互相覆盖**。

但缺了用户指出的这层业务逻辑：

1. `snmp_neighbor_entries.interface` 取的是 **ARP/NDP 实例里的 ifIndex 对应接口名**
   （通常是 `Vlanif10`/SVI 等三层接口），不是「这个 MAC 从哪个物理口学到的」；
2. `neighbor_table.rs::walk_vlan_map` 只把 `dot1qTpFdbPort` 用于 MAC→VLAN，
   **桥端口值（value）被直接丢弃**（L75-120），所以 FDB 的「MAC→本机桥端口」
   信息没有落库；
3. 结果就是：能回答「邻居 MAC 属于哪个 VLAN」，但不能回答
   「该 MAC 是从本机的哪个接口学习到的」。

### 11.2 目标模型：自身事实、观测事实、归属关系分离

```
device_interfaces.mac_address           // 自身接口 MAC（唯一、权威）
        ▲ if_index
        │
snmp_neighbor_entries                   // 邻居观测：IP↔MAC + 归属的本机接口
  ip_address, mac_address, vlan_id,
  local_if_index, local_interface_id,   // 本机学习接口（新）
  local_source, local_port_count        // 依据与多端口计数（新）
        │ mac_address
        ▼
snmp_fdb_entries                        // FDB 原始观测（MAC→桥端口→ifIndex）
  mac_address, vlan_id, bridge_port, if_index, fdb_status
```

- **不合并语义**：自身 MAC 仍只存 `device_interfaces`；邻居 MAC 仍只存
  `snmp_neighbor_entries`；FDB 是邻居 MAC 的「学习位置证据」，单独存。
- **邻居行保留一条主归属**：同一 `(device, ip, mac)` 若在多个本机端口学到，
  `local_port_count` 记录端口数，`local_if_index` 存主端口（物理口优先、
  ifIndex 最小）；完整端口集合在 `snmp_fdb_entries` 里可查。
- **明确命名**：UI 上把 `interface` 标为「三层接口（ARP/NDP）」，
  把 `local_*` 标为「学习到该 MAC 的本机接口」，避免用户误以为 ARP 的
  `Vlanif10` 就是物理接入端口。

### 11.3 表结构（增量）

```sql
-- FDB 原始观测：MAC 从哪个桥端口学到（Q-BRIDGE / BRIDGE）
CREATE TABLE IF NOT EXISTS snmp_fdb_entries (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    device_id UUID NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    mac_address VARCHAR(20) NOT NULL,
    -- 0 = 未知（非 Q-BRIDGE 设备）；避免 NULL 破坏唯一键
    vlan_id INTEGER NOT NULL DEFAULT 0,
    bridge_port INTEGER,
    -- 0 = 桥端口未映射到 ifIndex
    if_index INTEGER NOT NULL DEFAULT 0,
    fdb_status VARCHAR(16) NOT NULL DEFAULT 'learned',
    first_seen TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_seen TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(device_id, mac_address, vlan_id, if_index)
);
CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_if
    ON snmp_fdb_entries(device_id, if_index);
CREATE INDEX IF NOT EXISTS idx_snmp_fdb_entries_device_mac
    ON snmp_fdb_entries(device_id, mac_address);

-- 邻居行增加本机学习接口归属
ALTER TABLE snmp_neighbor_entries
    ADD COLUMN IF NOT EXISTS local_if_index INTEGER,
    ADD COLUMN IF NOT EXISTS local_interface_id UUID
        REFERENCES device_interfaces(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS local_source VARCHAR(16) NOT NULL DEFAULT 'arp',
    ADD COLUMN IF NOT EXISTS local_port_count INTEGER NOT NULL DEFAULT 0;

ALTER TABLE snmp_neighbor_entries
    ADD CONSTRAINT chk_snmp_neighbor_local_source
    CHECK (local_source IN ('fdb', 'lldp', 'arp', 'ndp'));

CREATE INDEX IF NOT EXISTS idx_snmp_neighbor_entries_local_if
    ON snmp_neighbor_entries(device_id, local_interface_id);
```

同步 `foims-init` 建表、`check.rs` 列/索引清单与 `upgrade/1.0/` 迁移脚本。

### 11.4 采集整合：ARP/NDP + FDB 一次会话完成

在 `neighbor_table.rs` 内扩展（仍由 `get_neighbor_table_via_snmp` 一个入口返回）：

```
采集：
1. ifName 映射（已有）
2. IPv4 ARP（已有）：ip ⇄ mac + arp_if_index
3. IPv6 NDP（已有）：ip ⇄ mac + arp_if_index
4. Q-BRIDGE FDB：
   - dot1qVlanFdbId（已有）：FdbId → VLAN
   - dot1qTpFdbPort：实例 (FdbId + MAC)，值 = bridge_port   ← 现在被丢弃
   - dot1qTpFdbStatus：实例同上，值 learned(3)/self(4)/...
   - dot1dBasePortIfIndex：bridge_port → ifIndex
5. 非 Q-BRIDGE 回退：
   - dot1dTpFdbPort / dot1dTpFdbStatus（无 VLAN，vlan_id=0）

返回：
- neighbors: Vec<NeighborEntry>（含 ip/mac/arp_if_index/vlan）
- fdb: Vec<FdbEntry>（mac/vlan/bridge_port/if_index/status）
```

实现要点：

- `walk_vlan_map` 改为 `walk_fdb_map`，返回 `mac → Vec<FdbEntry>`，
  **不再丢 bridge port**；VLAN 富化只是其中一项。
- bridge port → ifIndex 用 `dot1dBasePortIfIndex`；若设备只有 Q-BRIDGE
  没有 BRIDGE 表，可尝试 `dot1qTpFdbPort` 的桥端口与 ifIndex 的
  `dot1dBasePortIfIndex` 缺失时保留 `if_index=0`，不猜。
- FDB 可能上万条：沿用 `mac_scan_timeout_secs`，并设单次上限
  （如 50,000 条）防止内存与落库放大；超限时记
  `fdb_truncated`，本轮不清理旧 FDB 快照。
- 任一 FDB 表失败时，ARP/NDP 仍返回，归属降级到 ARP ifIndex。

### 11.5 归属决策：优先 LLDP，其次 FDB，最后 ARP/NDP

对每条邻居 `(ip, mac)`：

```
候选端口 = fdb[mac] 中 fdb_status == learned 的项
if lldp 能确认该邻居（管理地址或 chassis MAC 匹配）:
    local_if = lldp.local_if_index; source = 'lldp'
else if 候选端口非空:
    local_if = 物理口优先、if_index 最小者; source = 'fdb'
    local_port_count = 去重后的 if_index 数
else:
    local_if = arp_if_index; source = 'arp'/'ndp'   // 三层接口，不是物理口
```

- **self 过滤**：`mac ∈ 本设备 device_interfaces.mac_address` 或
  `fdb_status == self` 的项直接丢弃，不进入邻居表，也不进入 FDB 归属。
- **VLAN**：FDB 项的 VLAN 优先；无 FDB 时沿用接口名解析（`Vlanif10`）或空。
- **典型例子**：
  - `GE0/1` 自身 MAC `AA:...:01` 在接口表；
  - ARP：`10.0.0.9 ⇄ BB:...:09`，ARP ifIndex = `Vlanif10`；
  - FDB：`BB:...:09 → bridge_port 7 → ifIndex 7 → GE0/7`，VLAN 10；
  - 最终邻居行：`ip=10.0.0.9, mac=BB:...:09, vlan=10,
    local_if_index=7, local_interface=GE0/7, local_source='fdb'`。
  - 若设备不支持 FDB，则 `local_interface=Vlanif10, local_source='arp'`，
    UI 明确标注这是三层接口，不是接入端口。

### 11.6 落库整合（`sync_macs_from_snmp`）

顺序：

```
1. 采集 neighbors + fdb（同一 SNMP 会话）
2. 查询本设备自身 MAC 集合、if_index → device_interfaces.id/name 映射
3. 过滤 self（MAC 命中自身接口或 FDB status=self）
4. 归属决策（§11.5），解析 local_interface_id
5. 事务内：
   a. UPSERT snmp_fdb_entries（按 device/mac/vlan/if_index 唯一）
   b. 删除本轮 FDB 未出现的旧行（仅 FDB 采集成功时）
   c. UPSERT snmp_neighbor_entries（保留现有 (device, ip, mac) 唯一键，
      写入 local_if_index/local_interface_id/local_source/local_port_count）
   d. 现有邻居陈旧行清理与事件 diff 保持不变
```

- `snmp_fdb_entries` 用 `first_seen/last_seen` 做快照，避免每轮 DELETE 全表；
  每轮按 `last_seen < 本轮开始时间` 清理未再出现的行。
- 邻居表仍保持「采集成功才清理」语义；FDB 失败时只降级归属，不删 FDB 旧快照。
- 事件 diff 的键仍是 `(ip, mac)`，不变；归属变化不影响新增/移除判定。

### 11.7 API 与前端展示

邻居列表返回新增：

```
ip_address, mac_address, vlan_id,
interface,                 // 三层接口（ARP/NDP），保留原字段
local_if_index,
local_interface_id,
local_interface_name,      // join device_interfaces.name
local_source,              // fdb | lldp | arp | ndp
local_port_count
```

- MAC 页签列：
  `邻居 IP | 邻居 MAC | VLAN | 学习本机接口 | 来源 | 关联端口数`。
- 接口页签：
  - 自身 MAC 列继续来自 `device_interfaces.mac_address`，表头明确为
    「本机接口 MAC」；
  - 点击某个端口可查看「该端口学习到的邻居 MAC」（按 `local_interface_id` 查询），
    与「本机 MAC」分开展示。
- 文案区分：
  - 「本机接口 MAC」= 自身；
  - 「邻居 MAC（学习到）」= 对端；
  - 「学习接口」= FDB/LLDP 给出的本机接口；
  - 「三层接口」= ARP/NDP 的 ifIndex，不等于物理接入端口。

### 11.8 边界与风险

| 场景 | 处理 |
|---|---|
| MAC 学在上联/Trunk 口 | 如实记录为「学习口」，文案不写「直连」，避免误判拓扑 |
| 同一 MAC 多端口学习（双上行/Hub） | `local_port_count>1`，主端口取物理口且 ifIndex 最小；完整集合查 FDB 表 |
| LAG 聚合口 | bridge port→ifIndex 可能映射到聚合口；优先显示聚合口，成员关系由 LAG 台账补充 |
| 同一 MAC 多 VLAN | FDB 按 (mac, vlan, if_index) 分行；邻居行取主端口，VLAN 用 FDB 值 |
| 设备不支持 FDB | `local_source='arp'`，只显示三层接口，明确降级 |
| FDB 表超大/超时 | 记 `fdb_truncated`/失败，本轮不清理旧 FDB，不影响邻居同步 |
| MAC 漂移 | 以本轮快照为准；`last_seen` 体现最近观测，不做历史轨迹 |
| 自身 MAC 出现在 FDB/ARP | self 过滤，双向都不写入邻居表 |
| 路由口（无桥） | 无 FDB，ARP ifIndex 即物理口，`local_source='arp'` 可接受 |

### 11.9 实施顺序

| 阶段 | 内容 |
|---|---|
| P0 | `walk_fdb_map` 保留 bridge port + status；`dot1dBasePortIfIndex` 映射；新增 `snmp_fdb_entries` 与邻居 `local_*` 列；归属决策纯函数与单测 |
| P0 | `sync_macs_from_snmp` 写入 local 归属与 FDB 快照；self 过滤沿用 |
| P1 | 邻居 API/前端列与「按本机接口查看邻居」；自身 MAC 与邻居 MAC 分栏 |
| P2 | LLDP 管理地址/机箱匹配提升归属优先级；拓扑候选消费 FDB/LLDP |

> 本设计不改变「自身 MAC 只存 `device_interfaces`、邻居 MAC 只存
> `snmp_neighbor_entries`」的边界；新增的只是「邻居 MAC 由哪个本机接口学到」
> 这一层归属证据与其查询能力。
