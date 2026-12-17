# 本文件为开发用版本号控制规则

# 开发版本号格式为vxx.yy.zz
# z 每次修改更新无条件z+1，z>99则y+1，z归零
# y 每次为模块增加小功能、功能优化 则y+1，z归零
# x 每次增加模块（级功能）x+1，y归零，z归零
# 普通小bug修复仅执行z规则，功能bug更新执行y规则，模块级功能更新执行x规则

# 主 Cargo.toml（根 crate foims 即 lib）version = "aa.bb.cc" 关联本文件 vxx.yy.zz
# version版本号改为 "aa.bb.cc"的形式 ，aa bb cc的首个0省略 06.21.10 > 6.21.10
# 映射关系：本文件 x→Cargo.toml 的 b，本文件 y→Cargo.toml 的 c
# 联动仅以下两种触发，本文件 z 段变化（普通修改）一律不触碰 Cargo.toml：
# 1. 本文件 y 段变化（小功能/功能优化，含 z>99 进位）→ Cargo.toml 仅 c+1
# 2. 本文件 x 段变化（模块级功能）→ Cargo.toml b+1，c 归零
# a由开发者根据实际情况手动变更
# 示例：本文件 v0.0.13→v0.0.14（仅 z+1）时 Cargo.toml 保持 0.21.36 不动；本文件 v0.1.0（y+1）时 Cargo.toml 才 0.21.36→0.21.37
# 目的：z 段作为高频修改审计计数，避免智能体高频次修改推高 Cargo.toml 版本号
# crate版本各自递增，某crate版本变更主Cargo.toml的版本都要关联变更（本次修改只涉及crate a则修改crate a 和lib的版本号，crate b版本号不变）
# 前端自切换 Vue 3 + Vite 工程起由 frontend/package.json 的 version 字段承载版本号，复用本文件同一套 x/y/z 判级与联动机制、与 Cargo.toml 相互独立：仅前端修改联动 package.json（z 段不动 / y 段 c+1 / x 段 b+1 且 c 归零，a 段手动），不再 bump 根 Cargo.toml；仅后端修改照旧只联动 Cargo.toml；前后端混合修改按各自维度分别联动。版本计数自 0.1.0（Vue 3 工程确立）起独立递增；Vite 内容指纹（assets/ 哈希文件名）仅承担构建产物缓存命名


# v0.0.1

# 2026100712171501
# 2026年10月7日12点17分15秒 第1次修改 （01用来规避极端情况，通常不可能1秒修改几次）
# 版本采用文本累加机制，每次版本更新新增此版的版本号 时间序号 更新内容。
# 此版本机制自2026年10月7日实行

### 重要！本文件只作为版本记录，智能体阅读到此处请直接跳到页尾，禁止智能体全量引用本文档造成上下文超限 

v0.43.0
2026103015120501
将开发版本记录文档归档到docs/dev_version_achived.md，智能体请勿检索此文件

v0.43.1
2026103015361201
注释审计阶段五（auth/init/data-management/x509/scheduler/visualization/services）：auth 35 个、init 11 个、visualization 13 个、data-management 6 个及主 crate 证书/服务 11 个 handler 统一为路径优先文档；删除复述式注释，保留 why/安全/并发说明；修正 scheduler、topology、test-connection 等不准确注释。仅注释改动，未改代码/错误码/日志；cargo fmt、workspace clippy -D warnings、受影响 7 crate 测试（279 项）全部通过；仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.43.2
2026103016273701
注释审计阶段六（前端纯 TS，41 文件，排除 ts-rs 生成物）：删除 6 文件 10 条名称直译注释（useToast/usePagedList/useSubTabs/pagedFetch/types.visualization/viewModel），其余注释为契约/单位/浏览器坑等 why 说明，保留；未动并行在途的 3 个 SFC 与 i18n JSON。验证：仅注释守卫为空、npm run typecheck、npm run build、biome check、oxlint 均通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.43.3
2026103019014401
注释审计阶段七（前端 SFC，92 个 .vue）：30 文件删除 98 条名称直译/步骤复述注释并清理删除注释后产生的连续空行；12 处 ==== 装饰横幅降级为极简分区标签（ResourcesPage 7、LoginPage 2、SubnetUsageModal 2、DashboardPage 1），全仓 SFC 装饰横幅清零；修正 VisualizationPage 机柜注释错字（柜体会员自动跟随→拖动柜体时机位自动跟随）。保留组件头职责/设计来源、Esc 栈/Teleport/焦点、i18n 动态键、SNMP 协议与脱敏、坐标/单位等 why 注释；未动 i18n JSON 与 ts-rs 生成物。验证：仅注释守卫为空、git diff --check、npm run typecheck、npm run build、biome check、oxlint（318 文件 0 警告 0 错误）均通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.44.0
2026103103594401
SNMP 实时采集改为「每设备单端口」口径：device_interfaces 新增 monitored 列与部分唯一索引（device_id WHERE monitored），升级脚本见 upgrade/0.32/upgrade_0.32.0.sql 第 8 节；LiveCollector 新增采集端口（精确名/忽略大小写/去分隔符三级匹配，未命中或未配置回落探测首端口），仅对目标端口下发计数器 OID 并计算速率，快照 rx_bps/tx_bps 由全端口求和收敛为该端口；worker 比对 monitor_if 变化后重建；新增 GET/PUT /api/agents/{id}/monitor-port 与主机详情网络板块的采集端口下拉（改动后 ≤60s 生效）；详情弹窗 CPU/内存/温度/流量优先展示 30s 内实时快照，温度补进温度/风扇卡片，不落指标库。验证：cargo fmt、workspace clippy -D warnings、foims-snmp/foims-agent-service 单测、gen-ts-types、npm run typecheck 均通过；y 段 +1，Cargo.toml 0.32.10、frontend/package.json 0.1.34 联动

v0.45.0
2026103112243601
修复「前端 CPU/内存/温度非秒级」：根因在采集节奏而非展示层——resource_interval_secs=15 使资源组 15s 才更新、interval_secs 默认 5、SSE 节拍 2s、分块 GET 串行叠加 RTT。删除双节奏设计（config.rs 移除 resource_interval_secs 及其默认函数；collector.rs 删 ResourceSnapshot/resources 缓存与 include_resources 形参，资源组无条件并入每轮 build_items；live_poll.rs 删 WorkerState.last_resources/resource_interval），interval_secs 默认 5→1（`.max(1)` 兜底不变）；collector.rs fetch 改 join_all 分块并发，单轮耗时取最慢分块（foims-snmp 新增 futures-util）；live_api.rs SSE_TICK_SECS 2→1；config.toml.example 同步。次生风险处置：1s 采样把静默窗口内 refresh_notifications 的 UPDATE 频率放大一个量级，alert_episode.rs 新增 NOTIFY_REFRESH_SECS=60 节流与 Episode.last_refresh_at（Resolved→Pending 清零）并补单测。前端新鲜度判定不再依赖两端时钟同步：AgentDetailModal.vue 以本端观察到 collected_at 推进的时刻（liveSeenAt）+ 每秒 nowTick 计算 10s 窗口，新增「采集时间」行与断连提示，CPU/内存/网络三卡标题挂 agent-live-badge（温度卡保留行内实时标记避免重复）；i18n 新增 agents.live_updated_at/live_stream_lost。审计修正 live 模块注释与实际请求口径不一致（mod.rs 单轮 OID 量、collector.rs 分块并发）；useLiveAgents 全量摘要流改为页面级共享（引用计数，归零才 close），看板/主机列表/详情弹窗复用一条 EventSource，避免服务端逐连接重复构建并序列化全量快照（SSE 节拍提至 1s 后该开销同步放大）。验证：cargo fmt、workspace clippy -D warnings、foims-snmp 74 + foims-agent-service 79 单测、npm run typecheck/build、biome、oxlint（322 文件）均通过；pak.sh 部署后 /api/agents/live 采样 collected_at 逐秒推进、cpu/temp 秒级变化，SSE 8s 内 8 推，浏览器硬刷新复验三卡徽标与采集时间逐秒递增。y 段 +1，Cargo.toml 0.32.11、frontend/package.json 0.1.35 联动；foims-common 0.3.17、foims-snmp 0.1.6、foims-agent-service 0.1.24

v0.46.0
2026103114034501
新增 IPMI 带外主机监控集成（模块级）：新建纯 Rust 采集 crate foims-ipmi 0.1.0（ruipmi 0.6.2 RMCP+ 异步会话、SDR 枚举→温度/风扇/电压传感器与 Get Chassis Status 电源状态、test_ipmi 建会话探活）；devices 表新增 ipmi_username/ipmi_password(AES-GCM 密文)/ipmi_port(623)/ipmi_auth_algo(sha1|sha256) 列，monitored_hosts source CHECK 扩为 agent|snmp|ipmi、唯一索引改 (device_id, source)，升级脚本 upgrade/0.33/upgrade_0.33.0.sql；foims-resource 设备 CRUD 加解密/脱敏 + ipmi_configured 计算标记，新增 POST /api/resources/devices/test-ipmi 与 /{id}/test-ipmi（复用 SNMP 同款 SSRF IP 校验）；foims-common 增 [ipmi] 配置段（enabled/interval_secs/timeout_secs/max_concurrency）；agent-service 新增 ipmi_poll（5 分钟轮询落库 source='ipmi'、machine_id='ipmi:{device_id}'、仅 temp 进历史）与 system_agent_ipmi_poll 调度、秒级实时 IpmiLiveRegistry worker（live_poll.rs，采样即建会话+外层 timeout 封顶+退避，仅温度进告警评估），live_api.rs SSE/列表并入 ipmi 快照（LiveSummaryRow 加 source/power_on/fans/volts + LiveSensorRow），alert_episode 兜底扫描按 live_covers_ipmi 动态纳入白名单；agents_api 列表/Top 按 IP 去重 CTE（ROW_NUMBER，优先级 ipmi>agent>snmp，NULL IP 各自成组恒保留）。后端 i18n zh/en 补 log.device.ipmi.*、log.task.*、system.ipmi_live_*；前端 DeviceModal SNMP/IPMI 改左右两栏 + IPMI 连接测试按钮、AgentsPage/AgentDetailModal/DashboardPage 适配 source='ipmi'（IPMI 展温度/风扇/电压/电源、隐藏网络/端口/CPU/内存/磁盘板块与非温度曲线）、useLiveAgents 按 source|device_id 匹配、i18n device.ipmi.*/agents.* 新键。验证：cargo fmt、workspace clippy --all-targets -D warnings、gen-ts-types、IPMI 纯函数单测（machine_id/传感器聚合/去重 rank/payload 归一/test-ipmi SSRF 拒绝）、npm run typecheck/build、biome、oxlint 均通过。x 段 +1，Cargo.toml 0.32.11→0.33.0、frontend/package.json 0.1.35→0.1.36 联动；foims-common 0.3.18、foims-models 0.2.20、foims-resource 0.1.20、foims-agent-service 0.1.25、foims-ipmi 0.1.0

v0.47.0
2026103119214901
主机监控页新增管理员网络调试工具集（本页子功能，y 段 +1）：顶栏"调试"按钮打开多标签弹窗 DebugModal.vue（Ping/SNMP/MIB/端口·DNS 四标签），五端点挂 /api/agents/debug/*（ping/dns/port 主 crate src/debug.rs、snmp/mib foims-snmp::debug，均手动输入目标、角色由 nest 的 agent_admin_guard 承接）；SSRF 口径收敛为 foims-common::net 的 resolve_probe_ip/guard_probe_ip（test-snmp 内联校验改为复用同函数），ping 限 1-10 包/-W 8s、GET 上限 60 OID、walk 有界 500 行、固定 5s 短超时；MIB 对照为静态精选表（MIB-II system 组/ifTable·ifXTable 常用列/hrStorage/cisco·huawei·h3c enterprise 前缀，OID↔名称双向查，mib 双向查/name_of 4 单测）；服务端 i18n zh/en 补 server.debug.* 与 device.snmp.multicast_forbidden/link_local_forbidden（后者为 net.rs 既有引用的历史缺口一并补齐），前端 i18n 补顶级 debug.* UI 命名空间（server.debug.* 翻译已随上次提交入库），gen-ts-types 再生成 Ping/PingResult/Dns/PortResult/SnmpDebug/ MibEntry 等 8 个载荷类型。验证：cargo fmt、workspace clippy -D warnings、前端 typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.0→0.33.1、frontend/package.json 0.1.36→0.1.37 联动；foims-common 0.3.19、foims-models 0.2.21、foims-snmp 0.1.7

v0.48.0
2026103120000001
通知模块新增 Webhook 推送渠道（通用/钉钉/企业微信，参考 uptime-kuma 群机器人实现，y 段 +1）：foims-auth 新建 webhook.rs（三渠道配置存取 system_configs config_type='webhook' key-value、钉钉 HMAC-SHA256 加签 timestamp+sign 与 Base64 URL 编码、企微固定端点 text 消息、通用 POST JSON title/message；统一入口 send_notification_webhook 按 WebhookNotifyKind 读矩阵开关门控、逐渠道尽力发送失败仅留痕，业务封装 send_ip_change/device_swap/host_alert/unknown_device_webhook 与 smtp 侧发送函数一一对应）；smtp.rs 通知文案提取为 *_message 共用函数（ip_change/device_swap/host_alert/unknown_device + host_alert_metric_label），邮件与 Webhook 渠道复用同一文案；NotificationMethods 扩展 webhook_ip_change/webhook_agent_alert/webhook_snmp_event（serde default_true 兼容存量 JSON，无 schema 变更）；通知触发点接入三处（snmp/events/notify.rs 两类 IP 异动、snmp/events/mod.rs 未知设备、agent-service/alert_episode.rs 主机告警，email Option 改引用模式避免 move）；主 crate 新增 GET/PUT /api/system/webhook/config（secret 掩码 has_secret 口径同 SMTP has_password、留空保留、http(s) scheme 校验）与 POST /api/system/webhook/test（分渠道测试）；workspace 增 reqwest 0.12（default-features=false, json+rustls-tls）与 hmac 0.13（foims-auth 引入）；服务端 i18n zh/en 补 log.webhook.*，前端 i18n 补顶级 webhook.* 卡片文案与 server.webhook.* 消息段、删除 notification.pending 占位；系统-通知配置页 SMTP 卡片后新增 Webhook 卡片（三渠道表单+分渠道测试按钮，system.css 补 form-hint/webhook-test-actions），通知矩阵 Webhook 列由"待实现"占位改为 checkbox；gen-ts-types 再生成 WebhookChannel/WebhookConfigResponse/UpdateWebhookConfigRequest/TestWebhookRequest。验证：cargo fmt、workspace clippy --all-targets、foims-auth/foims-snmp/foims-agent-service 单测（82+87+78，含钉钉加签标准向量 Python hmac 对照）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.1→0.33.2、frontend/package.json 0.1.37→0.1.38 联动

v0.49.0
2026103120241101
用户管理支持手机号码（小功能，y 段 +1）：users 表新增可空列 phone VARCHAR(20)（口径同 employees.phone：数字与 + - 空格、≤20 字符、空串规范化 NULL），升级脚本见 upgrade/0.33/upgrade_0.33.0.sql 第 4 节，foims-init 建表代码与 check.rs 列清单同步；foims-models User/UserCreate/UserUpdate 增加 phone（更新侧沿用 EmployeeUpdate 同款双层 Option 三态：缺省不修改/null 清空/有值更新），foims-auth 用户 CRUD（列表/详情/新增/编辑的 SELECT/INSERT/UPDATE）与登录链路（本地/两步/邮箱验证码/LDAP/SSO 的行查询与 User 构造）全部带出 phone；UserModal 第一步布局调整——状态下拉移到用户名后（同排），新增手机号码输入框（type=tel，与邮箱同排），载荷随新增/编辑提交、空串表示清空；前端 i18n 新增 user.phone/phone_placeholder 与 server.user.validation.phone_length/phone_invalid（zh/en），gen-ts-types 再生成 User/UserCreate/UserUpdate。验证：cargo fmt、workspace clippy -D warnings、foims-models/foims-auth/foims-init 单测（87+57+321，含 phone 三态与超长拒绝新用例）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.2→0.33.3、frontend/package.json 0.1.38→0.1.39 联动；foims-models 0.2.22、foims-auth 0.1.10、foims-init 0.1.19

v0.50.0
2026103122135801
邮件通知与 Webhook 通知解耦重设计（收件人与目标均按通知类型独立订阅，y 段 +1）：废弃全局通知方式矩阵（NotificationMethods 与 notification/methods 键删除，snmp/notify.rs、snmp/events/mod.rs、agent-service/alert_episode.rs 四处矩阵门控移除）；新增 NotifyScope（ip_change/agent_alert/snmp_event，serde 缺省按启用）与 NotifyKind 贯穿两渠道；邮件收件人 notification.email_recipients 由 UUID 字符串数组改对象数组 [{user_id+scope 平铺}]，send_notification_email 按收件人订阅过滤 BCC（send_*_email 公共签名不变，触发点零改动）；Webhook 改多目标单行存储 webhook.targets=[{id/name/channel/url/secret(AES-GCM 密文)/scope 平铺}]（≤20 条），WebhookChannel 补 label，企业微信改存完整群机器人 URL（废弃 wecom_key），webhook.rs 分层为 load_webhook_targets_raw（GET 解析失败向上报错防管理员覆盖丢失全部目标）/load_webhook_targets（发送侧解密失败降级空+留痕）/save_webhook_targets（secret None=按 id 保留已存密钥语义）与 test_webhook_target 按 id 测试，send_notification_webhook 按目标 scope 过滤；端点改 GET/PUT /api/system/notification/recipients 与 GET/PUT /api/system/webhook/config（WebhookTargetView has_secret 掩码、id 1-64/name≤100/url 1-2048 校验、HashSet 查 id 重复、validator 不递归 Vec 手动逐条 validate）+ POST /api/system/webhook/test；upgrade/0.33/upgrade_0.33.0.sql 追加第 5 节（收件人正则门槛保护转换对象数组保序、旧四键→三条初始目标且 dingtalk_secret 密文原样嵌入/wecom_key 拼前缀、旧键清理）；NotificationTab.vue 重写（Webhook 目标卡片列表增删+未保存禁测+每目标订阅勾选、邮件收件人订阅表格，通知矩阵删除），system.css 改 .recipients-table/.webhook-target 系列，前端 i18n webhook.*/notification.*/server.webhook.*/server.notification.** 键重写且补历史缺失 server.webhook.config_query_failed；gen-ts-types 再生成（新增 MailRecipient/NotifyScope/NotificationRecipients/WebhookTargetView/WebhookTargetPayload，删除 NotificationMethods/NotificationSettings 孤儿生成物）。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-auth/foims-snmp/foims-agent-service 单测（82+78+89 合计 249）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.3→0.33.4、frontend/package.json 0.1.39→0.1.40 联动；foims-auth 0.1.11、foims-snmp 0.1.8、foims-agent-service 0.1.26

v0.50.1
2026103122384801
通知配置页布局优化（仅前端，z 段 +1）：NotificationTab.vue 卡片顺序调整为 SMTP → 邮件通知 → Webhook（Webhook 移至页签最后），邮件收件人卡片标题 notification.settings 文案"通知配置"改"邮件通知"（en 同步 Email Notifications）；Webhook 卡片由逐条卡片块改为 data-table 表格行内编辑（名称/类型/地址/钉钉加签密钥/接收内容/操作六列，table-layout fixed 百分比列宽，非钉钉行密钥列"—"占位，操作列测试/删除按钮 readonly 也渲染仅禁用以固定 colspan，url_hint 提示上移表格上方），编辑逻辑与保存/测试流程零改动；system.css 删 .webhook-target/.webhook-target-grid/.webhook-target-footer/.webhook-target-actions 卡片系列，新增 .webhook-table 列宽与 .cell-input 控件类（控件加类避免 td input 降序特异度警告）、.webhook-actions-cell 改 flex gap 消除 .btn 结尾降序特异度警告，保留 .webhook-scope checkbox 组。验证：npm run typecheck/build、biome（0 警告）、oxlint（0 警告）均通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.51.0
2026103123031401
日志页新增「运行日志」页签（登录日志右侧，SSE 实时推送，y 段 +1）：主 crate 新建 src/log/live.rs——LiveLogLayer 挂订阅器链尾（过滤口径与控制台层一致但放行全部激活语言的 foims_log::{lang} 事件，普通 tracing 事件不带语言标记对所有连接可见），事件经 FieldCollector 收集（message 主文案+其余字段 k=v 追加）序列化为 LiveLogEvent{ts/level/target/lang/message/skipped} 投入进程级 broadcast 通道（容量 512，无订阅者发送即失败零开销）；新增 GET /api/logs/live（admin/auditor，沿用 admin_guard /api/logs/** 矩阵+AdminOrAuditorUser 提取器二次校验），lang 参数按 active_log_langs 白名单校验、缺省/非法回落控制台语言，BroadcastStream 逐条过滤下发 SSE named event "log"，慢消费者 Lagged(n) 下发 skipped 占位事件不断流，keepalive 15s + X-Accel-Buffering: no；setup_logging 接线该层；nginx foims.conf/foims-dev.conf 仿 /api/agents/live/stream 先例新增 /api/logs/live location（关缓冲+1h 读超时）；workspace 增 tokio-stream 0.1（sync feature，根 crate 引用）。前端 useLiveLogs 组合式函数（EventSource 随页签激活启停、断线浏览器自动重连、缓冲上限 1000 丢最旧、暂停=丢弃新事件不积压、复用 useLiveAgents.parseJson），LogsPage.vue 四页签+终端风格深色滚动窗（等宽字体、级别着色 error红/warn黄/debug灰、底部跟随滚动仅用户停在底部时生效、上翻不抢滚动条、暂停/清空按钮、连接状态红绿点），i18n zh/en 补 logs.runtime_logs、logs.live_* 九键与 server.logs.live_unavailable，gen-ts-types 生成 LiveLogEvent。验证：cargo fmt、workspace clippy --release -D warnings、gen-ts-types、npm run typecheck/build、biome（0 警告）、oxlint（0 警告）均通过。y 段 +1，Cargo.toml 0.33.4→0.33.5、frontend/package.json 0.1.40→0.1.41 联动

v0.51.1
2026110113465601
修复「下载 Agent 配置包提示 CA/证书缺失但文件实际存在」（普通 bug 修复，z 段 +1）：根因是历史 root 身份运行期签发的物料属主残留 root（私钥 0600 root:root），服务切换 foims 用户后读取被拒，下载接口把一切读错误（含权限不足）静默映射为「未生成」误导排查。代码修复：foims-agent-service/api.rs 新增 read_material——NotFound 才按 Conflict「未生成」引导，其余 IO 错误记 log.agent.package_material_read_failed 后按 Internal 的 server.agent.material_read_failed 透出（前端文案指引检查服务运行账户对 /etc/ssl/foims-ca 与 /etc/ssl/foims-certs 的读取权限），ca.pem 读取统一 read_to_string（组包改 as_bytes）；api.rs 新增两条单测（不存在→409、目录冒充文件读失败→500）。环境处置：/etc/ssl/foims-ca、/etc/ssl/foims-certs chown foims:foims（权限模式不变，属主修正后下载即时恢复 200）。i18n：服务端 log zh/en 补 package_material_read_failed，前端 server.agent 补 material_read_failed。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-agent-service 单测（86 项）、npm run typecheck/build 均通过；UDS 实测 GET /api/agents/config-package?format=zip 返回 200 且 zip 含 agent.toml/ca.pem/client.pem/client.key。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.52.0
2026110115453301
权限审计与监听端口读写双端校验（功能优化，y 段 +1）：权限审计确认服务以普通用户 foims 运行、UDS /run/foims/api.sock 属主 foims:www-data 0660、systemd AmbientCapabilities=CAP_NET_BIND_SERVICE 仅服务 trap 特权端口绑定、ReadWritePaths 限定 /var/log/foims /etc/foims /usr/share/foims/backups（web 目录刻意排除防改写自身资源）；历史 root 运行期残留属主已全部 chown foims（/etc/ssl/foims-ca、/etc/ssl/foims-certs、/var/log/foims 日志）；/usr/bin/foims 与 /usr/share/foims/web 按 scripts/build-pkgs.sh 打包约定保留 root 属主 755/644（防服务账户篡改自身程序与资源，服务与 nginx 均只读使用）。端口合法域收敛进 foims-common：新增 SNMP_TRAP_STANDARD_PORT=162、UNPRIVILEGED_PORT_MIN=1025、UNPRIVILEGED_PORT_MAX=65534 与 is_valid_trap_port（仅 162 或 1025-65534）、is_valid_agent_port（仅 1025-65534），Config::load 启动校验与 src/system/config.rs validate_config_for_save 落盘前校验同口径（非法端口写入即 400，防「保存后重启永久起不来」的持久化自伤），foims-common 补边界单测（0/161/443/1024/1025/65534/65535）；前端 SnmpTrapCard/AgentServiceCard 保存前同口径校验并同步 input min/max，i18n zh/en 更新 agent 与 snmp_trap 两处端口范围文案。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-common 单测（含 2 新增端口用例）、npm run typecheck/build 均通过；pak.sh 部署（v0.33.6/0.1.42）后 UDS 实测 PUT /api/system/config——trap 80/161/1024/65535 与 agent 80/161/1024/65535 全部 400（invalid_param 精确到参数名与合法域），trap 162/1525 与 agent 1025/65534/9100 落盘 200，GET 读侧复核一致；trap 启用重启后 ss 实测 0.0.0.0:162（cap_net_bind_service 特权绑定生效）与 0.0.0.0:1525（非特权）均由 foims 进程持有，验证后恢复 enabled=false 基线；新 Config::load 启动校验下服务重启正常。部署前置：仓库 config.toml 与生产漂移（缺 snmp.live/ipmi 段与 agent enrollment_token），已回同步后再部署避免 pak.sh 覆盖丢配置。y 段 +1，Cargo.toml 0.33.5→0.33.6、frontend/package.json 0.1.41→0.1.42 联动

v0.52.1
2026110116052901
数据管理页监听配置提示细化（仅前端，z 段 +1）：AgentServiceCard 与 SnmpTrapCard 的保存前校验由「地址+端口混合一条 toast」拆分为独立校验、分别提示——先校验监听地址（不合法提示 snmp_trap/agent_service.invalid_bind_addr，带 {host} 实际输入值），再校验端口（不合法提示新增的 invalid_port，带 {port} 实际输入值，合法域文案与后端同口径：trap 仅标准 162 或非特权 1025-65534、agent 仅非特权 1025-65534），命中即提示并终止提交；i18n zh/en 每段由 1 键拆为 2 键（invalid_bind_addr 文案收敛为纯地址语义 + 新增 invalid_port）。验证：npm run typecheck/build、biome（0 警告）、oxlint（0 警告）均通过；pak.sh 部署后线上产物含两条校验分支与新文案。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.52.2
2026110116273001
修复 v0.52.1 校验提示的 TypeError 回归（仅前端，z 段 +1）：v-model 对 `<input type="number">` 自动 looseToNumber，端口 ref 在合法输入时是 number（非法残留才是 string），v0.52.1 新增的 invalid_port 提示参数直接对 `.value` 调 `.trim()` 导致校验失败分支抛 `TypeError: ... .trim is not a function`——表现为填非法端口点保存时警告 toast 不弹且控制台报错。修复为 `String(...).trim()` 统一转字符串后再 trim（AgentServiceCard / SnmpTrapCard 两处），并补注释说明该隐式转换。验证：npm run typecheck/build、biome（0 警告）、oxlint（344 文件 0 警告）通过；pak.sh 部署后线上产物 SystemPage 确认两处 `String(...).trim()` 修复形态（浏览器自动化环境不可用，待用户界面复测）。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.53.0
2026110217450001
主机监控实时链路补齐 agent 来源（三来源全链路秒级显示，y 段 +1）：agent 上报此前仅入库 + 页面 30s 轮询，看板 SOURCE_RANK 已预留 agent 优先级却收不到实时行。live_poll.rs 末尾新增 AgentLiveRegistry（DashMap 以 machine_id 为键——删除主机后同机重注册以新 monitored_hosts.id 覆盖同键条目自愈，不留旧 id 幽灵行；值含 host_id/machine_id/hostname/ip/os + AgentLiveSnapshot 读数），ingest.rs 入库事务提交成功后同步 upsert（429 频控/禁用/入库失败路径不覆盖，注册表始终反映已接受上报），流量合计抽 sum_net_bps 自由函数与历史快照 json 复用；LiveSummaryRow 新增 disk_usage_pct（仅 agent 有实时读数，SNMP/IPMI 为 None），live_api.rs agent_summary_row（vendor 取 OS 名、device_id 取 monitored_hosts.id）并入 summary_rows 三来源合并排序，SSE StreamState 增 agent_revision 任一注册表写入即推送；ReportContext/spawn_report_server_task/AppState/main.rs 全链路传注册表。前端 AgentsPage liveRow 对 source='agent' 按 `agent|{行 id}` 匹配实时快照并新增 liveDisk 磁盘列实时覆盖，AgentDetailModal live 对 Agent 主机按行 id 精确匹配（删除原 IP 兜底防同 IP 误配他源行）、网络卡实时徽标收敛为仅 SNMP 来源，两处来源徽标统一 SOURCE_LABEL_KEYS 三来源映射；i18n zh/en 新增 agents.source_agent；gen-ts-types 再生成 LiveSummaryRow。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-agent-service 86 单测（含 agent 注册表同机覆盖与 agent 摘要/三来源排序新用例）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.6→0.33.7、frontend/package.json 0.1.42→0.1.43 联动；foims-agent-service 0.1.26→0.1.27

v0.54.0
2026110218000001
agent 实时秒级采集上报推送通道（y 段 +1）：此前 agent 源实时性受制于批量攒批节拍（report_interval_secs 缺省 60、服务端下限 10s），显示延迟等于上报间隔。新增 `POST /agent/v1/realtime` 实时通道：agent 采集出帧即送（best-effort 不重试不排队，通道满/失败即弃帧，下一帧自然取代），服务端不入库、仅覆盖内存实时注册表——实时粒度即 agent 采集间隔 collect_interval_secs（缺省 5s，可配 1-60s），批量通道（攒批入库/频控/退避）节奏与语义完全不变。实现：reporter.rs 将 TLS 构建/建链/单请求交换抽为 build_client_tls_config、build_h3_transport、h3_post_once 自由函数（上报循环与实时通道共用同一建链与请求模板），新增 RealtimeChannel 独立复用连接任务（mpsc 容量 2，try_send 满即丢帧保最新帧语义），采集任务每帧同时入批量队列与实时通道，report_once/--once 冒烟路径不受影响；服务端 ingest.rs 新增 realtime 处理分支（与批量通道共用 bearer_token 鉴权与 validate_report 单帧校验口径，唯一库交互为 machine_id→id/status 只读 SELECT，未注册 404/已禁用 403/库错 500，成功回 {"ok":true}），快照构造抽 agent_live_snapshot 共用助手；AgentLiveRegistry.upsert 改 collected_at 单调合并（entry 原子写，实时帧先到、批量旧帧后到不回退快照，未更新不推进代数不触发 SSE 空推送）；report_server.rs handle_request 路由放行 REALTIME_PATH（body 上限沿用单帧 max_report_bytes）。前端零改动（注册表+SSE 链路复用）。验证：cargo fmt、双 workspace clippy --all-targets -D warnings、foims-agent-service 86 单测（含注册表旧帧不回退用例）、foims-agent workspace 179 单测。y 段 +1，Cargo.toml 0.33.7→0.33.8、foims-agent-service 0.1.27→0.1.28；foims-agent workspace 0.5.2→0.5.3；前端无改动不联动

# v0.54.1

# 2026110117551801
# 2026年11月1日17点55分18秒 第1次修改

1.foims-agent 正式拆分至独立仓库（CI 拆分，主程序代码零改动）：agent 交叉构建 job（fmt/clippy/本机单测 + zig 0.13.0/llvm-mingw 20261020 交叉工具链 + build-agent.sh 多平台组包）自 ci.yml/release.yml 整体迁至独立仓库（github.com/o-i-i-o/foims-agent）自建的 .github/workflows/ci.yml（push 全分支 + tag 触发，tag v<agent 版本> 随 CI 发布至该仓 Release）与 release.yml（workflow_dispatch 手动发布，prepare 任务从该仓根 Cargo.toml [workspace.package] version 推导 tag）；主仓 ci.yml/release.yml 删除 agent-build 任务与发布物中的 agent 系统包（release needs 收敛为 [build] / [prepare, build]，files 仅留主程序产物）——此前 agent 构建依赖主仓检出 foims-agent/ 目录，而该目录已被 .gitignore 排除，远端 checkout 后并不存在，拆分同时消除该断链；da-scripts/release_check.sh 摘除 Agent 多平台安装包检查（对齐 CI 口径）；biome.json 清理 !foims-agent 死排除项；code-style.md 工程结构与依赖树说明同步独立仓库口径。验证：agent 仓 workflow 与原主仓 agent-build 任务逐步对齐复核；主程序代码/Cargo.toml 零改动，仅 dev_version z+1，Cargo.toml/package.json 不联动

# v0.54.2

# 2026110120380001
# 2026年11月1日20点38分00秒 第1次修改

1.修复主仓 CI 单元测试失败（controlled_copies_in_sync，build 任务「运行测试」步骤 exit 101，本地通过仅因本地存在 foims-agent 联调 clone）：根因是拆分遗漏——双副本漂移校验测试 crates/foims-common/tests/protocol_copy_sync.rs 硬编码读取主仓根下 foims-agent/crates/foims-protocol/ 副本文件，该目录为 .gitignore 排除的本地联调 clone，主仓 CI 检出后不存在，读取即 panic（No such file or directory）。修复方案（跳过而非删除）：漂移自动检查确有必要保留，测试内检测主仓根 foims-agent/ 目录存在性——本地联调 clone 存在时执行比对拦截漂移，主仓 CI 检出后该目录不存在时 eprintln 提示并跳过（主仓 CI 只管主仓，两项目仅通过网络通信、代码完全隔离）；模块头注释同步更新跳过口径。验证：cargo fmt、cargo clippy -p foims-common --release --all-targets 0 警告；测试双分支实测——本地（clone 存在）1 passed（比对执行）、临时移走 foims-agent 模拟 CI 环境 1 passed（走跳过分支，未跳过则会因读文件 panic），移走目录已复原；仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.55.0
2026110220300001
修复主机监控 SNMP/agent 双源采集数据不准与互不一致（功能 bug 更新，y 段 +1）：实测本机（snmpd 5.9.5.2）三轮 snmpget 与 /proc/stat 对照，定位四处根因并修复——1) CPU 使用率虚高实锤：ssCpuRawSoftIrq/Steal/Guest/GuestNice 四列计数器在 snmpd 5.9.5.2 下完全失真（SoftIrq 47.9M vs /proc/stat 真实 10k、Steal 34.2M vs 真实 0、Guest≈intr 中断总数，疑似读错 /proc/stat 行），计入 total 导致 10s 窗口 3% 真实使用率被算成 37%；metrics.rs CPU_RAW_TOTAL_IDXS 由 8 列收敛为 User/Nice/System/Idle/Wait/Interrupt 六列（多轮对照与 /proc/stat 一致），注释记录实测依据与残余误差评估（total 少计真实 softirq/steal，使用率略高估 <5% 可接受）；2) SNMP 磁盘列表混入 10 个 tmpfs 噪音行：disks_from_storage 新增 is_excluded_disk_mount 过滤 /dev、/proc、/sys、/run 四子树挂载点（net-snmp 为 tmpfs 建 FixedDisk 行），与 agent 侧排除口径对齐；3) 网卡 ifSpeed=0（RFC 2863 速率未知）被归一为 0 Mbps 误导展示：speed_mbps 改 filter(|s| *s > 0) 映射 None（结构体注释「未知为 None」从未落实）；4) agent 侧 filesystem 挂载点排除 /run/credentials/.+ 扩为 /run 整树（tmpfs 内存盘不进容量统计，与 SNMP 侧一致，node_exporter 基础规则不变注明本项目扩展）。agent 服务端证书 SAN 自愈（此前 IP 变更后旧证书 SAN 不含新 IP，agent 握手永久失败需人工删指纹文件重签）：cert.rs 新增 AGENT_CERT_SANS_FILE（agent_cert_sans，签发时记录本机非回环 IP 清单），try_reuse_material 复用前经 sans_cover_current_ips 校验当前网卡枚举仍被覆盖（纯函数 ips_covered：非回环 IP 须全部覆盖、枚举失败空列表不误杀、多余旧 IP 无害），文件缺失/不覆盖即重签落盘新记录；i18n 复用 certs_reuse_rejected 错误键新增 cert_sans_missing/cert_sans_stale detail 值。配套环境修复（v0.52.0 权限收紧引入的回归）：foims.service 模板与本机部署的 ReadWritePaths 补 /etc/ssl/foims-certs——ProtectSystem=strict 下 IP 变更触发重签时写证书报 Read-only file system，证书永不更新 agent 全部握手失败。验证：cargo fmt、workspace clippy --release -D warnings、foims-snmp 88 + foims-agent-service 88 单测（新增磁盘 tmpfs 过滤、SAN 覆盖纯函数与 SAN 记录缺失重签用例）、foims-agent 仓 filesystem 7 单测均通过；pak.sh 部署（v0.33.9）后本机双源实测：SAN 自愈实锤——重启日志 cert_sans_missing 触发重签、agent_cert_sans 落盘全部非回环 IP；磁盘列表两侧 4 行完全对齐（/、/media/oi-io/data、/boot/efi、/tmp，total/used 逐字节相等，tmpfs 噪音清零）；speed_mbps 未知口 null 化（前端显示 "-"）；CPU 使用率 SNMP 10.70/12.19% vs agent 12.62/13.33%（跨轮），与 /proc/stat 真实量级吻合，修复前 SNMP 虚高 37-99% 问题消除；首轮 99.99% 瞬态确认为新旧口径 total 跨代差值的预期一次性现象，次轮起正常；live 秒级链路 CPU 走 hrProcessorLoad（每核 1 分钟均值）不涉 ssCpuRaw，无需改动。y 段 +1，Cargo.toml 0.33.8→0.33.9、foims-snmp 0.1.9、foims-agent-service 0.1.29 联动；前端无改动不联动；agent 侧 filesystem 修改见独立仓 v0.5.5

v0.56.0
2026110221300001
系统-数据管理 Agent 服务配置卡片优化清理（agent 已与主程序解耦，功能变更 y 段 +1）：1) 移除「上报间隔」「采集间隔」配置项——agent 采集/上报节奏由 agent 独立维护，服务端不再可配：AgentConfig 删 report_interval_secs/collect_interval_secs 字段（serde 缺省解析，旧配置文件遗留键自动忽略、保存回写自愈清除），系统配置保存校验同步删除；组包 agent.toml 固定 collect_interval_secs=1（每秒采集）、report_interval_secs=10（批量上报，agent 侧 clamp [1,60]/[10,3600] 兜底且取值即生效值）；上报响应控制面 report_interval 固定 10（ingest.rs REPORT_INTERVAL_SECS 常量，取代原「配置值.max(10)」动态来源），上报频控 min_gap=间隔/2=5s 基准不变；agent 离线判定与上报间隔解耦，tasks.rs 新增固定基准 AGENT_OFFLINE_BASE_INTERVAL_SECS=60（等价原生产 report=60×倍数，容忍丢批不误判），offline_factor 仍可配，AgentOfflineTaskExecutor::new 注册与 system_agent_offline 任务默认配置同源常量；ReportContext::report_interval_secs() 删除；api.rs 组包 clamp 常量删除。2) 移除「Agent 版本」展示——agent 独立仓与主程序版本各自演进，卡片内展示服务端版本号已无意义：AgentServiceCard 删 agent_dist_version 字段与仅为其服务的 getSystemInfo 查询（顺带修正下载按钮 from-group 拼写与嵌套 form-row 结构）。3) i18n 清理：zh/en 删 agent_service.report_interval、agent_service.collect_interval、system.agent_dist_version 三键。4) config.toml.example 同步删 report_interval_secs 并更新 offline_factor 注释。验证：cargo fmt、clippy --release --workspace -D warnings、foims-agent-service 88 单测、vue-tsc、vite build 全部通过；pak.sh 部署后配置卡片仅剩监听地址/端口/上报地址模式/令牌/分发项，agent 上报链路（频控 5s、下发 10s、离线 60×3）实测正常。y 段 +1，Cargo.toml 0.33.9→0.33.10、foims-common 0.3.20、foims-agent-service 0.1.30 联动；前端 package.json 0.1.43→0.1.44；agent 独立仓无代码变更不联动

v0.56.1
2026110123022601
调整系统页二级页签顺序（纯 UI 顺序变更）：系统设置（system-config）移至首位并成为默认页签，系统信息（system-info）移至末位；SystemPage.vue TABS 清单与模板 v-show 区块顺序同步调整，页签 id 未变、localStorage 记忆值与深链 query 均仍有效。验证：npm run typecheck 通过；仅 dev_version z+1，frontend/package.json 0.1.44→0.1.45，Cargo.toml 不联动

v0.57.0
2026110200124101
移除系统信息页签「运行时长」展示（冗余字段清理，功能变更 y 段 +1）：该字段与「系统配置-服务管理」FOIMS 行运行时长同源同值（同一 START_TIME、同一 now−start 公式），且其唯一可见场景即服务运行中（页面渲染依赖登录态与后端实时 API，服务未运行时整个页签无法加载数据），信息量为零；接口瞬时失败时前端回退 formatUptime(0) 显示"0秒"误导，服务管理侧则对不可用有诚实的"不可用"占位。拆除完整链路：SystemInfo 结构体删 uptime_seconds 字段与 get_system_info 内 now−START_TIME 计算（config.rs），start_time()/START_TIME 保留（services.rs 服务管理口径仍在用）；SystemInfoTab.vue 删运行时长 dl 行、uptimeText computed 与 formatUptime 导入；i18n zh/en 删 system.uptime 键（uptime_days/hours/minutes/seconds 为 formatUptime 共用、ServicesCard 仍在用，保留）；gen-ts-types 再生成 SystemInfo.ts。验证：cargo fmt、cargo clippy --release -D warnings、gen-ts-types、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.10→0.33.11、frontend/package.json 0.1.45→0.1.46 联动

v0.58.0
2026110200201201
快照型时间字段前端动态推进（功能优化 y 段 +1）：系统时间/运行时长此前为取数瞬间静态快照，页面停留期间数值冻结。新增共享秒级时钟 composable useNowTick（模块级单例 interval + 引用计数，首订阅启动、末卸载停止，取代每组件自挂 interval）；服务管理运行时长以最近一次成功取数时刻（useQuery dataUpdatedAt）为基准、每行 uptime_seconds + 流逝秒数逐秒推进（取数成功自动重置基准，用户点刷新即校准）；系统信息系统时间以服务端 timestamp 基准时刻 + 本地流逝毫秒推算服务端当前时刻（两端偏移取数瞬间一次折算不重复累积），后端未携带基准时回退本机时钟同样逐秒推进；AgentDetailModal 原组件级 nowTick/interval 收敛至 useNowTick（同功能去重，行为不变）。验证：npm run typecheck/build、biome、oxlint 均通过；仅前端修改，y 段 +1，frontend/package.json 0.1.46→0.1.47，Cargo.toml 不联动

v0.58.1
2026110209140101
新增内部文档 docs/监控采集与通知模块架构.md：梳理主机监控、SNMP/Agent/IPMI 信息采集、日志-通知、通知推送六模块的业务逻辑、数据流 ASCII 图、关键文件清单、数据表与三源同构性对照表，并汇总 11 条后续演进关注点（收件人角色口径漂移、Trap 无持久化无外发、IP 变更 LIKE 去重脆弱、host_metrics_history 无分区等）。纯静态分析文档，无代码改动，行号基于撰写时 HEAD 注明会漂移。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.59.0
2026110209520101
Agent 上报形态改为逐帧实时 + 主机监控版本语义修正（功能变更 y 段 +1，主仓与 agent 独立仓 v0.7.0 配套）：1) 逐帧实时上报（定案「逐帧直发+断网缓冲」）：采集与上报同拍（collect_interval_secs，组包固定 1s），常态单帧直发 POST /agent/v1/report 逐帧入库，快照与历史与服务端同步到秒级；积压（断网缓冲/采集波动）自动多帧组批，AgentReportBatch 降级为断网补传载体（120 帧/8MiB 与对半拆分重试口径不变）；整链移除 /agent/v1/realtime 旁路通道（服务端 ingest::realtime、report_server 路径放行、REALTIME_PATH 常量，agent 端 RealtimeChannel 与第二条 QUIC 连接，每机两连接收敛为一条），AgentLiveRegistry 改由 ingest 入库路径唯一喂养；服务端频控改 MIN_REPORT_GAP_SECS=0.5s 独立闸门（原 10s 间隔的一半 5s 会误杀逐帧节拍），下发 response.report_interval=1 仅留旧协议兼容（agent 新版不消费，退避基准改采集节拍、删除 ±10% 抖动与 rand 依赖），组包 agent.toml 不再写 report_interval_secs（旧键反序列化忽略，offline 基准 60s 不随上报间隔联动仍独立）；2) 版本语义修正（定案「UI 文案+协议版本语义」）：agents.col_version/agents.label_version zh「Agent 版本」→「Client 版本」、en →「Client Version」（数据字段 agent_version 与协议不动）；ReportResponse.latest_version 废止服务端版本占位、恒空串（旧版 agent 反序列化要求字段存在故保留），ReportContext.server_version 字段与 main.rs env! 传参删除；配置包 deb/rpm 版本戳参数改名 conf_version 并注明「配置包版本=签发端演进号，非 client 本体版本」；foims-common 与 foims-protocol 受控副本注释同步。注意事项：host_metrics_history 存储量级不变——批量补收期间本就逐帧入库（每批遍历全部帧），恒为每 host 约 86,400 行/天；本次降的是入库时延（批量滞后 ≤10s → 秒级直达）与连接数（每机 QUIC 双连接 → 单连接），滚动清理按规模收紧 retention_days 的既有建议照旧有效。验证：cargo fmt、workspace clippy --release -D warnings、foims-agent-service 88 + foims-common 154 单测、npm run typecheck/build 均通过；agent 独立仓 v0.7.0（fmt、clippy --all-targets -D warnings、test 11 项全绿）。y 段 +1，Cargo.toml 0.33.11→0.33.12、frontend/package.json 0.1.47→0.1.48；agent 独立仓 v0.6.0→0.7.0

v0.59.1
2026110210465501
主机监控温度展示文案「最高温度」全面改为「温度」（仅前端，z 段 +1）：列表温度列实际取值已是实时快照优先（liveRow.temperature_c，缺实时回退最近上报 max_temp），「最高温度」命名与展示语义不符。i18n zh/en 四处同步——agents.col_temp（列表列头）、agents.alert_temp（阈值配置标签，去「最高」）、log.host_alert.body_temp/resolved_temp（告警推送文案）；AgentsPage formatTemp 注释同步（注明实时优先回退口径）。数据列 max_temp 与后端聚合函数不动（存储层语义确为帧内传感器最大值，仅展示层更名）。验证：npm run typecheck/build、biome、oxlint 均通过；仅 dev_version z+1，frontend/package.json 0.1.48→0.1.49，Cargo.toml 不联动

v0.60.0
2026110211525801
通知-推送域拆分：站内通知与外发渠道自四个 crate 收敛为独立 foims-notify（模块级拆分，功能变更 y 段 +1）。新建 crates/foims-notify（0.1.0）三层边界——原语层 in_site（create_notification 返回新行 ID 供 episode 就地刷新 / encode_notification_content / active_admin_ids 管理员口径 admin+secadmin）；渠道层 smtp（通用发信、SmtpConfig 读写、收件人订阅解析，send_notification_email 收敛为 pub(crate)）与 webhook（通用/钉钉 HMAC-SHA256 加签/企微目标解析与逐目标尽力推送）；门面层 dispatch::push（邮件按收件人订阅过滤、结果上抛调用方记日志，webhook 内部留痕；站内通知不进门面，保留 episode 按住 ID 刷新与 trap 逐管理员写行语义）；NotifyKind/NotifyScope 订阅类型随迁。业务文案留生产方：ip_change/device_swap 文案与 resolve_workstation_name 迁 foims-resource 新模块 workstation_notify（0.1.21，ip.rs 两处调用改 crate 路径，保留 log.ip_change.* 日志键）；unknown_device 文案迁 foims-snmp events/mod.rs（0.1.10，内联 admin_ids 查询换 active_admin_ids 原语，保留 log.snmp.unknown_device_email_failed）；host_alert 文案与 host_alert_metric_label 迁 foims-agent-service alert_episode.rs（0.1.31，trap.rs 改 foims_notify 原语，保留 log.agent.alert_email_send_failed）。foims-auth 删 smtp.rs/webhook.rs 瘦身（0.1.12，lettre/hmac/reqwest 依赖移除，登录验证码/两步验证/密码重置/SSO 邮件开关 5 处改 foims_notify::smtp）；foims-snmp 保留对 foims-auth 依赖（events/api.rs 鉴权提取器 AuthUser 用途，前期调研仅覆盖通知渠道存在遗漏，lib.rs 依赖方向文档同步修正）。主 crate system/config.rs 通知配置读写全部导入切 foims_notify（SMTP 收件人/Webhook 目标/测试连通性）。日志键、i18n key、DB 结构、API 契约全部不变；MailRecipient/NotifyScope/WebhookChannel 三个 ts-rs 导出经 gen-ts-types 再生成零漂移。验证：cargo fmt、workspace clippy --release -D warnings、五相关 crate 306 单测（notify 15/auth 76/snmp 77/resource 50/agent-service 88）、gen-ts-types 零漂移、vue-tsc、pak.sh 全量部署通过。y 段 +1，Cargo.toml 0.33.12→0.33.13，foims-notify 0.1.0（新增）、foims-auth 0.1.11→0.1.12、foims-snmp 0.1.9→0.1.10、foims-resource 0.1.20→0.1.21、foims-agent-service 0.1.30→0.1.31 联动；前端无改动不联动

v0.61.0
2026110215230601
组织管理页两栏布局重构（仅前端，功能优化 y 段 +1）：页面改为左右两栏——左栏保留原组织树（展开/折叠/搜索过滤 + 节点 CRUD + 模板管理入口），右栏新增 OrgDetailPanel 详情面板展示选中组织的详情；点击树节点行即选中（选中行高亮，OrgTreeNode 注入上下文新增 selectedId/onSelect），树节点行内「人员管理/房间列表」按钮改为选中该节点并直接切换右栏对应视图，人员与房间两个视图经右栏分段按钮切换、同时只显示一个。原 EmployeeModal/OrgRoomsModal 两个弹窗拆除，逻辑迁移为内联组件 OrgEmployeeList（人员增删改，编辑表单保留小号弹窗；切换组织节点自动丢弃残留编辑/确认状态）与 OrgRoomList（房间只读，展示直属组织与工位/机柜计数）；选中态按节点 id 存储、经树数据查找派生节点对象（重命名/删除自动跟随，删除后右栏回落占位提示）。organization.css 新增两栏布局/详情面板/分段页签/列表行样式，删除废弃弹窗样式（employee-modal-org/employee-table-container/org-room-table-container/modal-toolbar/employee-actions-cell），树节点 cursor 改 pointer 并补 selected 高亮，≤768px 两栏纵向堆叠；i18n zh/en 新增 organization.detail_title/detail_empty/tab_employees/tab_rooms/stat_workstations/stat_cabinets 六键。验证：npm run typecheck/build、biome（0 警告）、oxlint（346 文件 0 警告）均通过。y 段 +1，frontend/package.json 0.1.49→0.1.50，Cargo.toml 不联动

v0.61.1
2026110215535301
组织管理页两栏等宽 + 右栏表格化展示（v0.61.0 布局细化，仅前端，z 段 +1）：org-page-layout 由 flex（右栏固定 380px）改为 grid 两栏等分（repeat(2, minmax(0,1fr))，≤768px 单列堆叠）；右栏人员/房间由自定义列表行改回全局 data-table 表格口径——OrgEmployeeList 恢复姓名/性别/电话/邮箱/入职日期/操作六列（错误行 table-error-cell、空行 empty-row、操作列 org-detail-actions-cell 图标组），OrgRoomList 恢复序号/房间名称/类型/所属组织/工位数量/机柜数量六列；organization.css 删除 org-detail-row* 列表行样式系列，org-detail-list-body 改表格滚动容器，新增 org-detail-actions-cell；i18n zh/en 删不再引用的 organization.stat_workstations/stat_cabinets 两键。验证：npm run typecheck/build、biome（0 警告）、oxlint（346 文件 0 警告）均通过；仅 dev_version z+1，frontend/package.json 0.1.50→0.1.51，Cargo.toml 不联动

v0.61.2
2026110215391801
组织管理页入口收敛与人员表新增入口前移（v0.61.x 交互细化，仅前端，z 段 +1）：组织树节点行内删除「人员管理/房间列表」两个悬停按钮（右栏详情面板常驻展示，入口冗余），行内操作仅保留新增下级/编辑/删除，OrganizationPage onAction 同步移除 employees/rooms 分支；人员/房间视图切换状态由页面持有改为 OrgDetailPanel 内聚（tab ref 内部化，删除 tab prop 与 switch 事件）；人员表格末列表头由「操作」文案改为「新增员工」按钮（对齐 UsersTab 管理口径：th 内嵌 btn btn-primary btn-sm，行内保留编辑/删除），删除表格上方独立新增工具条。清理：organization.css 删 org-detail-list-toolbar 与 icon-btn.btn-employees 样式，i18n zh/en 删 organization.manage_employees/view_rooms 两键。验证：npm run typecheck/build、biome（0 警告）、oxlint（346 文件 0 警告）均通过；仅 dev_version z+1，frontend/package.json 0.1.51→0.1.52，Cargo.toml 不联动

v0.61.3
2026110215463801
组织管理页渲染反馈三处微调（v0.61.x 视觉细化，仅前端，z 段 +1）：两栏比例由等宽改 4:6（grid-template-columns minmax(0,4fr)/minmax(0,6fr)，左树 4 右详情 6）；「新增节点」按钮文案改「新增根节点」（organization.add_node zh/en 同步，OrgNodeModal add-root 模式弹窗标题随键值一并生效）；详情面板头部备注由名称行下第二行改为与名称/类型徽章同行展示（org-detail-header-desc 移入 org-detail-header-name 行内，flex 占剩余宽度、省略号截断，title 保留全文；header-name 去 flex-wrap）。验证：npm run typecheck/build、biome（0 警告）、oxlint（346 文件 0 警告）均通过；仅 dev_version z+1，frontend/package.json 0.1.52→0.1.53，Cargo.toml 不联动

v0.61.4
2026110216000201
组织管理页默认选中首个组织（v0.61.x 体验增强，仅前端，z 段 +1）：页面监听树数据（OrganizationPage watch treeData），选中态为空且存在根节点时自动选中首个根节点，右栏详情面板加载后即有内容、免空占位；已有选中态（含删除后失效 id）不劫持、搜索过滤变化不静默改选。验证：npm run typecheck/build、biome（0 警告）、oxlint（346 文件 0 警告）均通过；仅 dev_version z+1，frontend/package.json 0.1.53→0.1.54，Cargo.toml 不联动

v0.62.0
2026110216160001
服务管理全链路移除自伤风险操作（功能变更 y 段 +1）：foims 与 nginx 任一停止都会使 Web 管理界面不可达且无法经程序自身拉起，暴露启动/停止/禁用自启只会有自伤风险，全链路收敛为仅重启/重载/启用自启——foims-services 删除 start/stop/disable 方法与 ServiceOp::Start/Stop/Disable 变体（ALL 收敛为 [Restart, Reload, Enable]，模块头记录设计依据：restart 由 systemd Restart=always 兜底不会永久停机，启停与自启开关由运维在服务器上执行 systemctl），parse 对 start/stop/disable 一律 None 并补断言用例；主 crate service_operation 分发简化（Stop 分支删除，restart 延迟执行路径仅剩 nginx，foims restart 仍走自重启特例），模块头同步口径；前端 ServicesCard 删除启动/停止/禁用自启按钮（会话内先行的「启停/自启合并为单按钮」方案一并废弃），仅保留重启/重载/启用自启三按钮，启用自启在 item.enabled 时置灰不可点，ConfirmModal 仅剩 restart 确认（danger 标记随 stop 删除），ServiceOp 类型收敛为 restart|reload|enable；i18n zh/en 删 services.op_start/op_stop/op_disable/confirm_stop/confirm_stop_*/stop_done_foims/stop_sent_nginx 八键，help.card.services 文案改为「可执行重启、重载与启用自启，启停与自启开关由运维执行 systemctl」；api/system.ts runServiceOp 注释同步。验证：cargo fmt、cargo clippy -p foims-services -p foims --release --all-targets 0 警告、foims-services 12 单测（含 start/stop/disable 拒绝断言）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.13→0.33.14、foims-services 0.1.0→0.2.0、frontend/package.json 0.1.54→0.1.55 联动

v0.63.0
2026110217050001
证书管理引入用途字段并按用途执行操作（功能变更 y 段 +1）：证书不再仅用于 nginx（还用于 foims-agent mTLS 及后续新增用途），生成/导入时必须声明用途——foims-x509-management 新增 CertPurpose 枚举（Nginx/Agent，serde 小写、Default=Nginx、ts_rs 导出），用途随文件名前缀持久化（生成/导入前缀由 create_/import_ 改为 nginx_/agent_，listing::purpose_from_stem 按「系统物料精确匹配 agent_cert/agent_client_cert → 用途前缀 → 历史/未知前缀按 nginx 兜底」派生，历史证书无需迁移）；GenerateCertRequest 新增 purpose 字段（serde default，历史请求体兼容），EKU 按用途签发（nginx→ServerAuth、agent→ClientAuth，与 agent 系统物料同构），import_certificate 新增 purpose 参数（multipart purpose 字段，缺省 nginx、非法值 400）；操作按用途收敛：apply_certificate_to_nginx 前置守卫拒绝非 nginx 用途（agent 系统物料一并拒绝），delete_certificate 拒绝删除 agent 系统物料（误删会导致 agent mTLS 永久失效，此前列表可直接删除属隐患），生成 handler 的 public_url 主机名 SAN 注入仅对 nginx 用途执行，操作日志 details 记录 purpose；主 crate certificate.rs 模块头同步用途口径。前端 CertGenerateModal/CertImportModal 新增用途下拉（默认 nginx），CertificateCard 清单新增「用途」列（系统物料单独标注）、应用按钮仅 nginx 用途显示、系统物料隐藏删除按钮；gen-ts-types 再生成（GenerateCertRequest/CertFileInfo 变更、CertPurpose 新增）；i18n zh/en 增 cert.col_purpose/purpose/purpose_nginx/purpose_agent/purpose_system 与 server.certificate.purpose_invalid/apply_not_applicable/delete_system_managed。验证：cargo fmt、cargo clippy -p foims-x509-management -p foims --release --all-targets 0 警告、foims-x509-management 53 单测（新增用途解析/派生/EKU 随用途/守卫拒绝用例）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.14→0.33.15、foims-x509-management 0.2.4→0.3.0、frontend/package.json 0.1.55→0.1.56 联动

v0.64.0
2026110216564101
Webhook 目标编辑由表格直填改为模态框（交互功能优化 y 段 +1，仅前端）：新建 WebhookTargetModal.vue（名称可选/渠道类型/URL 必填原生校验/钉钉加签密钥仅钉钉渠道展示且留空保留已存密钥/接收内容三勾选，url_hint 提示移入弹窗，确认 emit 表单结果仅回写页面草稿、统一落库仍由卡片「保存」承担，草稿类型 WebhookTargetDraft/WebhookTargetFormResult 由弹窗 export 供列表侧复用）；NotificationTab.vue Webhook 表格由六列行内编辑收敛为四列纯展示（名称无值"—"占位/类型渠道文案/接收内容 scopeText 拼接无勾选"—"占位/操作），操作列新增「编辑」按钮打开弹窗，「添加目标」由直接 push 空行改为弹窗确认后写入完整草稿，未保存目标禁测与删除逻辑零改动；system.css webhook-table 列宽收敛为 20/16/42/22 四列并删除 .cell-input 行内控件类，.webhook-scope 注释同步弹窗归属；i18n zh/en 增 webhook.edit_target。验证：npm run typecheck/build、biome（0 警告）、oxlint（348 文件 0 警告）均通过。y 段 +1，frontend/package.json 0.1.56→0.1.57 联动，Cargo.toml 不联动

v0.65.0
2026110223000001
运行日志改为「文件读取 + SSE 通知刷新」（体验重构，y 段 +1）：原纯 SSE 推日志内容存在两个体验缺陷——建连之前的启动日志看不到、页面刷新丢失本轮已看日志。新架构以本轮日志文件为权威源：setup_logging 登记 lang→文件路径注册表（RUN_LOG_FILES OnceLock，文件名含启动时间即「本轮」标识），新增 GET /api/logs/run?lang=xx（admin/auditor，/api/logs/** 矩阵天然覆盖）读取本轮文件尾部——上限 256KB、seek 到 len-tail 起读并丢弃首个不完整行（行对齐防 UTF-8 截断，from_utf8_lossy 兜底），文件未登记（该语言降级控制台）或读失败分别映射为空列表与 400 错误（server.logs.run_retrieved 键）；SSE /api/logs/live 降级为轻量通知流——LiveLogLayer 捕获事件后仅向 broadcast 通道发送 ()「有新日志」信号（FieldCollector/消息序列化全删，事件无需语言过滤故移除 lang 查询参数），BroadcastStream 逐项（含 Lagged 慢消费者）统一折叠为空 data 的 named event "notify"，日志内容完全由前端拉取 /api/logs/run 获得。前端 useLiveLogs 重写：页签激活/界面语言切换时先拉一次文件尾部（启动日志与刷新前历史始终可见）再建 EventSource 监听 notify，收到通知防抖 300ms 整体替换显示（启动日志成批到达只触发一次拉取），暂停=冻结画面（通知忽略、恢复立即补拉），清空仅清显示（下次通知重新加载），拉取失败保留旧内容静默处理（断连由 connected 红绿点指示）；LogsPage 渲染改为整行文本+正则提取级别着色（/\s(ERROR|WARN|INFO|DEBUG|TRACE)\s/，未识别回落 info），删除 skipped 提示与 ts/level/target 分列渲染及对应 CSS；i18n zh/en 更新 live_empty/live_paused_hint 文案、删 live_skipped、server.logs 增 run_retrieved；gen-ts-types 后删除孤儿生成物 LiveLogEvent.ts（载荷类型不再需要）。验证：cargo fmt、cargo clippy --release -- -D warnings、gen-ts-types、npm run typecheck/build、biome（0 警告）、oxlint（347 文件 0 警告）均通过。y 段 +1，Cargo.toml 0.33.15→0.33.16、frontend/package.json 0.1.57→0.1.58 联动

v0.65.1
2026110223100001
修复 protocol_copy_sync 测试使 workspace clippy --all-targets -D warnings 无法通过（普通修复，z 段 +1）：v0.54.2 为该测试引入的跳过分支提示语句 eprintln!（CI 环境主仓未检出 foims-agent 时的可见提示）触发 workspace 级 clippy::print_stderr deny lint，导致 --all-targets 口径全量编译失败（默认口径不带 --all-targets 故未暴露）。修复按该文件既有「测试代码例外」口径扩展文件头 cfg_attr allow 清单（unwrap_used/expect_used 基础上增补 print_stderr，仅作用于本测试文件，跳过提示行为不变）。验证：cargo clippy --release --workspace --all-targets -- -D warnings 全量通过、cargo test -p foims-common --test protocol_copy_sync 通过（本地 clone 存在走比对分支）。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.65.2
2026110219501301
修复 Agent QUIC mTLS 报告服务启动即 panic「Could not automatically determine the process-level CryptoProvider」（普通修复，z 段 +1）：根因是依赖图同时启用 rustls 的 ring 与 aws-lc-rs 两个提供者特性——workspace 声明 reqwest 0.13.5 的 rustls feature（该版本无 ring 对应项，硬绑 __rustls-aws-lc-rs），其弱依赖 quinn?/rustls-aws-lc-rs 在 foims-agent-service 已激活 quinn 的前提下把 aws-lc-rs 注入共享 quinn-proto/rustls/rustls-webpki，与 workspace rustls/quinn/sqlx/ldap3 各处的 ring 特性并存，report_server.rs 的 rustls::ServerConfig::builder() 自动判定时即 panic（后台任务内，主服务照常起但不监听 9100/UDP）。修复双管齐下：1) workspace reqwest features 由 rustls 改为 rustls-no-provider（reqwest 文档推荐的显式提供者用法，不再注入 aws-lc-rs，cargo tree 确认 aws-lc-rs/aws-lc-sys 整体移出依赖树、rustls 仅剩 ring）；2) main.rs 日志初始化后显式 rustls::crypto::ring::default_provider().install_default()，进程内全部 TLS 消费方（QUIC mTLS/sqlx/LDAP/reqwest）统一走 ring，防御未来依赖变更再度引入双提供者（重复安装仅 warn 不阻断）。主 crate [dependencies] 增补 rustls = { workspace = true }（main.rs 直接调用其 API 的显式声明）。验证：cargo tree -i aws-lc-rs 无匹配（已剪枝）、cargo fmt、cargo clippy --release --workspace --all-targets -- -D warnings 全量通过。仅 dev_version z+1，Cargo.toml 版本号/package.json 不联动

v0.65.3
2026110220253001
修复 system_password_expiry_sync 定时任务持续报错「column "status" does not exist」（普通修复，z 段 +1）：password_policy.rs 的 disable_user 与 disable_expired 两处 UPDATE users SQL 条件列误写为 status = TRUE（users 表实际只有 enabled 布尔列，无 status 列，应系 enabled/status 命名迁移遗漏），任务每次执行即触发数据库错误并整体失败。修复两处条件改为 enabled = TRUE（SET 侧 enabled = FALSE 本就正确，仅 WHERE 条件列名错），disable_expired 批量扫描随之恢复「到期自动禁用账户并吊销令牌」能力；全库检索确认其余 status 引用均属 interface_ips/monitored_hosts 等合法列，users 表无其他误引用。验证：cargo fmt、cargo clippy --release -p foims-auth 0 警告。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.66.0
2026110220441401
修复「运行日志页签不自动刷新」并重设计该页签界面（功能 bug 修复 + 小功能，y 段 +1）：后端根因是 SSE notify 事件载荷为空——axum EventDataWriter 对空字符串不写 data 字段，产生的 `event: notify` 帧行因 data 缓冲为空被浏览器 EventSource 按 SSE 规范整体丢弃不派发，前端 notify 监听永不触发，live.rs notify_event 改为 data("1") 非空载荷并注释规范依据。前端 LogsPage.vue 运行日志页签重设计：tracing fmt 行按正则解析为时间/级别/目标/消息四段结构化渲染（灰色时刻列截断到毫秒、彩色级别徽章、目标列超宽省略、消息按级别着色，不符合格式的行按原文兜底），新增级别筛选 chips（全部/ERROR/WARN/INFO/DEBUG 各带计数、TRACE 归入 DEBUG、再点已选级别回到全部、无级别行各级别下保留）、关键字子串过滤输入框（大小写不敏感作用于原文）、上翻后悬浮「回到最新」按钮（恢复底部跟随）、连接状态点已连接时呼吸闪烁（prefers-reduced-motion 降级）、空态补「新日志写入时自动刷新」提示、窗格高度改 clamp 自适应视口；跟随滚动逻辑改由 visibleLogs 计算属性驱动（新日志/筛选变化即滚底，保留停在底部才跟随、上翻不抢滚动条）。前端 i18n zh/en 新增 logs.live_empty_hint/live_levels/live_level_all/live_level_error/live_level_warn/live_level_info/live_level_debug/live_filter_placeholder/live_filter_empty/live_follow 十键。验证：cargo fmt、cargo clippy --release --workspace -D warnings、npm run typecheck/build、biome（23 文件 0 警告）、oxlint（347 文件）均通过；pak.sh 部署后浏览器实测 admin 登录进入运行日志页签——结构化行渲染正常、已连接状态与级别计数（全部 35/ERROR 7/INFO 28）正确，静置 30 秒无任何操作下计数自动 36→37、ERROR 7→8（async_snmp 超时新行自动追加），自动刷新恢复。y 段 +1，Cargo.toml 0.33.16→0.33.17、frontend/package.json 0.1.58→0.1.59 联动

v0.66.1
2026110221191401
运行日志窗格改为铺满视口、内容框内滚动（仅前端布局调整，z 段 +1）：LogsPage.vue 在运行日志页签激活时给区块挂 runtime-fill 类，#logs.runtime-fill 自带弹性列布局并锁定一屏高（height:100vh/100dvh 双声明 + min-height:0，与可视化页同一套路但不再依赖 main-content.css 的 :has(.pagination-container) 间接获得 display:flex），#runtime-tab.tab-content.active 改为 flex:1 + min-height:0 向下传递剩余高度，.live-wrap/.live-pane 以 flex:1 + min-height:0 吃满剩余空间，日志内容只在深色窗格内部滚动、整页不再滚动；其他页签（操作/登录/通知）不挂该类，保持原整页滚动与分页贴底行为。验证：npm run typecheck/build、biome、oxlint 通过，fpak.sh 部署后浏览器实测——#logs clientHeight=607=innerHeight（无页面滚动），.live-pane clientHeight=489 < scrollHeight=3087（窗格内部滚动生效），切到操作日志页签表格与分页正常（883 条 18 页）、切回运行日志铺满状态保持

v0.66.2
2026110221262701
终端定位弹窗工具栏两行布局（仅前端布局调整，z 段 +1）：LocateModal.vue 工具栏由单行（MAC/IP 切换 + 输入框 + 查询按钮挤在一行）改为两行——第一行放按钮（tab-buttons 与查询 icon-btn 同行，新增 .locate-toolbar-row 水平 flex 承载），第二行放输入框（.locate-input 由 flex:1 改 width:100% 占满整行），.locate-toolbar 改纵向 flex + 12px 间距；主机监控页与 ARP 弹窗两处入口共用该组件，同步生效。验证：npm run typecheck/build、biome（23 文件 0 警告）、oxlint（347 文件 0 警告）均通过；仅 dev_version z+1，frontend/package.json 0.1.59→0.1.60，Cargo.toml 不联动

v0.67.0
2026110223450001
主机监控三层降采样存储落地（agent/SNMP/IPMI 秒级采集 → 原始秒级/5min 桶/1h 桶分层保存，功能版本 y 段 +1）：解决秒级实时采集全量入库的容量问题——三层各司其职，原始层（granularity=0）保留 3 天供近期细看、5min 桶层保留 30 天供趋势曲线、1h 桶层保留 365 天供长期回溯，存储量较纯秒级入库降低约两个数量级。1) schema：host_metrics_history 增 granularity SMALLINT NOT NULL DEFAULT 0 + CHECK (0,5,60)，唯一索引 idx_host_metrics_history_agent_time 扩为 (agent_id, granularity, collected_at)（原始层与桶层互不冲突），foims-init agents.rs 建表与 check.rs 列/非空/索引清单同步；upgrade/0.33/upgrade_0.33.0.sql 追加第 6 节（加列+约束重建+索引重建+存量原始层一次性回填 5min 桶：jsonb_each LATERAL 展开数值键按 300s 桶聚合 avg/min/max/last/cnt 重组为 {"key":{...}} 聚合对象，ON CONFLICT DO NOTHING 幂等），1h 桶不做历史回填由定时任务从 5min 桶滚降。2) 新模块 metrics_aggregator.rs：DashMap 内存分桶（300s 对齐），ingest 同步纯内存（水位单调丢弃乱序/重放样本防双计、顶层键集指纹切换时半截桶移入 stale 原样落库不混口径不丢数据、仅收有限数值键），run_metrics_flush_loop 每 30s 落库到期桶（滞留 600s 吸收迟到样本，ON CONFLICT DO NOTHING 保证重启后重新累积的半截桶不覆盖已落库完整桶，关闭信号到达先冲刷再退出），avg 保留 4 位小数与回填脚本口径一致；纯函数单测 7 项。3) 喂料五处：ingest 帧循环构造快照后同步喂入；live_poll SNMP/IPMI worker 秒级实时喂入（SNMP 实时无 disk 读数不落键、IPMI 仅 temp）；snmp_poll/ipmi_poll poll_all 改带 Option<Arc<MetricsAggregator>> 喂料口——仅实时采集关闭时喂（实时开启时秒级样本已覆盖，且轮询快照含 disk 键与实时键集不同会触发指纹切换拆桶），注册侧按 snmp/ipmi.live.enabled 决定；ReportContext/WorkerContext/IpmiWorkerContext 增字段，两 reconcile 引入依赖束结构收拢参数数量。4) cron：新增 agent_metrics_rollup 任务（每小时 10 分，选取已完结且未滚降的小时桶——小时窗结束留足 5min 桶落库滞留余量 + NOT EXISTS 同小时 1h 桶行，逐 (agent,小时) 拉 5min 桶行内存合并 avg 按 cnt 加权/min·max 取极值/last 取末桶/cnt 累加 upsert granularity=60，单轮上限 500 小时积压顺延）；清理任务改三层保留期（retention_days 原始层默认 30→3、archive_retention_days 5min 桶默认 30、rollup_retention_days 1h 桶默认 365，clamp 1-3650，DELETE 均带 granularity 条件），snmp_events 保留期独立默认 30；系统任务播种 8→9。5) config：AgentConfig 增 archive/rollup_retention_days，history_retention_days 默认改 3，config.toml.example 同步注释。6) 曲线 API：hours 合法域 1..=168→1..=8760，分层选层 ≤72h 原始/≤720h 5min 桶/更长 1h 桶，桶层点输出 avg 主值 + *_min/*_max 极值键（原始层标量直出），HISTORY_MAX_POINTS 200→600。7) 前端：AgentDetailModal 曲线时间范围切换（24h/7d/30d/1y 胶囊按钮组，queryKey 带范围各自缓存），AgentSparkline 序列可选 band 波动带宽（min/max 包络多边形正向 max 反向 min 闭合、半透明填充跟随各指标折线配色、极值参与纵向定标，原始层无极值键不渲染多边形），agents.css 增范围按钮与 polygon 填充规则，i18n zh/en 增 chart_range_label/range_24h/range_7d/range_30d/range_1y，chart_heading 改「历史趋势」；服务端 i18n 增 task.agent_metrics_rollup_completed/failed 与 agent.metrics_flush_failed，清理完成文案改分层口径。验证：cargo fmt、cargo clippy --release --all-targets -- -D warnings、cargo test -p foims-agent-service -p foims-init（155 通过）、gen-ts-types（生成物无漂移）、npm run typecheck/build、biome（23 文件 0 警告）、oxlint（347 文件 0 警告）均通过。y 段 +1，Cargo.toml 0.33.17→0.33.18、frontend/package.json 0.1.60→0.1.61、foims-common 0.3.20→0.3.21、foims-agent-service 0.1.31→0.1.32、foims-init 0.1.19→0.1.20 联动

v0.68.0
2026110300061601
采集信息保存独立审计后的分层存储全量修复（功能优化 y 段 +1）：审计确认口径三方一致/幂等防重/喂料互斥/并发安全后，修复五项缺陷并补齐自愈闭环。1) P1 flush 失败丢桶：metrics_aggregator flush 拆 flush_cutoff，INSERT 失败的桶回推 HostBuckets.stale 下一节拍重试（stale 桶每节拍无条件取出），DB 瞬断不再永久丢桶。2) P2 重启空洞：新增 flush_all（cutoff=now 全量写出含在途半截桶），run_metrics_flush_loop 收到关闭信号后改调 flush_all——重启后同桶尾部样本被 DO NOTHING 丢弃（尾部几样本换停机窗口不留桶层空洞）。3) P2/P5 自愈闭环：agent_metrics_rollup 任务前置原始层→5min 桶补聚合（回看 26h，仅聚合 5min 层整桶缺失的桶且桶窗结束超 15min 防与在途桶竞争，聚合口径与 upgrade 回填一致，ON CONFLICT DO NOTHING 与聚合器先到者胜；窗口参数 i32 绑定（make_interval(hours=>int) 签名，初版误绑 bigint 已在首次部署后修正并经 psql 试跑验证））；1h 桶行内嵌 _src_max_id（滚降时源行最大 id），pending 选取改「无 1h 行或已有行 _src_max_id 落后于本小时 5min 行最大 id」——补聚合/迟到桶落库后同小时自动重滚（旧格式 1h 行缺键视为过期重滚一次自迁移），rollup_metrics 签名改 (id, metrics) 列表并单测 _src_max_id。4) P4 扫描优化：host_metrics_history 增 (granularity, collected_at) 复合索引 idx_host_metrics_history_granularity_time（分层清理 DELETE/滚降 pending/补聚合扫描均无 agent_id 前导列），foims-init agents.rs 建表与 check.rs 索引清单同步，upgrade/0.33 追加第 7 节（CREATE INDEX IF NOT EXISTS 幂等）。5) P6 抽样过稀：曲线 API 抽样公式 rn % ceil(n/600)=1 改 ceil(rn·600/n) 分桶取桶首——n 略超上限（如 601）时保留 ~600 点而非 301。6) P3 配置漂移：config.toml 删除旧单层时代残留 history_retention_days=30（原始层曾按 30 天保留，磁盘为分层设计 10 倍），回落新默认 3。验证：cargo fmt、cargo clippy --release --all-targets -- -D warnings、cargo test 全绿；pak.sh 部署 + 线上 CONCURRENTLY 建索引 + 重启复核。y 段 +1，Cargo.toml 0.33.18→0.33.19、foims-agent-service 0.1.32→0.1.33、foims-init 0.1.20→0.1.21 联动，前端未动

v0.69.0
2026110302545901
i18n 化收尾与通知渠道语言设置（功能优化 y 段 +1）：全量排查"应 i18n 化未 i18n 化"的通知/提示/警告后统一修复。1) 任务链消息结构化：TaskExecutor 返回值 String→AppMessage（11 个执行器：agent-service 5 个、根 crate 6 个），占位符缺参的 agent_offline_completed{count}/agent_snmp_poll_completed{ok,fail}/agent_ipmi_poll_completed{count 新增}/agent_metrics_rollup_completed{count,healed 新增}/agent_metrics_rollup_failed 补齐传参，task_logs.details 落库改 {"key","params"?} 结构（message_payload，与通知 content 对齐），last_result 列统一存执行状态（success/failed，手动执行路径与到期派发路径同口径），TaskLogsModal/ScheduledTasksTab 按 key+params 翻译（历史纯字符串经 translateServerKey 兜底），立即执行响应 result 改 {"ok"|"err":{"key","params"?}}；2) SNMP/IPMI 错误 key 化（36 对语言包键）：SnmpError::Message/IpmiErrorExt::Message 携带 AppMessage，parse_auth/priv_protocol、build_auth、format_snmp_error、format_ipmi_error 及 collect 9 文件错误构造点全改 server.snmp.{auth,error}.* / server.ipmi.error.*，handlers 入口 error 参数传 log_string() 诊断串；3) 导入校验 key 化（15 对键）：data-management validate_value 返回 Err(String)→Err(AppMessage)，rows.rs 9 类值校验与 mod.rs 8 处上下文错误（枚举白名单/凭据列宽/interface_ips IP/工位机位互斥/房间不一致/levels JSON/type_path 模板解析/直属子路径）改专属键并携带 table/row/column/value 上下文参数（修复 zh 文案丢失上下文参数的缺陷），删除废弃的 server.import_export.field_invalid 与 server.data-management.field_invalid；4) 触发器稳定化：check_position_overlap 重叠 RAISE 加 USING ERRCODE='P0401'，cabinets.rs/position.rs 三处兜底匹配由「P0001+中文消息 contains」改为按错误码匹配，upgrade/0.33 追加第 8 节（CREATE OR REPLACE 幂等）；5) 通知渠道语言设置（新功能点）：foims-notify 新增 NotifyLang{Zh,En}（serde 小写、默认 Zh）与 LocalizedText{zh,en}，MailRecipient/WebhookTarget 增 language 字段（存量 JSON 缺字段自动回落中文，无 schema 变更），push 门面改收 LocalizedText，邮件按收件人语言分组发送（单组失败留痕续发另一组）、Webhook 逐目标按目标语言取文案，连接测试消息同口径，四个生产方（workstation_notify/device/notify/snmp 未知设备/主机告警 episode）双语化，前端通知配置页收件人行内语言下拉 + Webhook 目标弹窗语言下拉，TS 类型经 gen-ts-types.sh 重新生成（未手改）；6) 前端收尾：ArpModal/SnmpEventsModal/UnifiedDevicePortsModal 的 VLAN ID 专业名词硬编码（不走 t()），LoginPage formatErrorMessage 移除 4 个中文子串匹配的失效重映射（client.ts 已按 key+params 统一翻译），pagedFetch.ts what 参数注释与行为对齐，删除全仓零引用孤儿键 11 个（services op_success/op_deferred/unknown_service/unknown_op、logs invalid_user_id/invalid_resource_id、certificate purpose_invalid、webhook.validation id_duplicated/url_scheme、task type_unsupported/mac_sync_invalid_config）；7) ldap filter_placeholder 文案 {username} 字面量改 {'{'}username{'}'} 转义修复插值吞字。范围外评估保留：auth 邮件（验证码/密码重置/两步验证，收件人为操作者本人无卡片语言来源）暂维持中文；agent 内部 API 中文 error（消费方为 agent 守护进程仅记日志）；Internal 变体携带中文诊断参数（仅进服务端日志，符合服务端日志中文惯例）。验证：cargo fmt、cargo clippy --workspace --release -- -D warnings、cargo test（snmp/ipmi 77 项、agent-service 98 项、notify 19 项、resource 50 项）、npm run typecheck、npm run build、biome/oxlint、语言包 zh/en 键集对齐（各 2906）全绿。y 段 +1，Cargo.toml 0.33.19→0.33.20、foims-agent-service 0.1.33→0.1.34、foims-data-management 0.2.10→0.2.11、foims-init 0.1.21→0.1.22、foims-ipmi 0.1.0→0.1.1、foims-notify 0.1.0→0.1.1、foims-resource 0.1.21→0.1.22、foims-scheduler 0.1.3→0.1.4、foims-snmp 0.1.10→0.1.11、frontend/package.json 0.1.61→0.1.62 联动

v0.70.0
2026110312194301
日志清理功能完善（功能优化 y 段 +1）：1) 清理前预览：新增 POST /api/system/logs/clear/preview（preview_logs_clear，与清理共用 parse_clear_request 校验与 LOG_TARGETS 白名单，仅统计不删除，响应 {items:[{log_type,count}],total} 仅含本次清理涉及目标，动态 json! 构造前端手写 LogClearPreview 类型，沿 LogsStats 先例不生成 ts-rs 类型），前端 LogsManagementCard 点击清理先调预览，确认弹窗展示将删除的具体条数（clear_all_confirm_count/clear_days_confirm_count 新文案，预览接口失败时降级既有无数量文案，清理主流程不因统计失败受阻）；2) 清理动作审计留痕：data_clear_logs handler 增 RequestMeta 提取器，删除完成后 log_op_best_effort 写 operation_logs（action=clear、resource_type=log、details={log_type,days,deleted}）并旁路外发 syslog——清理对象是审计日志本身，写入时点必须在删除之后，否则该记录会被本次清理一并删除；前端 i18n 补 logs.operation_types.clear / logs.resource_types.log（zh/en，沿 getOperationTypeText/getResourceTypeText 翻译机制）；3) 校验口径统一：手动清理后端 days 由「仅拒负数」改为 0..=3650 拒绝（server.logs.days_invalid 文案同步改为区间口径，与定时任务 DAYS_CONFIG_RANGE 1..=3650 共用上界，手动侧额外允许 0=删除全部），前端钳制 36500→3650、input max 365→3650；确认后提交改用 pendingClearDays 暂存（requestClearLogs 解析钳制一次、doClearLogs 直接使用），消除二次解析 NaN 回落 0 导致误删全部的隐患；并修复既有缺陷：clearDays 绑定 type="number" 输入，v-model 输入后自动转 number，原 (clearDays.value||"").trim() 对 number 调 trim 抛 TypeError 导致点击清理即报错（用户输入任意天数后必现），改为 clearDays 类型 string|number、parseClearDays 统一 String() 归一后解析；4) 后端去重重构：clear_logs_core 原三表 × days 两分支共 6 段重复 DELETE SQL 收敛为 LOG_TARGETS 白名单常量 + clear_table/push_retention_clause（sqlx 0.9 QueryBuilder，表名编译期白名单直推、days 参数化绑定），单类型与 all 同一事务循环；单类型清理由无事务改事务执行保证原子性；clear_logs 返回改 (deleted, Response) 元组供审计详情复用删除行数；5) stats 补齐：get_logs_stats 增 notifications earliest 查询与载荷字段，前端通知统计卡展示最早时间（与操作/登录日志卡同构）；6) 新增单测 6 项（resolve_log_targets all 展开/单类型命中/未知拒绝，parse_clear_request days 缺省拒绝/区间含零/越界拒绝）。无数据库结构变更，不涉及 foims-init 与 upgrade。验证：cargo fmt、cargo clippy --release -- -D warnings、cargo test -p foims-data-management（20 项通过）、npm run typecheck、npm run build、biome（0 警告）、oxlint（0 警告）均通过。y 段 +1，Cargo.toml 0.33.20→0.33.21、frontend/package.json 0.1.62→0.1.63、foims-data-management 0.2.11→0.2.12 联动

v0.71.0
2026110315211601
前端可达性/触屏/移动端专项修复（功能优化 y 段 +1，审计驱动）：针对 impeccable 审计（15/20）的 P1/P2 全量修复。1) 对比度达 WCAG AA（P1）：--color-primary #66a80f→#4a750a（lime 系加深档，白字压底 5.47:1、作文字白底 5.47:1、浅 lime 底 4.77:1，Open Color lime 全档无达标深值故取自定义档并注释依据）、--color-primary-hover #5c940d→#3f640a、--color-primary-light/--control-shadow 换 rgb(74 117 10/…)、--control-border-focus 对齐主色；--color-text-muted 与 --color-status-neutral-text #868e96→#626b73（白底 4.83/灰底 4.58:1）；--color-info #15aabf→#0b7285、--color-info-hover #0c8599→#085c72（cyan-9 及其加深，白字压底 5.59:1）；--color-danger #f03e3e→#c92a2a、--color-danger-hover #c92a2a→#a61e1e（red-9 及其加深，白字压底 5.46:1）；新增 --color-warning-deep #e8590c（图标级 warning 白底 3.58:1，#e67700 仅 2.99 差一线）；.btn-warning 标签改 --color-text（黄底白字/橙字均不达标，近黑字 8.28:1、悬停深黄底 5.15:1）；.icon-btn.btn-warning 用 warning-deep；LogsPage 3 处硬编码 #868e96 换 token；sidebar-header 两处硬编码 #343a40/#212529 换 --color-text-light/--color-text。2) 弹窗焦点陷阱（P2）：新增 composables/useFocusTrap.ts（挂载记录原焦点并移入弹窗——优先首个可编辑控件否则容器 tabindex=-1；Tab/Shift+Tab 循环约束容器内，display:none 面板与禁用元素跳过、焦点逸出拉回；卸载归还焦点；可聚焦元素每次 Tab 现场重查兼容动态内容），ModalShell（非 embedded 时与 Esc 栈同条件启用）+ ConfirmModal/ChangePasswordModal/LogDetailsModal 三个独立弹窗接入。3) 排序表头键盘化（P2）：usePagedList 增 sortAria（aria-sort 值映射）/onThSortKeydown（Enter/Space 等效点击）两辅助，IpPage/LogsPage/ResourcesPage 共 47 处 sortable th/span 补 tabindex=0 + :aria-sort + @keydown（ResourcesPage 线缆表 span 另补 role="button"，aria-sort 仅落 th）。4) 导航语义与移动端抽屉（P2）：MainShell 删除 ul role="menubar"/li role="none"/a role="menuitem" 伪菜单语义（无方向键漫游不匹配 menubar 模式），RouterLink 改 aria-current="page" 标注当前分区；新增移动端抽屉——汉堡按钮（fixed 左上、aria-controls/aria-expanded、桌面 CSS 隐藏）唤出离屏侧边栏（body.sidebar-open 驱动 translateX，与桌面收起态解耦），scrim 点击/选中分区/Esc 收起，≤768px 主内容 margin 归零、收起态裁剪在抽屉内中和、抽屉内隐藏桌面收起钮；模板根挂 app-shell 类供特异性对齐（body .app-shell .sidebar (0,2,1) 避免与收起态选择器构成降特异性对，biome noDescendingSpecificity 0 告警）。5) 组织树行选中真实化（P2）：OrgTreeNode 行内 icon/名称/徽章/描述收敛进 .org-node-main 真实 button（aria-pressed 标注选中，键盘 Tab 可达 Enter/Space 原生触发），行 div 不再承担点击；organization.css 补按钮 reset 与 focus-visible 环。6) 三画布触屏支持（P1）：TopologyCanvas/CabinetCanvas/WorkstationCanvas 交互事件 mouse 系→pointer 系（@mousedown/@mousemove→@pointerdown/@pointermove，window 监听 mousemove/mouseup→pointermove/pointerup），交互/拖拽状态增 pointerId 字段并过滤多指触控干扰事件，onWindowPointerUp 带指针过滤；visualization.css .visualization-svg 增 touch-action:none（画布接管手势防触摸拖动误滚页面），单指拖拽/平移触屏可用，缩放沿用工具栏。7) reduced-motion 全覆盖（P3）：visualization/login/init 三文件补 @media (prefers-reduced-motion: reduce) transition:none 定向降级（画布元素/页签/端口锚点、登录吉祥物与按钮组、向导步骤/状态/表单控件）；LoginPage 鼠标跟随监听与眨眼调度加 matchMedia 守卫（reduced 下吉祥物静态姿态）；20 处 transition:all 全部改显式属性清单（按 hover/disabled/状态类实际变化属性逐一核对，吉祥物 0.7s 姿态过渡含 left/top/gap/height/opacity）。验证：npm run typecheck、npm run build、biome（23 文件 0 错误 0 警告）、oxlint（345 文件 0 警告 0 错误）、npm run selfcheck:viz 全部通过；对比度数值经脚本逐对核算。y 段 +1，frontend/package.json 0.1.63→0.1.64 联动，Cargo.toml 不联动（仅前端）

v0.71.1
2026110315480301
徽章文字对比度集群 AA 修复（普通修复 z 段 +1，v0.71.0 审计遗留项）：1) 常规状态文字 token：--color-success-text #2b8a3e→#24702e（success-bg #d3f9d8 上 3.81→5.34、白底 4.37→6.12）、--color-warning-text #e67700→#9a5200（warning-bg #fff3bf 上 2.68→4.93、白底 2.99→5.86；Open Color green-9/yellow-9 已是最深档仍不达标，取自定义加深档并注释依据）。2) status-* 徽章组（底色为同 token 12% 自混，system.css cert/ca/svc 徽章及 cert-days 文字）：--color-status-success-text #2b8a3e→#24702e（自混底 3.79→5.16）、--color-status-info-text #1c7ed6→#1864ab（3.63→5.10）、--color-status-warning-text #e8590c→#b24000（3.18→4.84）；danger（4.51）与 neutral（4.63）现值已达标未动。全部新值经脚本核算：自混 12% 底、白底、灰底三场景均 ≥4.5:1，深色加深在全部浅色使用面严格单调改善，无深色底使用场景。验证：npm run typecheck、npm run build、biome（23 文件 0 错误 0 警告）、oxlint（345 文件 0 警告 0 错误）全部通过。z 段 +1，frontend/package.json 0.1.64→0.1.65 联动，Cargo.toml 不联动（仅前端）

v0.72.0
2026110315582301
拓扑画布双指捏合缩放（功能优化 y 段 +1，v0.71.0 审计遗留项收尾）：1) 新增 composables/usePinchZoom.ts——触控点按 pointerId 记入 Map，第二指落下且指距 ≥8px（防双指重叠误触）即进入捏合，冻结「起始指距/起始视野/起始锚点」三基准量，视野只由三者推算（nextWidth = startWidth × startDist / currentDist，套 MIN/MAX_ZOOM_WIDTH 闸门后按 ratio 围绕锚点缩放，与 zoomAt 同门径），锚点为双指中点经 clientToCanvas 换算且不随 getScreenCTM 漂移；window 级 pointermove/pointerup/pointercancel 常驻监听（onMounted 绑 / onBeforeUnmount 卸，仅捏合态消费，第二指落点压在节点上也不丢事件）；任一指抬起即退出捏合并清空状态，余指不自发演变为新交互。2) TopologyCanvas.vue 接入：onPointerDown 首句调用 pinchZoom.onPointerDown，进入捏合即终止进行中的单指交互（unbindWindowListeners/panning/interaction/tooltip）并置 userAdjusted（容器尺寸变化不再自动重新适配）；zoomScale watch 链路使捏合缩放自动上报 zoom-change。3) touch-action 分场景（修正 v0.71.0 对共享类 .visualization-svg 一刀切 none 的回归）：基类保持 none（拓扑为应用级手势），新增 .visualization-svg--scroll-x（pan-x pinch-zoom，机柜画布——viewBox 由滚动位置派生的虚拟横向滚动条带，保留横向滚动与原生捏合）与 .visualization-svg--fixed-fit（pinch-zoom，工位画布 fit-only），CabinetCanvas/WorkstationCanvas svg 挂对应修饰类。验证：npm run typecheck、npm run build、biome check frontend、oxlint、npm run selfcheck:viz 全部通过。y 段 +1，frontend/package.json 0.1.65→0.1.66 联动，Cargo.toml 不联动（仅前端）

v0.73.0
2026110316575801
前端布局评审（impeccable critique 25/36）修复批次（功能优化 y 段 +1）：1) 工具栏溢出（P0）：全局 .toolbar 加 flex-wrap、.toolbar .btn 加 white-space:nowrap（各页自定义工具栏此前均已带 wrap，全局补齐对齐），窄视口控件整项换行，不再把按钮文字压成两行。2) 危险操作位置统一：机柜页签按钮序改「自动绘制→保存布局→删除布局」与工位页签同序（危险按钮恒最右），.toolbar .btn-danger 额外左间距拉开，DeviceDetailPanel「移除出拓扑」移出坐标编辑组独立居右；工位/机柜删除布局确认文案带节点数量（zh/en，confirmTarget 消息传 total）。3) 骨架统一：新增全局页头 .page-header——MainShell 按当前路由渲染 h2（可视化满幅画布除外），补全全站缺失的页级标题；.content-section.active 统一留白（visualization-page 排除），--page-header-h token 供分页贴底 min-height 扣除。4) 仪表盘线稿化：stat 卡改白底卡片+语义色图标圆底（复用 --color-success-bg/--color-info-bg），11 处 emoji 全换 NavIcon 线稿（icons 新增 cabinets 机架图标），recent-logs 操作图标改本地 actionIconName 映射并删除 formatter.getActionIcon（emoji 图标体系退役）；系统页 11 个 config-card 共 18 处 emoji 分节图标同步线稿化（icons 新增 mail/bell/link/shield 四个 Feather 风格图标），.config-card-title .icon 与 dashboard scoped CSS 补 svg 尺寸规则。5) 焦点陷阱泛化：useFocusTrap 增可选 enabled ref 启停模式（原挂载/卸载模式对 ModalShell 等弹窗不变），MainShell 移动端抽屉接入——开抽屉时 Tab 循环约束在侧边栏内、关闭归还焦点（桌面端 mobileOpen 恒 false 不触发）。6) 双保存收敛：工位/拓扑静默自动保存成功后显示瞬时「已保存」徽标（role=status，2s 消退，替代此前成功无任何提示），撤下两页签手动「保存布局」按钮（机柜无自动保存为纯手动模型，按钮保留）；layoutFlashTimer 并入 onBeforeUnmount 清理。7) 可达性补点：IpPage/ResourcesPage 8 处 sortable th 的 role="button" 改 :aria-sort（消除表头角色冲突，与同表其余列统一）；新增 @media (pointer:coarse) 触屏档 --btn-height 32→44px 与 sidebar-toggle 30→44px（细指针桌面维持紧凑密度）。8) 画布网格标注可读性：useCanvasViewport ruler 计算在标注屏幕字号（fontSize×coverRect 屏幕比例）低于 8px 时只保留主网格线——兜底极端缩小（MIN_ZOOM_SCALE=0.05）下 buildGridRuler 字号钳制失效的问题，三画布共用一处生效。9) HTML 语义：ArpModal 两处 <tr> 直属 <table> 补 thead/tbody（消除 vite 编译告警）。10) 注释漂移：forms/tables/visualization 5 处指向已删除 responsive.css 的现行注释改为描述实际层序机制（4 处「原 responsive.css 迁回」历史注释保留）。筛选三轨收敛与表格 td 对齐体系调整涉及逐页产品决策与浏览器回归，未在本批实施。验证：npm run typecheck、npm run build、biome、oxlint（350 文件 0 警告）、npm run selfcheck:viz、impeccable detect（仅余既有 side-tab 6 条）均通过。y 段 +1，frontend/package.json 0.1.66→0.1.67 联动，Cargo.toml 不联动（仅前端）

v0.73.1
2026110317324501
复审（impeccable critique 复跑 30/36）发现项修复（普通修复 z 段 +1，v0.73.0 遗留）：1) 移动端页头遮挡回归（P1，v0.73.0 页头全局化的副作用）：≤768px 时左上角 fixed 汉堡按钮（0.5rem 定位 + 2.25rem 宽）压住 .page-header 标题首字，main-content.css 移动端媒体查询补 .page-header padding-left:3.25rem 避让。2) 排序语义尾巴（P2）：ResourcesPage.vue 线缆页签 cable_label 列的 span role="button" 排序控件上移为 th 本体（:aria-sort + tabindex + keydown，与同表其余 22 列统一），列内打印按钮加 @click.stop 防止点击冒泡误触发排序。3) 注释漂移（P3）：cards.css:2 仍引用不存在的 pages/dashboard.css，改指 DashboardPage.vue scoped 块。「已保存」徽标出现/消退引起工具栏按钮约一个徽标宽度的瞬时位移（P3）经评估暂不处理——徽标仅存续 2s、位移为纯装饰性跳动，修复需引入绝对定位或常驻占位，复杂度大于收益。验证：npm run typecheck、npm run build、biome 均通过。z 段 +1，frontend/package.json 0.1.67→0.1.68 联动，Cargo.toml 不联动（仅前端）

v0.73.2
2026110319304501
按用户产品决策移除全局页头（普通修复 z 段 +1，v0.73.0 引入项整体撤回）：页头的引入不在原计划内，全量移除——MainShell.vue 删模板 header 块（恢复纯 main > RouterView）与 activeNavTitle computed；main-content.css 删 .page-header 与 .page-header h2 两规则块及移动端 padding-left 避让，分页贴底 min-height 由 calc(100vh - var(--page-header-h)) 还原 100vh；variables.css 删 --page-header-h token（全仓无残留引用）。保留 .content-section.active 全局留白与 visualization-page 画布豁免。验证：npm run typecheck、npm run build、biome 均通过。z 段 +1，frontend/package.json 0.1.68→0.1.69 联动，Cargo.toml 不联动（仅前端）

v0.74.0
2026110320400001
全站筛选三轨收敛与表格 td 对齐体系（功能优化 y 段 +1）：1) 筛选范式归属定案并落地——列级多字段搜索统一走 ThSearch 表头弹层（网络段/IP 表既有实现），全局关键字+枚举筛选统一走页签工具栏；LogsPage 操作日志搜索框从表头内嵌常驻 input（全站唯一违例）迁至页签顶部 .toolbar 行，表头末列恢复为居中"操作"列，#operation-logs-table 列宽重排（末列 24%→12%，让宽给时间/IP 列），搜索仍为防抖 500ms 服务端过滤，机制零改动。2) 同一功能多命名收敛：AgentsPage .agents-toolbar 与全局 .toolbar 完全同构（flex/wrap/gap），删除页级重复声明，模板改用 .toolbar，页级只保留间距（#agents > .toolbar）。3) 表格 td/th 对齐体系：tables.css 撤销 .data-table td/th 全局 text-align:center，改为默认左对齐（名称/描述/IP/MAC/UA 等文本列受益）；.col-center 由无样式语义标记转为真居中样式（th/td 同列同对齐），.index-column 序号列全局定义为居中；30 张 .data-table 表逐列审计补挂 col-center——主表：agents（CPU/内存/磁盘/最后在线）、resources 六表（各操作列、线路 A/B 端类型，线缆标签列 th 去误挂的 col-center 统一文本左对齐）、logs 三表（通知操作列）、users/scheduled-tasks（操作列）；弹窗子表：组织员工（性别/入职日期/操作）、组织房间（类型/序号）、服务卡（状态/启用/运行时长/操作）、证书双表（类型/用途/有效期/剩余天数/密钥）、任务日志（状态/执行时间/耗时）、SNMP 事件（时间/类型）、Webhook（渠道/语言/操作）；SimpleListModal 序号 th 补 index-column。4) 修复 UA 样式回落：th 撤销作者居中后浏览器对 th 内建 text-align:center 会在无规则命中时回落（主机监控页主机名/IP/系统表头复现为居中），.data-table th 显式声明 text-align:left 基线压制。验证：npm run typecheck、npm run build、biome check src、oxlint（350 文件 0 警告）、浏览器回归（资源管理网络区域/线路/设备、日志操作日志、主机监控，computed style 逐列核对全部符合预期）均通过。y 段 +1，frontend/package.json 0.1.69→0.1.70 联动，Cargo.toml 不联动（仅前端）

v0.75.0
2026110320041201
前端样式结构审计落地（功能优化 y 段 +1）：1) pages 层装载随路由化（P1）：visualization/agents/system/organization 四份页面级 css 从 entries/main.ts 入口静态导入迁至对应页面 SFC `<style src>`（非 scoped，保持全局层规则与 @layer 语义不变），随路由 chunk 懒加载——入口 main.css 由约 97KB 降至 49.7KB（0 处页面规则），四个分区页各得独立 css chunk（9.5~14.5KB），把 pages 层加回入口导入链被 CSS-style.md §1.2 明令禁止。2) 样式归属判定规则成文（P1）：CSS-style.md §1.2 确立「先 scoped、后全局豁免」三条件（v-html 注入 DOM / 跨组件命中 / 跨页面复用），豁免文件须头注释写明原因，四份 pages css 的豁免缘由同步落到对应 SFC 的 style src 注释。3) 断点体系收敛（P2）：杂散断点归位——forms.css config-card 列数回落阶梯 1400/1100/760→1400(xl)/992(lg)/768(md)，992 死断点复活、xl 1400 补入 variables.css 头注释与 CSS-style.md §七档位表；login.css 两栏收合 900→992；init.css 容器贴边 640→576；LogsPage.vue 全项目最后一处旧式 max-width:768px 改 width<= 语法。窄带视觉变化均为向约定档位的就近收敛（993-1100px 表单 3 列、901-992px 登录单栏、577-640px 初始化页保留卡片描边）。4) 日志终端色板 token 化（P2）：variables.css 新增 --log-term-* 15 项（Open Color 档位注释），LogsPage.vue 实时窗格 20 处字面色（15 hex+5 rgb）全量替换零视觉变更；DebugModal.vue 修正不存在的 var(--border-color/--text-muted/--bg-subtle) 引用（Tailwind 蓝回退色此前恒生效）改挂真实 token，var(--font-mono,monospace) 回退同步清理。5) 设备表格家族归位（P3）：tables.css 的 mac-group-table/lldp-table 全家族（基础+列级变体+分组折叠+提示文本）迁至 device-modals.css 新增 @layer components 块——迁移前核实 modals.css 无泛型表格规则、components 层内文件先后无同类选择器，层序语义不变；顺带修正 #f00 裸色→var(--color-danger)、var(--color-text-secondary, var(--color-text-secondary)) 自引用回退、monospace→var(--font-mono)，deviceMacLldp.js 失实注释（旧前端残留）随段删除，tables.css/visualization.css 两处 styleLoader 失实注释改为描述实际机制。验证：npm run build（vue-tsc）、biome check frontend、oxlint（0 警告）均通过；dist 复核 pages 规则全部落入路由 chunk、入口 css 零页面规则。y 段 +1，frontend/package.json 0.1.70→0.1.71 联动，Cargo.toml 不联动（仅前端）

v0.75.1
2026110320191101
组织详情右栏删除标题区（普通修改 z 段 +1）：OrgDetailPanel.vue 移除 org-detail-header 头部块（图标/名称/类型徽章/备注同行展示）及其专属依赖——icon prop、typeLabel computed、getOrgTypeLabel/OrgIcon/computed 导入；OrganizationPage.vue 联动删除 selectedIcon computed 与 :icon 传参（resolveIcon 仍经 orgTreeCtx 供树节点使用，保留）；organization.css 删除 .org-detail-header 全家族规则（.org-node-type-badge 树节点仍用，保留）。验证：npm run typecheck、biome check 通过。仅 z+1，frontend/package.json 与 Cargo.toml 均不联动（仅前端普通修改）

v0.75.2
2026110321125801
系统设置页去除卡片容器实验（普通修改 z 段 +1）：按需求全面删除形成卡片的 `<section class="config-card">` 包裹（七页签内联卡片 12 处 + 独立卡片组件 6 个），内容解包为 .system-config-section 白面板直接子节点（独立组件变多根片段，均仅接收已声明 props 无透传），页面呈"单面板平铺分组"效果。关键迁移：.config-card 是 forms.css 同行表单变体（.form-group 家族、> .form-row 直落 4 列及 3 档媒体查询回落、form-group-block 家族）的挂载上下文，全部选择器改挂 .system-config-section（.modal 半边不动）；NotificationTab 的 WebhookTargetModal 移出面板至 tab-content 直下，避免迁移后误命中弹窗表单；组间距由 .config-card 的 margin-bottom 改由 .config-card-header:not(:first-child) 上边距承担。顺带清理死代码：.config-card 卡片观感规则（灰底/边框/圆角/hover）、.system-config-section h3/h3::before（早被 .data-management-container .section h3 完全覆盖）、.config-card .data-management-container .section 白底覆盖；.form-hint 作用域改 #system（弹窗移出面板后仍需命中）；相关失实"卡片"注释同步改"面板/分组"。验证：npm run typecheck、biome check（0 警告）通过。仅 z+1，frontend/package.json 与 Cargo.toml 均不联动（仅前端普通修改）

v0.75.3
2026110321203401
数据管理页残余卡片清理（普通修改 z 段 +1）：v0.75.2 仅解包 config-card 后，data-management-container 内层 section.section 子区块（灰底+边框+圆角盒子 5 处：AgentServiceCard ×2 / DataManagementTab ×1 / LogsManagementCard ×2）直接落于白面板反而更显眼，用户反馈"卡片仍存在"。本次同口径拆平：5 处 section.section 解包（内容左移 2 空格直落容器），容器由 2 列栅格改平铺块级（grid/gap 声明与 768px 单列回落一并移除）；.data-management-container .section 盒子规则删除，h3 标题样式改挂 .data-management-container h3，新增 > h3/.section-title-row:not(:first-child) 上边距补组缝（块级外边距折叠不叠加）；容器直落字段行 2 列规则 .section > .form-row 改 > .form-row（576px 单列回落同步），576 块内两规则按特异度升序重排消除 biome 降序对警告。验证：npm run typecheck、biome check（0 警告）通过。仅 z+1，frontend/package.json 与 Cargo.toml 均不联动（仅前端普通修改）

v0.76.0
2026110321545201
删除设备冗余自由文本位置字段 location（功能优化 y 段 +1）：设备空间归属已由房间/工位/机柜/机位结构化字段承载，location 全站唯一入口为设备模态框输入框、无任何展示出口（ResourcesPage「位置」列展示的是结构化工位/机柜归属而非该字段），且编辑语义存在缺陷——前端空值序列化为 null、后端 UPDATE COALESCE 保底为「不修改」，清空保存旧值仍在。全链路移除：1) 数据库：devices 删列 + devices_with_details 视图重建（无该列），变更追加至 upgrade/0.33/upgrade_0.33.0.sql（第 9 节；视图已在第 3 节按新结构重建，删列不受依赖阻断），并注明数据管理导入按 spec 表头精确匹配、升级前导出的 devices CSV 导入将报 header_mismatch 的兼容性口径；foims-init 建表 devices.rs/views.rs 与 check.rs 列清单同步。2) 后端：foims-models Device/DeviceWithDetails/DeviceCreate/DeviceUpdate 删字段及 location_length 校验（含测试样例），foims-resource CRUD 三处 SELECT 与 INSERT/UPDATE 同步（占位符重编号），foims-data-management 导入导出 spec 删 location 列，foims-visualization TopologyNodeWithDevice 删字段。3) 前端：DeviceModal 表单状态/回显/载荷/输入框移除，i18n 删 device.location 与 server.device.validation.location_length（zh/en），gen-ts-types 再生成 5 个生成物，ResourcesPage 不受影响。4) 版本：foims-init 0.1.23、foims-models 0.2.23、foims-resource 0.1.23、foims-data-management 0.2.13、foims-visualization 0.2.8 各 z+1。验证：cargo fmt、clippy -D warnings、受影响 4 crate 测试（427 项）、gen-ts-types、vue-tsc、vite build 均通过；biome check 报 organization.css/system.css 2 处存量格式漂移（本改动未触及的遗留）。y 段 +1，Cargo.toml 0.33.21→0.33.22、frontend/package.json 0.1.71→0.1.72 联动（前后端混合修改按各自维度分别联动）

v0.76.1
2026110322063401
设备模态框模板操作收敛（普通修改 z 段 +1）：按用户产品决策——1) 模板管理入口由模板下拉行的内联图标按钮迁至模态框页脚（btn-secondary 文本按钮，置于 SNMP/IPMI 测试按钮之前）；2) 「保存为模板」复选框整体移除，保存逻辑改为模板名称输入框驱动：输入框非空即随本次保存落模板（save_as_template 由 templateName.trim() 非空推导），留空不保存——后端 save_as_template/template_name 契约不变，原「模板名缺省回落设备名」前端回退删除（save_as_template=true 时名称恒有值，后端缺省回落逻辑保留）。表单布局：模板下拉与模板名称同占一行（原先复选框内联组 + 隐藏独占行两块收敛为一块，恒显示）。顺带清理：DeviceFormState.saveAsTemplate 状态、NavIcon 导入（该文件唯一使用点随按钮迁移消失）、i18n device.save_as_template 键（zh/en），template_name_placeholder 文案改为「填写则随保存存为模板」（原「留空则使用设备名称」语义随回退逻辑失效）。表单随弹窗 v-if 重挂载自动重置，无额外清理逻辑。验证：npm run typecheck、npm run build、biome check frontend（仅余 organization.css/system.css 2 处既有格式漂移）均通过。仅 z+1，frontend/package.json 0.1.72→0.1.73 联动，Cargo.toml 不联动

v0.76.2
2026110322110301
补回误删的设备位置文案（普通修复 z 段 +1，v0.76.0 误伤回滚）：v0.76.0 删除 location 字段时，i18n device.location 键被一并移除，但该键仍被 ResourcesPage 设备列表「位置」列表头引用（该列展示结构化工位/机柜归属，与被删的自由文本字段无关），导致表头渲染为原始键名。补回 zh「位置」/en「Location」，字段删除相关变更维持不变。验证：locale JSON 解析、npm run build 通过。仅 z+1，frontend/package.json 0.1.73→0.1.74 联动，Cargo.toml 不联动

v0.77.0
2026110322392801
系统页数据管理页签布局重构（前端布局统一整改第一步，y 段 +1）：根治"长长短短"的结构性原因——同一页签三套标题体系（config-card-header/h3/title-row）、五种动作安放（组头右/h3 下方/表头 th/行内无 label 组/title-row 右）、2/3/4 列混排与灰盒嵌套、卡片组件为模板片段依赖父级兄弟选择器撑间距。新建 SystemSectionCard.vue 统一分组卡片（真实 section 根节点自持组间距 .config-card + .config-card，组头含 #actions 动作位，内容直落 config-card-body），AgentServiceCard/SnmpTrapCard/LogsManagementCard/DataManagementTab 内联导入导出组全部套用；二级分组收敛为 section-title-row 单一模式并上移为面板级通用规则（数据管理四组导入导出动作位上移标题行右侧、SNMP"添加用户"移出表头 th、日志卡三组沿用）；字段行节奏统一 4 列阶梯（卡片内行在 system.css 补齐 992→2 列/768→1 列断点回落，forms.css 直落行规则不动），成对短字段保留 form-row-2col；注册令牌行改 field-action-row（字段撑满+重新生成按钮右置）；清理日志灰底盒/裸 h3/import-actions/export-actions/data-management-container 退役，清理条件直落 2 列字段行；form-group-block 保留（收件人清单与定时任务弹窗仍依赖，含无 teleport 弹窗渲染在面板 DOM 的场景）。其余 6 个页签零改动。验证：npm run typecheck、npm run build、biome check frontend、oxlint 均通过。y 段 +1，frontend/package.json 0.1.74→0.1.75 联动，Cargo.toml 不联动

v0.77.1
2026110323075601
Webhook 目标弹窗表单间距修复（前端普通修改，z 段 +1）：弹窗裸置 .form-group（url/密钥/语言/订阅范围）未包 .form-row，行距真源在 .form-row（margin-bottom: var(--space-sm)），裸组无边距导致字段挤贴；曾尝试给 .form-group 基类补 margin-bottom，但在 .form-row 网格单元内与 .form-row .form-group { margin-bottom: 0 } 冲突、全局冗余。修复：回退 .form-group 基类边距（保持"行距统一由 .form-row 承担、.form-group 无纵向边距"的单一真源），WebhookTargetModal 全部字段按 DeviceModal/ScheduledTaskModal 既有惯例包回 .form-row（名称+渠道成对两列，其余单字段行撑满），并清理手改残留的缩进与空行。通知页 webhook 目标列表删除按钮已存在（4c4367b9 多目标订阅重构引入，btn-danger 操作列），本次未改动。验证：npm run typecheck、npm run build、biome check、oxlint 通过

v0.77.2
2026110323232901
Webhook 目标表操作列 0 宽修复（前端普通修改，z 段 +1）：.webhook-table 残留 4 列时代的 table-layout: fixed 列宽（语言列 42%，第 5 列操作列未定义宽度），多目标订阅重构改为 5 列（名称/渠道/语言/接收内容/操作）后 fixed 布局把操作列压成 0 宽，编辑/测试/删除三按钮溢出不可见（浏览器实测操作列 0.025px）。修复：退役 fixed 布局与 4 条 nth-child 列宽，改自动布局按内容分配，操作列不换行由 .webhook-actions-cell 承担；.cell-muted 注释同步纠正（密钥列已不存在，现为通用占位符）。浏览器核实：新增/编辑弹窗字段排布与资源页弹窗完全一致（同行布局、0px 间距），此前"系统页弹窗与资源页不一致"系旧构建中弹窗裸置 form-group 所致，已随 v0.77.1 修复统一。验证：npm run typecheck、npm run build、biome、oxlint 通过

v0.77.3
2026110323264401
全量失效样式清理（前端普通修改，z 段 +1）：对 637 个 CSS 类与全部模板/TS/入口 HTML 做引用比对（动态拼接类如 nav-\${name}/toast-\${type}/type-\${device_type}/modal-\${size}、Vue Transition 生成类 save-flash-*/toast-*、入口 body 类逐一甄别排除），确认仅 6 个规则块零引用：agents.css 的 .agent-net-row/.agent-net-iface/.agent-net-rate/.agent-net-errors（AgentDetailModal 网卡明细已改走 agent-nets-table，磁盘行注释同步纠正）与 system.css 的 .notification-settings-section（旧版通知区块容器，多目标订阅重构后无模板引用），全部删除。另有 3 处冗余缺陷已于本日 v0.77.0~v0.77.2 修复（webhook 表格 4 列时代 fixed 列宽、.form-group 基类边距、webhook 弹窗裸置字段组）。存留的"重复"均为设计内双上下文规则（forms.css 中 .modal/.system-config-section 同行变体 17 组规则对，两处布局上下文共用同一套字段排布）与组件内必要覆盖（dynamic-lists.css 动态列表行、device-modals.css 模板编辑表单）。验证：biome、npm run build 通过

v0.77.4
2026110323383101
全站布局同类问题排查（前端普通修改，z 段 +1）：按 webhook 表格事故的三类病灶做机械扫描——(1) fixed 表格列宽 vs 实际列数：12 张主页面表格逐一比对 th 数与 nth-child 宽度规则数，仅 #ip-table 多 1 条失效的 nth-child(11) 宽度规则（现表 10 列），删除；(2) #users-table 与 #scheduled-tasks-table 的 fixed 布局+比例列宽规则（各 8 条，列语义与现表逐一吻合）因 Vue3 迁移丢 id 整体失效，为两表补回 id 恢复既定列宽；(3) colspan 与列数比对全部吻合；(4) 裸置 form-group 扫描命中的设备/机柜/位置/端口弹窗均为多行属性导致误报，实全部包在 form-row 内，无 webhook 弹窗同类问题。验证：biome、vue-tsc、npm run build 通过

v0.77.5
2026110323544701
系统安全页签布局统一（前端普通修改，z 段 +1）：安全页签套用 SystemSectionCard 统一分组卡片——速率限制/密码策略两卡组头动作位承载保存按钮，速率限制 7 字段从单 form-row 一锅端改为按语义两行（启用/IP/用户/登录 + 时间窗口/邮件限制/邮件窗口，窄屏经既有断点回落）；Fail2banCard 同步套卡（状态徽章+刷新+保存收进组头动作位），封禁 IP/追踪 IP/手动封禁三个 h4.mt-md 裸标题改走 section-title-row，手动封禁行去掉一次性 inline-field-label 类（label 回归 form-group 家族统一样式），.inline-field-label/.mt-md 随之清退。另修全站观感：forms.css 同行表单变体 label 与控件间补 --space-sm 间距（.modal 与 .system-config-section 两个上下文同时生效，checkbox-label 除外）——此前行内 label 收缩到内容宽后与输入框零间距，即"字段名粘着输入框"的来源。浏览器复核：三卡分隔、4+3 字段行、label 间距全部生效，部署产物与 dist 逐字节一致。验证：biome、vue-tsc、npm run build、oxlint 通过

v0.77.6
2026110400004601
主机监控告警阈值弹窗修复（前端普通修改，z 段 +1）：AgentThresholdModal 8 个字段全部裸置 form-group（无 form-row 行容器），窗口 4 项的帮助文字 small.hint-text 作为 flex 行内项被挤到输入框右侧拥挤变形，且数值输入框各自撑满整行弹窗、8 行纵向拉长。修复：阈值 4 项包一个 form-row（auto-fit 自适应列数，窄屏自动回落），窗口 4 项改 form-group-block 两两一行（label 上、控件满宽、帮助文字 block 落到控件下方），label 去掉无意义的 span 包裹；逻辑零改动。验证：vue-tsc、npm run build、oxlint 通过

v0.77.7
2026110400060701
告警阈值弹窗收尾（前端普通修改，z 段 +1）：阈值 4 字段组也改 form-group-block（此前 4 列同行中「温度阈值 (℃)」长标签把输入框挤出模态框右缘，浏览器截图发现），8 字段统一 label 上/控件满列宽；窗口 4 项的 small.hint-text 帮助文字按用户要求移出弹窗，语义说明（含取值范围）迁入 docs/document.md「主机监控-告警」小节，弹窗仅保留抖动抑制分组说明一行（forms.css 约定的表单描述模式）；zh/en 语言包删除随之失效的 alert_for_secs_help/alert_quiet_window_help/alert_cooldown_help/alert_hysteresis_help 四键。验证：vue-tsc、npm run build、oxlint 通过

v0.77.8
2026110400155801
告警阈值弹窗调宽与提示清空（前端普通修改，z 段 +1）：ModalShell 挂 size="lg"（900px 档）解决 4 列阈值行中「CPU 使用率阈值 (%)」等长标签挤压输入框的溢出；删除弹窗内最后一处 p.hint-text 分组说明行（窗口语义与分组说明一并以 docs/document.md 主机监控-告警小节为准），语言包删除失效键 alert_window_group。验证：vue-tsc、npm run build、oxlint 通过

v0.77.9
2026110400212501
告警阈值弹窗改同行字段（前端普通修改，z 段 +1）：按用户要求 8 字段全部改回同行变体（label 左、输入框右），阈值 4 项由一行 4 列拆为两行、每行两项，与窗口 4 项两两一行一致，全弹窗统一 4 行 × 2 字段节奏；去掉全部 form-group-block。验证：vue-tsc、npm run build 通过

v0.77.10
2026110400300701
告警阈值弹窗同行布局落地并修复字段丢失回归（前端普通修改，z 段 +1）：8 字段全部改回同行变体（label 左、输入框右），阈值 4 项拆两行、每行两项，全弹窗统一 4 行 × 2 字段；修复静默窗口与回落迟滞带两个表单组在早前帮助文字清理中被误删的回归（已随 dab565a3 提交固化，vue-tsc 不校验模板字段缺失故未报警，浏览器几何实测发现第 3/4 行仅剩单字段），现已按原 id/v-model/取值范围补回并核实 8 字段齐全；弹窗保持 size="lg"。验证：vue-tsc、npm run build、label 计数 8 通过

v0.77.11
2026110400360501
终端定位弹窗工具栏单行化（前端普通修改，z 段 +1）：LocateModal 由「第一行 切换按钮+眼睛图标查询、第二行输入框」改为单行——MAC/IP 切换组 + 输入框（flex 撑满）+ 文字查询按钮（btn-secondary btn-sm，替代 icon-btn eye 图标按钮，保留回车触发与空输入禁用），删除不再使用的 locate-toolbar-row 样式与 NavIcon 引用。验证：vue-tsc、npm run build、oxlint 通过

v0.77.12
2026110400394501
终端定位弹窗工具栏两行布局调整（前端普通修改，z 段 +1）：按用户要求改为第一行 MAC/IP 切换组、第二行 输入框（flex 撑满）+ 文字查询按钮；恢复 locate-toolbar-row 行容器样式（toolbar 纵向两行、行内横向排列）。验证：vue-tsc、npm run build 通过

v0.78.0
2026110400595901
Agent 上报地址端口语义修正（功能 bug 更新，y 段 +1）：配置包内上报地址口径定为「端口恒由 Agent 服务监听端口（agent.port）决定，手动上报地址仅决定主机不覆盖端口」——api.rs resolve_report_addr 手动地址分支删除 host:port 拆分并保留显式端口的旧逻辑（split_override_addr/is_port_segment 一并移除），新增 valid_override_host 仅接受主机名/IPv4/方括号 IPv6 纯主机形式，携带端口段（含旧式 [v6]:port）与裸 IPv6 一律 400 拒绝（拒绝而非静默剥除，避免用户误以为所填端口生效；存量带端口配置在下载时按 400 明确报错引导修正）；前端 AgentServiceCard.vue 上报地址校验正则去掉可选端口组（与监听地址校验同口径）；zh/en i18n 校验消息、字段标签（上报地址覆盖→上报地址）与帮助文本同步 host-only 语义；config.rs 字段注释同步；顺手修复 organization.css .org-actions 缺失分号（历史遗留格式错误，biome 拦截项）。验证：cargo fmt、workspace clippy -D warnings、foims-agent-service 97 单测、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.22→0.33.23、frontend/package.json 0.1.87→0.1.88 联动；foims-agent-service 0.1.35、foims-common 0.3.22

v0.79.0
2026110401485401
SNMP 采集 OID 依据本机 MIB（docs-mibs）与 RFC 原文核对修复（功能 bug 更新，y 段 +1，仅后端 foims-snmp）：metrics.rs 删除未参与计算的 ssCpuRawKernel 与编号错采的 57-60（UCD-SNMP-MIB 中该区间实为 ssIORawSent/ssIORawReceived/ssRawInterrupts/ssRawContexts），CPU 计数器精简为实际参与计算的 6 个（User/Nice/System/Idle/Wait/Interrupt=50/51/52/53/54/56，使用率口径不变：total=六列和、idle=Idle+Wait）；poe.rs 按 RFC 3621 修正 pethPsePortTable 列号（AdminEnable=3/DetectionStatus=6/PowerClassifications=10，原列号全错）、行键改 (GroupIndex,PortIndex) 双弧三列并集驱动、删除不存在的 IfIndex 列假设（pethPsePortIndex 即 ifIndex，端口名仍经 ifDescr 映射）、实测功率由误指向的 CISCO-PING-MIB 改为 CISCO-POWER-ETHERNET-EXT-MIB cpeExtPsePortPwrConsumption（1.3.6.1.4.1.9.9.402.1.2.1.9，毫瓦÷1000 得瓦，与 pethPsePortTable 同双弧键对齐）；entity.rs 修正 entPhysicalTable 列号系统性错位（descr=2/class=5/name=7/hwRev=8/fwRev=9/swRev=10/serial=11/mfg=12/model=13）、entPhySensorTable 补 entry 弧并回归 RFC 3433 单弧 entPhysicalIndex 索引（键形 (u32,u32)→u32）；profile.rs discover_entity_sensors 同步 13 弧判定与 RawSource::indexed 单弧实例；live/mod.rs RawSource 文档同步（instance 恒为空或单弧）；lag.rs dot3adAggPortAttachedAggID 由误用的 mib-2.34（IANA 注册为 snanauMIB）修正为 IEEE 802.1AX 标准注册位置 1.2.840.10006.300.43.1.2.1.1.13。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-snmp 77 单测全过；建议真实设备实测：PoE 交换机 pethPsePortIndex 是否等于 ifIndex、实体传感器厂商 walk 实现、LAG 老设备 OID 支持。Cargo.toml 0.33.23→0.33.24 联动；foims-snmp 0.1.11→0.1.12

v0.79.1
2026110409071101
修复调试 MIB 对照表错位（普通 bug 修复，z 段 +1，仅 foims-snmp debug/mib.rs）：hrStorage 组修正三处——1.3.6.1.2.1.25.2.1 实为 hrStorageTypes 类型定义子树（RFC 2790 无 hrStorageLastChanged 对象，原名虚构）、.25.2.3.1.2 实为 hrStorageType（原错标 hrStorageDescr）、.25.2.3.1.3 实为 hrStorageDescr（原错标 hrStorageAllocationUnits），补 .25.2.3.1.4 hrStorageAllocationUnits（字节）；ENTITY 传感器按 RFC 3433 修正——.99.1.1.1.2 实为 entPhySensorScale（原错标 entSensorValue），补 .99.1.1.1.4 entPhySensorValue（读数 × 10^Scale 为实际值）；顺带修正 laLoad1 → laLoad.1（UCD laLoad 列第 1 行，原名非真实符号）并同步单测断言。验证：cargo fmt、foims-snmp clippy --all-targets -D warnings、77 单测全过；仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.79.2
2026110412310701
数据管理页签四功能卡改造（仅前端布局调整，z 段 +1）：系统-数据管理页签中「数据管理」卡片的四组功能（CSV 数据导入 / CSV 数据导出 / 数据库导出 / 配置文件）由四条 section-title-row 标题行改为四张功能卡，直接复用日志统计的网格与卡片样式（.logs-stats-grid + .log-stat-card + .log-stat-title），卡内新增 .data-manage-card-actions 纵向动作区（按钮/导出模块下拉铺满卡宽），卡片作为卡体末尾内容将网格底边距归零（.data-manage-cards），只读角色仍隐藏全部动作仅留卡标题，导入/恢复隐藏文件框与导入结果/恢复确认弹窗逻辑零改动；system.css 数据管理分区原 section-title-row 相关注释同步。验证：npm run typecheck、npm run build、biome（0 警告）均通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.80.0
2026110413201501
监控采集链路重构：去掉旧 agent 兼容口径、去掉秒级入库，全面实现「实时显示 + 趋势储存」双轨（模块级功能更新，y 段 +1）：
1.协议面去兼容残留：foims-common/src/report.rs 删除 ReportResponse（report_interval/collectors/latest_version 三字段均无消费方，属旧协议兼容残留），agent 侧受控副本 foims-agent/crates/foims-protocol/src/report.rs 同步删除；服务端上报响应改为空 JSON 对象（上报链路无控制面语义，agent 端成功以 HTTP 200 判定、不解析响应体）。
2.秒级入库退役：ingest 不再逐帧写 host_metrics_history 原始层（granularity=0），每帧仅喂入降采样聚合器（内存 5min 桶，flush 循环统一落库）；三源（agent/SNMP/IPMI）统一为「内存实时快照（SSE 秒级展示 + 就地告警）+ 聚合器 5min/1h 桶趋势」双轨。
3.曲线 API 两层选层：agents_api.rs get_agent_history 分层收敛为 ≤720h 读 5min 桶（granularity=5）、更长读 1h 桶（granularity=60），删除原始层标量分支，响应恒带 *_min/*_max 极值键（IPMI 实时节拍保持 5s 设计约束不变）。
4.清理与滚降任务收敛：agent_history_cleanup 分层清理删除原始层条目（DEFAULT_RAW_RETENTION_DAYS 删除）；agent_metrics_rollup 删除「原始层→5min 桶补聚合」自愈步骤与 RECONCILE_LOOKBACK_HOURS，成功消息去掉 healed 参数（zh/en i18n 同步）。
5.配置收敛：AgentConfig 删除 history_retention_days（字段、校验、任务种子 json、config.toml.example、仓库 config.toml 遗留 report_interval_secs/collect_interval_secs 一并清理），snmp_event_retention_days 独立默认函数（30）。
6.建表与升级：foims-init 建表 DDL 粒度约束改 CHECK (granularity IN (5, 60)) 且无默认值，check.rs 索引注释同步；upgrade/0.33/upgrade_0.33.0.sql 追加第 10 节——存量原始层按第 6 节同口径幂等回填 5min 桶（ON CONFLICT DO NOTHING 先到者胜）→ 整层 DELETE granularity=0 → 重建 CHECK 约束 → DROP DEFAULT。
7.前端零功能改动：曲线 band 渲染对 null 极值已鲁棒（连续非空区间才拼多边形），仅清理 AgentDetailModal/AgentSparkline 注释中的原始层口径与 i18n 滚降消息。
8.部署顺序：先升级 agent（新版 agent 不解析响应体，对旧服务端兼容），再升级服务端；旧版 agent（≤0.7.x）对新服务端会因响应缺字段反序列化失败而持续重试，需随后升级。agent 仓独立版本 v0.7.0→v0.8.0（详见其 dev_version.md）。
验证：cargo fmt、workspace clippy --release -D warnings、foims-agent-service/foims-common/foims-init 单测、agent workspace fmt/clippy/test、前端 vue-tsc/npm run build 均通过。版本联动：Cargo.toml 0.33.24→0.33.25、frontend/package.json 0.1.88→0.1.89、foims-common 0.3.22→0.3.23、foims-agent-service 0.1.35→0.1.36、foims-init 0.1.23→0.1.24

v0.80.1
2026110413281701
仓库门禁与 CI 口径对齐（普通修改，z 段 +1）：CI（ci.yml/release.yml build job）本就以 `cargo clippy --release --workspace --all-targets -- -D warnings` 为准（测试代码一并检查），但 AGENTS.md、docs/code-style.md、da-scripts/release_check.sh 三处本地门禁仍是宽松口径（缺 --workspace --all-targets），本次统一对齐并修复严格口径下的存量违规：
1.metrics_aggregator.rs 测试函数 `落库JSON结构与均值舍入` 含大写拉丁字母触发 non_snake_case，按同模块纯中文小写命名惯例改为 `落库json结构与均值舍入`（全工作区 --all-targets 下唯一违规项）。
2.门禁口径统一为 `cargo fmt && cargo clippy --release --workspace --all-targets -- -D warnings`（AGENTS.md / docs/code-style.md / release_check.sh 三处同步，注明与 CI 同口径）；agent 仓 CI 本已严格口径、无门禁文档无需改动。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings 全绿、foims-agent-service 97 单测全过。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.80.2
2026110413421601
独立审计补遗：修复秒级入库退役的路径遗漏（普通修改，z 段 +1，v0.80.0 审计发现项）：
1.blocker 修复——SNMP/IPMI 轮询路径仍直写 host_metrics_history（INSERT 未指定 granularity，依赖已删除的 DEFAULT 0，新 DDL 下每次轮询必 23502 失败）：snmp_poll/ipmi_poll 删除两处直写 INSERT，趋势存储统一经降采样聚合器落库；喂料口由 Option（仅实时关闭时喂）改为始终喂入——实时开启时秒级 live 路径与轮询路径共用同一键集指纹（SNMP 实时侧 disk 恒 null 占位：指纹含 null 值键、null 不进桶，与轮询侧 disk 有值键集一致不拆桶），实时关闭时轮询路径是唯一喂料来源；附带收益：live 开启但设备无活跃实时 worker 时趋势数据不再断档，且 disk 趋势在实时开启时也按 5min 节奏入桶（旧行为因自愈 NOT EXISTS 从不覆盖已有桶，5min 层实际无 disk）。连带简化：tasks.rs 两执行器 metrics 字段 Option<Arc>→Arc、main.rs 注册侧删除 snmp_live_enabled/ipmi_live_enabled 门控变量。
2.前端死引用清理：AgentServiceCard.vue 删除 history_retention_days 接口字段/Pick/回带赋值，「以下四项」注释改「以下三项」。
3.失真注释清理：lib.rs 模块索引「三层存储的中间层」、live_poll/report_server/snmp_poll/ipmi_poll 中「5min 桶中间层」措辞统一为「5min 桶趋势层」（两层口径）。
4.架构文档 v0.80.0 注记补全失效清单（§3.3 版本分发 latest_version、§8 协议卫生 collectors/latest_version）并补记轮询路径统一口径；dev_version v0.80.0 条目「三源统一」表述经本条修复后成立。
审计结论：升级 SQL/foims-init/曲线 API/ingest 语义/配置链/门禁四方口径/agent 仓改动/硬性规范各项通过；双副本 report.rs 仅注释差异为 HEAD 既有状态。验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、foims-agent-service 97 单测、前端 vue-tsc/npm run build 全过。仅 dev_version z+1，Cargo.toml/package.json 不联动

v0.81.0
2026110416230901
SNMP 采集口径纠偏 + 主机详情同 IP 双来源切换（功能 bug 更新 + 小功能，y 段 +1）：
1.live 内存口径修复（本机 192.168.93.115 实测复现：live 值 ~96% vs free 实际 ~47%，相差近一倍）——live/profile.rs discover_mem 通用回退顺序由 hrStorage 优先改为 UCD 标量优先（新增 discover_ucd_mem 探测：双标量 GET 有效且 total_kb>0 才采用）；根因是 hrStorage Ram 行 hrStorageUsed 为 total−free 口径（含缓冲缓存），与 free/agent/5 分钟轮询（total−available）严重不一致，现仅对不支持 UCD 的 HOST-RESOURCES 设备兜底。配套口径修正：可用量优先 UCD memSysAvail(4.27，CounterBasedGauge64，MemAvailable 口径，net-snmp ≥5.8，MIB 文档与本机 snmpwalk 双重核实)、回落 memAvailReal(4.6，MemFree 口径，老内核唯一可用)——本机实测 4.6≈MemFree 而非 MemAvailable，若直接采用会得到 ~82% 的高估值；metrics.rs 5 分钟路径的 ucd_memory 兜底同步改 4.27 优先。
2.主机 uptime 源修复（本机实测 sysUpTime=3h47m vs 真实 6h51m）——snmp_poll.rs read_system_info 开机时长优先 HOST-RESOURCES-MIB hrSystemUptime.0（主机口径），失败回落 sysUpTime.0（SNMP agent 进程口径，snmpd 重启会回退，原实现会缩短 uptime 并把 snmpd 重启误判成主机重启触发重启通知）。
3.主机信息补齐——metrics.rs 新增 collect_cores（hrProcessorLoad 有效行数=逻辑核数，网络设备无 HOST-RESOURCES 为 None）与 parse_linux_sysdescr（uname 风格 sysDescr 解析内核版本/架构，仅识别 Linux 前缀，网络设备不解析），SnmpSnapshot 增 cores 字段，build_report_json 参数收敛为 SnmpReportBase 结构体（修 too_many_arguments），system.kernel/arch 与 cpu.cores 随报告落库；snmp_poll upsert 同步写入 kernel/arch 列（列已存在，无 DDL 变更）。
4.主机详情同 IP 双来源切换——列表/Top 的 IP 去重（v0.46.0）保持不变，get_agent_detail 响应新增 siblings（同 IP 其他来源行，agent↔snmp / ipmi↔snmp 两两互斥至多一条，NULL IP 恒无兄弟）；AgentDetailModal 内部 viewId 承载当前查看行（默认列表传入行），概要行渲染切换按钮「查看 {source} 采集数据」（zh/en i18n），点击后详情/趋势/采集端口/实时匹配随 viewId 重新拉取，弹窗不关闭。
验证：本机 SNMP 实测（snmpwalk/snmpget 对照 free/df/uptime/nproc：内存行、磁盘行、CPU 计数器、负载逐项核对）；cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、foims-snmp 97 单测、前端 vue-tsc/npm run build 全过。版本联动：Cargo.toml 0.33.25→0.33.26、frontend/package.json 0.1.89→0.1.90、foims-snmp 0.1.12→0.1.13、foims-agent-service 0.1.36→0.1.37

v0.82.0
2026110419401201
SNMP 厂商/平台识别与绑定方案阶段一落地（小功能，y 段 +1）：新增 foims-snmp vendor 域（识别规则静态注册表 + 识别纯函数），probe 采集链路按平台能力声明裁剪，无数据库变更：
1.vendor 域新建（crates/foims-snmp/src/vendor/）：mod.rs 厂商注册表（16 品牌：cisco/huawei/h3c 带 Cisco-PROCESS/CISCO-MEMORY-POOL/CISCO-ENVMON、华为/华三实体表私有 OID 集【自 live/profile.rs 迁入，数值不变】+ 13 识别-only 品牌，企业号来源 IANA/SNMP::Info 已核实，TP-Link/Linksys/ZyXEL 未核实留空）；platform.rs 平台注册表（linux/windows/freebsd/openbsd/solaris/aix/esxi/macos 8 规则 + PlatformCaps 能力声明 + net-snmp 8072 跨 OS 不定位平台、仅升级 UCD/LM-SENSORS 能力 + 无正则版本解析器）；identify.rs 双证据聚合纯函数（sysObjectID 企业号弱证据 + sysDescr 词边界关键词强证据 → High/Low 置信度 + 证据链，冲突描述词胜出，排除词降级），收编原 sysinfo.rs 16 品牌 identify_vendor 与 live/profile.rs detect_vendor 两套旧识别（词表 22 用例回归），沿用 ship/Sharp 词边界防误命中口径。
2.live 域重构：mod.rs 新增 SnmpReader trait（RPITIT + Send：get_many/walk 两个读操作，生产实现为 async_snmp UDP 客户端，walk 委托 metrics::walk_all）；profile.rs probe/discover_* 全链泛型化，采集回退链按 PlatformCaps 门控（Windows 无 UCD/lm_sensors/entity_sensors/hrProcessor，仅 hrStorage；FreeBSD+bsnmpd 同；FreeBSD+net-snmp 经 8072 升级 UCD；未知平台全能力=现状 Generic 链等价，识别-only 平台按 ALL 走 best-effort 不砍采集）；discover_cisco_mem 参数化为 discover_pool_mem；测试内置 MockSnmpReader 内存 OID 快照，新增华为/思科/linux/windows/系统组无响应 5 个 mock 探测测试。
3.sysinfo.rs 收编：get_device_info_via_snmp 单次 GET 合并 sysDescr+sysObjectID（sysDescr 缺失仍整体失败、sysObjectID 容忍缺失单证据识别），brand 改走 vendor::identify + display_name（兼容 HP/HPE 历史取值），删除本地 identify_vendor/has_vendor_word。
4.修复版本解析启发式：token_after 由「取关键词紧邻词元」改为「向后扫描首个数字开头且含小数点的词元」，主机名（web01/gw.example.com）占据关键词后一位时不再误取/漏取。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、foims-snmp 96 单测、foims-agent-service 97 单测全过。版本联动：Cargo.toml 0.33.26→0.33.27、foims-snmp 0.1.13→0.1.14（阶段二三将引入设备绑定持久化与 DB 变更，届时再评估 x 段）

v0.82.1
2026110420103501
新增半自动脚本 da-scripts/gen_vendor_rule_draft.py：经 GitHub API 按需拉取 LibreNMS os_detection YAML（GPL 上游，只提取事实不拷贝表达），生成 vendor 注册表 VendorRule Rust 草稿——sysObjectID 前缀收敛为 IANA 企业号、sysDescr 子串小写去重预填；正则/主动探测（snmpget）/子串→词元匹配的语义差异输出为注释与 ⚠ 风险标记（短词元/特殊字符检测），全部带 TODO 人工核对标记；--list 列上游 822 个 os 名；type=server/unix 平台类 OS 提示走 platform.rs。实测 junos（企业号 2636 与现有注册表一致）/vrp（纯 sysDescr 识别+风险标记）/linux（平台提示+except/snmpget 注释）/iosxe（多前缀收敛企业号 9）四个代表样例。方案文档 §5.3.5 同步脚本用法。仅开发辅助脚本，z+1 不联动 Cargo.toml

v0.82.2
2026110420402601
gen_vendor_rule_draft.py 新增 --all 全量模式：从本地 sparse clone（git clone --depth 1 --filter=blob:none --sparse，约 300KB 不进仓库）批量转换上游全部 822 个 os_detection YAML 为候选池草稿，输出缺省 /tmp/librenms-rule-drafts（仓库外）+ _SUMMARY.md 汇总（统计与企业号→OS 聚合表，标记现有 16 品牌命中/新候选）；修复上游 `op: =`（YAML 1.1 value 隐式标签，boschcpp.yaml）导致的 PyYAML 解析失败，822/822 全部转换成功。全量统计：696 有企业号证据/67 仅 sysDescr/59 最弱（仅正则+主动探测）、29 平台类、56 条 ⚠ 风险关键词、191 条正则待人工改写、88 条主动探测忽略、428 组企业号聚合。关键实证：8072(net-snmp) 下聚合 68 个互不相干 OS，印证「8072 不作厂商证据」设计；现有品牌企业号与上游全部吻合；国内环境候选：ZTE 3902、锐捷 4881、烽火 3807、博达 3320，另 Fortinet 12356、Ruckus 25053、Arista 30065 等。草稿不进仓库不自动入库，人工核对后按需摘取。z+1 不联动 Cargo.toml

v0.83.0
2026110421154801
SNMP 厂商识别升级为 LibreNMS OS 级分组方式并全量入库（项目决策：社区验证数据直接入库，不按品牌级人工归并）：① VendorRule.enterprise_ids → sysobjectid_prefixes（前缀至少 7 弧），identify() 改为 sysObjectID 前缀最长匹配（LibreNMS 语义），同长度前缀内置品牌级优先；② 新增 vendor/community.rs（686 条 OS 规则，da-scripts/gen_vendor_community.py 从本地 sparse clone 全量生成，勿手改），与 16 条内置品牌级规则共存，registry() 改为双表链式迭代器；③ vendor_kind() 按 LibreNMS group 扩 OS 级映射（cisco 组 24 OS→Cisco，vrp/yunshan→Huawei，comware→H3c）；④ 转换口径：排除平台类 29 个（platform.rs 域）与无有效证据 OS 107 个、丢弃平台 agent 号前缀 60 条、关键词仅从纯 sysDescr 块收集（上游 AND 块如 airos-af-ltu=8072+"Linux"+snmpget 的孤儿关键词会误命中 Linux 主机，实测两轮修复）、单词元 ≤2 字符关键词丢弃、正则 191 条与 snmpget 87 条不机械转换。新增社区规则识别测试（fortigate/锐捷/ios 深前缀/yunshan 细分）。验证：cargo fmt、workspace clippy -D warnings 全绿，foims-snmp 97 + agent-service 97 测试全过，部署后 snmp-info/live API 实测正常（本机 Linux+net-snmp 零误命中）。方案文档 §5.1 VendorRule/§5.3.5 同步。y 段变化联动：Cargo.toml 0.33.27→0.33.28、foims-snmp 0.1.14→0.1.15

v0.84.0
2026110422440001
SNMP 识别模型加正则匹配与主动 GET 探测能力，覆盖原 107 个未覆盖 OS（小功能，y 段 +1）：① VendorRule 新增 descr_regexes（Rust regex 语法 sysDescr 正则，命中与关键词同级记 sysDescr 证据）与 probe_checks（LibreNMS snmpget 语义主动探测，多条 AND）双字段 + ProbeCheck/ProbeOp 类型，19 条内置规则补空字段；② identify() 新增第三条静态证据路径 descr_regexes（LazyLock 编译缓存与 registry() 迭代顺序对齐，编译失败项置 None 运行时跳过）；③ 新增 vendor/probe.rs 主动探测模块：静态证据（前缀/关键词/正则）全未命中时对全部探测 OID 去重分块 GET（≤MAX_OIDS_PER_REQUEST），逐规则 AND 比对，首个全命中规则合成识别结果（置信度 Low——探测 op 多为宽松子串/存在性检查，不足以驱动自动绑定），请求失败静默放弃（可达性已由系统组 GET 证明），接入点在 live/profile.rs probe()（每探测周期仅此一次 IO）；④ gen_vendor_community.py 转换口径扩展：sysDescr_regex 仅收纯 sysDescr 块正向正则（PCRE 定界格式 /pattern/flags 解析——修复 /i 标志残留为字面模式的 bug，i 转 Rust regex 内联 (?i)，其余标志丢弃匹配更保守）；snmpget→probe_checks（探测 OID 多为厂商私有 MIB 设备自证，独立于块内伙伴成立；仅收点分数字 OID，MIB::obj 格式零 MIB 依赖无法解析生成端丢弃并计数；op=!= 负条件几乎全满足丢弃）；修复脚本缺失 import re；⑤ 现状 822 → 738 条 OS 规则（+52 覆盖）、61 条正则、31 项探测检查，跳过降至 54 个（含 MIB 名纯探测 12 条）。新增测试：sysDescr 正则命中（buffalo ^BUFFALO 锚定语义）+ probe parse_oid/value_text/check_hit/探测表对齐 4 项。验证：cargo fmt、workspace clippy -D warnings 全绿，foims-snmp 102 + agent-service 97 测试全过。方案文档 §5.1/§5.3.5/§6.1 同步。y 段变化联动：Cargo.toml 0.33.28→0.33.29、foims-snmp 0.1.15→0.1.16

v0.84.1
2026110423100001
vendor 域结构整合拆分（识别 OS 级化后的概念分层，纯重构无功能变化，z 段）：三家品牌文件 cisco.rs/huawei.rs/h3c.rs 原为「识别规则 + 采集 OID 集」混合体，与 LibreNMS OS 级识别模型分层语义不符——识别规则统一化、采集库独立化：① mod.rs BUILTIN 内联 cisco/huawei/h3c 三条品牌级识别规则（与 13 条识别-only 同一视图，16 条内置规则一处可见）；② 新建 vendor/mibs.rs 集中三家私有采集 OID 库（CISCO/HUAWEI/H3C，绑定直连目标，来源注释随迁）；③ 删除 cisco.rs/huawei.rs/h3c.rs。头注释与方案文档 §5 目录树/§5.3.4 扩展规则同步。验证：cargo fmt、workspace clippy -D warnings 全绿，foims-snmp 102 测试全过。z 段不联动 Cargo.toml

v0.85.0
2026110423550001
vendor 识别规则数据单一来源化（识别/采集数据彻底分离，识别模型 LibreNMS 化后的结构收尾，y 段）：① 清理旧不合理代码——vendor/mod.rs 手工维护的 16 条内置品牌词表（BUILTIN 数组 ~200 行）与 vendor_kind() 硬编码 match（31 个 OS id）迁出，mod.rs 精简为「类型 + registry() 聚合 + vendor_kind() 查表 + find_by_brand/display_name/oid_set」纯函数层（-330 行）；② 转换脚本完善——gen_vendor_community.py 重写：内置品牌表 BUILTIN_BRANDS 迁入脚本（16 条数据/注释原样迁移），与上游同 id 的 OS（netgear.yaml）证据合并进内置条目（前缀/关键词/正则/探测并集，display_name/aliases 保持内置 UI 语义），vendor_kind 映射 KIND_BY_OS 由脚本按上游 group 生成（cisco 组→Cisco、huawei/vrp/yunshan→Huawei、h3c/comware→H3c），废弃人工「校准清单」同步流程；③ 合理拆分——community.rs 单文件 8767 行拆为 community/ 目录五文件：mod.rs（聚合+KIND_BY_OS+转换口径头注释）、builtin.rs（16 条内置，三家关联 mibs.rs 采集库）、os_a_g/os_h_n/os_o_t/os_u_z.rs（OS 规则按 id 首字母四桶，导入按需生成）。数据不变性：registry() 迭代顺序语义不变（内置在前 sysDescr 优先、OS 级字母序），前缀最长匹配/关键词/正则/探测证据链路零变化；acano（cisco 组但无识别证据）不入 KIND 表——原硬编码不可达分支，行为等价。验证：cargo fmt、workspace clippy -D warnings 全绿，foims-snmp 102 测试全过。方案文档 §5 目录树/§5.3.4/§5.3.5 同步。y 段变化联动：Cargo.toml 0.33.29→0.33.30、foims-snmp 0.1.16→0.1.17

v0.85.1
2026110500250001
识别规则 822 全覆盖、去除跳过逻辑（数据口径收尾，识别行为零变化，z 段）：gen_vendor_community.py 废除「无有效证据跳过」分支——793 个脚本域 OS 全部生成条目，其中 54 个无可转换证据（上游证据为 MIB 名格式探测（厂商 MIB 不可得，snmptranslate 实测 SYNOLOGY/UPSC/PTX/SUPERCAPBATTERY 均缺失）/平台号前缀/except 正则/低质关键词）的生成空规则占位：识别永不命中、无风险，保留 OS 名录完整性，上游补充证据后重跑脚本自动补全；KIND_BY_OS 过滤空占位条目（映射不可达不冗余）；结构非映射文件计数口径 skipped→malformed。现状对账：822 = 平台类 29（platform.rs 域）+ 表内 808（内置 16 + 社区 OS 792，含空占位 54）。方案文档 §5.3.5 对账口径同步。验证：cargo fmt、workspace clippy -D warnings 全绿，foims-snmp 102 + agent-service 97 测试全过。z 段不联动 Cargo.toml

v0.86.0
2026110422245901
主机监控页同 IP 去重改为「在线优先」（功能优化，y 段 +1）：agents_api 列表与 Top 榜的 dedup CTE 排序由单一来源优先级（ipmi>agent>snmp）升级为两级键——新增 STATUS_RANK_SQL（active 视为在线恒排前）为第一级，SOURCE_RANK_SQL 降为第二级（仅双方同在线或同离线时作确定性取舍，last_seen 兜底不变）；效果：同 IP 的 ipmi/agent 行与 snmp 行仅一方在线时恒展示在线方，双方都在线时维持 ipmi/agent 优先。Top 榜因 WHERE status='active' 预过滤，在线键恒并列退化为来源优先级，SQL 不变仅注释澄清口径；get_agent_detail siblings 与 AgentDetailModal 双来源切换机制零改动（仍返回全部同 IP 行），后端/前端相关注释口径同步。验证：cargo fmt、workspace clippy --all-targets -D warnings 全绿，foims-agent-service 97 测试全过。y 段变化联动：Cargo.toml 0.33.30→0.33.31、foims-agent-service 0.1.37→0.1.38

v0.86.1
2026111814205801
jsonwebtoken 升级 11.1.0→12.0.0 的破坏性变更适配：EncodingKey/DecodingKey::from_secret 改为返回 Result（新版本拒绝空 HMAC 密钥），JwtUtils::new 构建密钥处改用 map_err 转为启动配置错误，测试签名辅助函数同步先构造密钥再 encode；encode/decode/Validation/ErrorKind 等其余用法无变化。验证：cargo fmt、cargo clippy -p foims-auth --all-targets -D warnings 全绿，workspace cargo check --all-targets 通过，foims-auth jwt 24 项单测全过。z 段不联动 Cargo.toml

v0.86.2
2026111909262001
初始化向导第 2 步「连接测试」报 TypeError: port.trim is not a function 修复（前端普通 bug 修复，z 段 +1）：数据库端口输入框为 type="number"，Vue 的 v-model 会将该输入自动转换为数字，而提交前统一按字符串 trim 组装 DatabaseSetupRequest，导致 dbConfig.port.trim 在数字上调用直接抛错、向导无法进入下一步。改为 String(dbConfig.port).trim() 归一化后再 trim（空值仍为 ""，后端 port 契约不变）。验证：vue-tsc、npm run build 通过。z 段不联动 Cargo.toml

v0.86.3
2026111909403401
初始化完成页重启逻辑与部署异常提示修正（功能 bug 修复，z 段 +1）：
1.等待口径纠偏：/api/init/restart 后轮询 /api/auth/init-status 不再以 success 即跳转（旧进程退出前同样返回 success，会提前离开完成页），改为仅在 data.init_enabled === false（新进程已读盘切入正常模式）时跳转，目标由 /main.html 改为登录页 /index.html。
2.失败与超时不再盲目跳转：重启请求 success=false 或轮询 30 次未恢复时停在完成页，以错误态展示「重启失败/等待超时」，不再静默跳转。
3.部署异常判定：未找到 foims.service（restart_mode=manual）由「手动重启指引」改为错误态「部署异常：未找到系统服务」，文案明确生产环境必须注册并启用服务单元；同步修订 zh/en 文案与 server.init.manual_restart_required，以及 foims-init/context、status 与 main.rs 中对应注释语义。
验证：cd frontend && npm run typecheck、npm run build 通过；后端仅注释改动，cargo fmt --all 通过。z 段不联动 Cargo.toml 与 frontend/package.json。

v0.86.4
2026111910005101
初始化备份目录权限报 server.init.db.backup_failed(error=Operation not permitted (os error 1)) 修复（功能 bug 修复，z 段 +1）：服务以 User=foims 运行，而 /usr/share/foims/backups 安装后属主为 root:root（755），create_dir_all 因目录已存在直接通过，随后 chmod 0700 收紧权限时以 EPERM 失败并被笼统映射为 backup_failed。处理：1. da-scripts/pak.sh 新增 install -d -o foims -g foims -m 750 /usr/share/foims/backups，保证备份目录归服务用户且可写；2. operations.rs 中将收紧权限失败单独映射为 server.init.db.backup_dir_permission_failed，zh/en 文案提示目录属主不是服务用户（foims）并携带原始 error，便于定位。存量环境需一次性执行 chown foims:foims /usr/share/foims/backups && chmod 750。验证：cargo fmt、foims-init clippy -D warnings、npm run typecheck、npm run build 通过。z 段不联动 Cargo.toml 与 frontend/package.json。

v0.86.5
2026111910113901
初始化完成页提示优化（前端普通 UI 调整，z 段 +1）：第 5 步去除「登录系统」手动入口（重启完成由前端自动跳转登录页，不再需要也不应提前暴露入口），等待态由纯文本改为旋转指示器 + 文案的居中动画（新增 .restart-waiting/.restart-spinner，复用 spin 关键帧）；同步删除失效的 .init-success .form-actions 样式与未使用的 init.login_system 中英文案。验证：npm run typecheck、npm run build 通过。z 段不联动 Cargo.toml 与 frontend/package.json。

v0.86.6
2026111910184901
CI/CD 双架构打包交付完善（CI/构建配置调整，z 段 +1）：1. ci.yml 的 build 任务改为与 release.yml 同构的 matrix（x86_64→ubuntu-latest / aarch64→ubuntu-24.04-arm），ARM leg 原生编译，deb/rpm/zip 由 build-pkgs.sh 按 dpkg --print-architecture 自动出 arm64/aarch64 包；fmt/clippy/test/TS 漂移检查仍仅在 x86_64 leg 执行一次，缓存键按架构隔离；tag 触发时 release 任务同时下载两个架构 artifact 并发布。2. 两个工作流的系统依赖显式补装 rpm/zip（GitHub 各架构镜像预装清单不一致，避免 aarch64 leg 到打包阶段才失败）。3. build-pkgs.sh 前置检查前移并覆盖 rpmbuild/rpm/zip，新增 DEB/RPM 产物架构自检（dpkg-deb -f Architecture 与 rpm -qp %{ARCH} 必须等于预期值，防止错架构包静默交付）。4. README/README_EN 同步说明 Linux amd64/arm64 与各架构安装包命名。验证：两工作流 YAML 解析通过、build-pkgs.sh bash -n 通过。z 段不联动 Cargo.toml 与 frontend/package.json。

v0.86.7
2026111910370501
组织管理「新增根节点」「编辑模板」弹窗布局与样式统一（参考资源管理，仅前端 UI 调整，z 段 +1）：1. OrgNodeModal 新增根节点模式下模板选择由裸 form-group 收进 form-row（与资源管理弹窗单字段整行同构，补齐行间距），模板改为 required，编辑/根类型的只读下拉由 :value+selected 改为 v-model 统一受控写法；2. TemplateModal 编辑模板弹窗字段重排——名称与快捷填充并入同一 form-row 双列（原两个无间距的整行 form-group），层级结构由 group-label 改为资源管理弹窗同款 list-header/list-title + dyn-list 容器；3. organization.css 层级树容器移除自带边框/圆角/内边距/白底，复用 .dyn-list 的卡片视觉，仅保留纵向 flex 排布与最小高度；类型名称输入框取消 .form-control 的 140px 上限并撑满行内剩余宽度。验证：npm run typecheck、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动。

v0.86.8
2026111910472201
资源管理-线路页签「线缆标签」表头打印按钮改为图标按钮（仅前端 UI 调整，z 段 +1）：ResourcesPage.vue 线缆标签列表头 th 增加 th-inline-action（与 IP 页「拉取」按钮同款：不换行、收窄左右内边距、排序箭头移至右上角避让按钮），原文本按钮 btn btn-secondary btn-sm 替换为 icon-btn btn-print-cable + NavIcon printer，继续用 data-tooltip/aria-label 承载「打印」语义（t('cable_link.print')），@click.stop 保持不触发列排序；与行内单行打印图标按钮视觉统一。验证：npm run typecheck、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动。

v0.87.0
2026111910590101
可视化页画布改为按页签懒加载（前端性能与交互优化，y 段 +1）：原 initPage 用 Promise.all 同时加载工位与机柜两套房间，两条房间列表请求本身很轻，但会级联两个页签的首房画布——工位链路无条件全量分页拉取 IP（最多 5×1000 条，与当前房间无关）；机柜链路在隐藏容器 0 高度下按回退 600px 猜测尺寸分批渲染并批量拉机位 IP，切回页签后又按真实高度整批重排；且隐藏页签的空态/失败提示会打扰用户（此前「同时弹两条相同通知」即其症状）。改为与拓扑一致的懒加载口径：initPage 只加载组织树 + 当前 activeTab 对应画布，新增 ensureWorkstationLoaded / ensureCabinetLoaded（先置位再加载，页签来回切换不重复请求），onSwitch 首次切入工位/机柜页签时补齐加载；保留既有 token 代次机制丢弃过期响应。验证：npm run typecheck、npm run build 通过；y 段 +1，frontend/package.json 0.1.91→0.1.92 联动，Cargo.toml 不联动。

v0.87.1
2026111911041201
系统-邮件通知收件人「通知语言」下拉框补齐控件样式（仅前端 UI 调整，z 段 +1）：该 select 位于表格单元格内、无 .form-group 包裹，未命中 forms.css 的控件基样式与自定义下拉箭头，浏览器按原生外观渲染、与页面其他下拉不一致。NotificationTab.vue 收件人语言下拉补 form-control 工具类（复用全局控件基样式、focus/disabled 态与统一箭头），保留 recipient-lang-select 的 max-width 9rem 列宽约束。验证：npm run typecheck、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动。

v0.87.2
2026111911060701
组织管理-员工编辑弹窗改为两栏布局（仅前端 UI 调整，z 段 +1）：OrgEmployeeList.vue 编辑/新增员工弹窗宽度由 sm（480px）提升为 md（600px，与用户管理弹窗同档），原 5 个字段挤在单个 form-row（窄容器下 auto-fit 列数过多）改为三行 form-row 两列排布——姓名+性别、电话+邮箱各占一行，入职日期独占末行；窄屏仍由 form-row 的 auto-fit 自动回落单列，表单逻辑与载荷不变。验证：npm run typecheck、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动。

v0.87.3
2026111911141801
修复模态框关闭按钮「×」未居中于圆形背景（仅前端 UI 调整，z 段 +1）：modals.css 的 .modal-close 原用 &times; 字符配合 flex 居中，字符字面中心取决于字体 ascent/descent（跨平台整体下沉 1~3px），无法与 36px 圆形背景同心。改为 font-size: 0 隐藏模板字符（可访问名称仍由 aria-label 提供），用两条绝对定位、top/left 50% + translate(-50%, -50%) 各旋转 ±45° 的 16×2px 伪元素线拼成 ×，以按钮中心为原点严格居中；悬停整体 rotate(90deg) 旋转效果不变。影响全部 ModalShell 及其同款关闭钮（ConfirmModal/ChangePasswordModal/LogDetailsModal）。验证：biome check、npm run typecheck、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动。

v0.88.0
2026112015411301
SNMP 实时采集改为「订阅驱动分级采样」（功能优化，y 段 +1）：原每设备常驻 worker 无论是否有人观察都按 interval_secs 全量采集（资源组+全端口状态+采集端口流量），无人访问时仍在持续跑满 OID，是实时链路的主要无谓开销。改造：1. foims-agent-service 新增 live_interest（LiveDemand=Baseline/Overview/Watch/Detail、InterestScope=Dashboard/Devices/Detail、LiveInterest 订阅表 + InterestLease 租约，SSE 每次节拍续期、连接断开 Drop 注销、TTL 过期自动失效）；采集 worker 每轮按 demand_for 取档位与间隔，休眠按 1s 切片，成功轮次检测到档位变化提前唤醒（失败退避期间不响应，避免宕机设备被页面切换反复重连）。2. foims-snmp 新增 LiveSampleSpec（ports/traffic），collector 按档位裁剪 OID：Baseline/Watch 只采资源组，Overview 加采集端口流量，Detail 才采全端口 admin/oper；未采流量轮次清空计数器基线，避免切回详情时用过期差值算异常速率。3. 档位与默认值：Baseline 30s（原 5s）、Overview 5s（仪表盘，资源组+流量）、Watch 1s（主机列表当前页，仅资源组）、Detail 1s（选中设备，全端口），观察租约 TTL 15s；SnmpLiveConfig 新增 watch/overview/detail_interval_secs 与 interest_ttl_secs，inventory_refresh_secs 默认 1800→21600（serde 与 Default 同步）。4. live_api SSE 新增 scope=dashboard|agents 与 device_ids（上限 500，非法项忽略）参数并登记租约；仪表盘摘要 5s 节流推送，列表/详情 1s，心跳 15s 不变；设备明细仍按 collected_at 变化推送。5. 前端 useLiveAgents 支持 scope 与设备集合签名，dashboard/agents 各自共享连接，设备集合变化才重连且保留上一帧避免闪空；DashboardPage 用 dashboard scope，AgentsPage 把当前页 SNMP 设备登记为 agents scope（IPMI/agent 行不受影响）；useLiveDevicePorts 支持 Ref 设备 id 与启停并自动重连，AgentDetailModal 打开期间为该设备单独登记 Detail 档，网络卡改用详情流 summary，避免列表档未采端口被误显示为 0/N，关闭弹窗即释放。验证：cargo fmt、cargo check --workspace --all-targets、clippy --release --workspace --all-targets -D warnings、foims-agent-service 100 项单测（含 live_interest 档位优先级与设备列表解析新用例）、npm run typecheck、npm run build 均通过；生产环境未做运行时验证。y 段 +1，Cargo.toml 0.33.31→0.33.32、frontend/package.json 0.1.92→0.1.93 联动；foims-common 0.3.24、foims-snmp 0.1.18、foims-agent-service 0.1.39

v0.88.1
2026112016062001
分级采样审计修复（A1 配置依赖、A2/A3 载荷语义，仅 dev_version z+1）：1. A1：SnmpLiveConfig 的 `interval_secs` 更名为 `baseline_interval_secs`（默认 30），旧键不再读取——此前基线直接取旧键，生产配置若仍为 1s/5s，只升级二进制不会降频，分级采样整体失效；同步 live_poll 五处引用、config.toml/example 注释、启动日志 i18n 文案（采样间隔→基线采样间隔）。2. A2：LiveSummaryRow 的 `ports_up`/`ports_total` 改为 Option——基线/列表/仪表盘档不采端口状态时 `ports_up=null`（原先恒为 0 会被误读为全部 down），`ports_total` 取 profile 端口数，IPMI/Agent 行两者均为 null；重生成 frontend/src/types/api/generated/LiveSummaryRow.ts，AgentDetailModal 链路 up/总数在空值时显示 "-"。3. A3：SSE summary 按 scope 裁剪（仪表盘全量、agents 只含登记集合、device_id 只含该设备），由 live_api::summary_rows 增加 keep 过滤；AgentsPage 登记当前页全部行 id（Agent 行取 monitored_hosts.id，SNMP/IPMI 行取 devices.id），采集侧仍只命中 SNMP worker，摘要裁剪覆盖三类来源，避免 1s 连接反复序列化整张注册表。验证：cargo fmt、cargo check --workspace --all-targets、clippy --release --workspace --all-targets -D warnings、foims-agent-service 102 项单测（新增「未采端口状态时 ports_up 为 None」「摘要按设备集合裁剪」）、npm run typecheck、npm run build 均通过；另清理误入版本库的 crates/foims-agent-service/bindings 测试副产物。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.88.2
2026112016411401
LLDP 邻居同步失败 server.snmp.error.walk_failed 修复（功能 bug 修复，z 段 +1）：终端 snmpwalk 可见邻居，抓包定位为 LLDP-MIB lldpRemTable 走查在 col 9（lldpRemSysName）处设备 10.155.85.1（华为 VRP）对 25 重复的 GETBULK 直接丢包（4 次 5s 重传均无响应，既无 tooBig 也无 EndOfMibView），客户端以 walk_failed 整体失败；net-snmp snmpwalk 默认 10 重复可正常返回。处理：1. foims-snmp/collect/lldp.rs 新增 LLDP_WALK_MAX_REPETITIONS=10，snmp_walk 改用 walk_with 按 10 重复 GETBULK；2. 新增 collect_varbinds：先整表收齐，仅在超时/协议错误/walk 中断/畸形响应（is_bulk_retryable）时告警并降级 GETNEXT 重试，认证/配置/网络错误直接冒泡避免翻倍失败时延；3. foims-resource/device/lldp.rs 的 lldp_fetch_failed 由 with("error", e)（只落主 key）改为 e.message().log_string()，与 snmp handlers 口径一致，失败时能带出 detail 诊断键。验证：cargo fmt、cargo check -p foims-snmp -p foims-resource、clippy --all-targets -D warnings、foims-snmp 102 项单测通过；生产运行验证待 pak.sh 部署后执行。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.89.0
2026112019262201
[snmp] 配置接线与批量 GET 可靠性修复（功能 bug 修复，y 段 +1）：1. 配置接线：foims-snmp/core 新增进程级 SnmpTuning（timeout_secs/retries/lldp_timeout_secs/mac_scan_timeout_secs，超时下限 1s、重传上限 MAX_RETRIES=16）与 set_snmp_tuning/snmp_tuning，启动时由 main 于配置加载后注入，配置落盘统一经新增的 AppState::store_config 同步（替换 7 处 state.config.store），热更新即时生效；SnmpParamsLegacy 新增 retries 与 retry()，to_snmp_params_async/测试探测/调试入口统一取全局值，10 处 collect Client::builder 与 snmp_poll/live_poll 会话全部改用配置化重试（固定间隔=单次超时，retries=0 只发一次），实时路径保留自身短超时；sync_lldp_from_snmp 与 get_device_mac_table 改 P: ConfigProvider，分别以 lldp_timeout_secs/mac_scan_timeout_secs 覆盖采集超时。2. get_many 可靠性：live 新增 get_many_tolerant（批量失败/长度不符时逐 OID 回退，只保留成功且非异常的 varbind），vendor/probe 识别、collect/sysinfo 系统组、collect/metrics CPU 计数器改用该函数；live/profile 系统组改为 sysObjectID/sysDescr 两次独立 GET，UCD 内存 total/avail 与华为百分比标量改为分别校验，任一字段缺失不再令整轮失败（SNMPv1 对不存在 OID 返回整包 noSuchName）。验证：cargo fmt --all -- --check、cargo check --workspace --all-targets、cargo clippy --release --workspace --all-targets -D warnings、foims-snmp 107 项单测通过。y 段 +1，Cargo.toml 0.33.32→0.33.33 联动，frontend/package.json 不联动；foims-snmp 0.1.19、foims-agent-service 0.1.40、foims-resource 0.1.24

v0.89.1
2026112121135901
发布检查 oxlint 报错修复（仅前端，z 段 +1）：release_check.sh 前端段 oxlint 报 unicorn(no-array-sort) 1 项错误——useLiveAgents.ts normalizeDeviceIds 对 Array.from(new Set(...)) 结果调用会突变更组的 Array#sort()，按规则改为返回新数组的 Array#toSorted()（语义等价：源数组本为新建副本，无行为变化）。验证：oxlint（351 文件 0 警告 0 错误）、npm run typecheck、npm run build、biome check 均通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.89.2
2026112121190101
SNMP 图标更换（仅前端 UI 调整，z 段 +1）：icons.ts 的 snmp 图标由 activity 脉搏线（语义偏监测波形，与 SNMP 网络管理协议关联弱）更换为 lucide network 三节点拓扑图标（上节点两路引线下接左右两节点，语义为网络管理/设备互联），覆盖资源管理-设备行内 SNMP 汇聚入口与系统-通知配置 SNMP Trap 卡片两处引用，形状仍由 NavIcon 统一渲染。验证：npm run typecheck、npm run build、oxlint（0 警告 0 错误）、biome check 均通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.89.3
2026112121302601
设备 SNMP 汇聚弹窗页脚修复（仅前端 UI 修复，z 段 +1）：弹窗把标签条与内嵌子弹窗（含其 footer 插槽页脚）整体放进外层可滚动的 .modal-body，内容一长页脚随内容沉到滚动区底部（实测 90vh 内对话框底边 252px 而页脚在 362px，操作按钮不可见）。修复：DeviceSnmpModal 外层 .modal-body（scoped :deep(.modal-xl > .modal-body) 锚定 xl 档，内嵌弹窗再开的子弹窗均非 xl 不误伤）改纵向 flex，标签条 flex-shrink:0 常驻顶部；modals.css 内联模式段 .modal-embedded 补 flex:1/min-height:0 占满剩余高度，.modal-embedded-body 改纵向 flex 并新增 > :first-child 规则（flex:1/min-height:0/max-height:none/overflow-y:auto）——内容首元素（.modal-body-scroll/.port-groups-container）取消固定上限、独立滚动，子弹窗页脚钉在弹窗底部常驻；MAC/观测事件等无 footer 页签内容区占满，行为不变。验证：npm run typecheck、npm run build 通过；Vite dev server 浏览器实测端口页签 footer bottom=240 与对话框底边 252-12px 内边距对齐、外层 body scrollHeight=clientHeight 不再滚动，MAC 表页签 .modal-body-scroll 内部独立滚动（318/58）；biome check 通过。仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.89.4
2026112121415001
硬件清单实体表按父索引分组展示（仅前端 UI 优化，z 段 +1）：EntityModal.vue 实体页签原为平铺 534 行长表，父子层级（机框→板卡→端口/传感器）只能靠行内父索引列对照。新增 groupedEntities computed：按 parent_index（空/0 归键 0）Map 分组，组按父索引升序、组内按 ent_index 升序；表体改为「分组标题行（colspan=11，根组显示 group_root、其余显示 父索引 N · 父实体 name/descr + 条目计数）+ 组内明细行」，行内父索引列删除（信息由组标题承载，表收窄一列），i18n zh/en 删 device.entity.col_parent、增 group_root/group_parent；device-modals.css 新增 .entity-group-cell（bg-hover + 左侧 success 色条，与 MAC 表分组标题视觉一致，td 自带背景覆盖 zebra 隔行色）与 .entity-group-count（弱化计数）。验证：npm run typecheck、npm run build、oxlint（0 警告 0 错误，sort 改 toSorted）通过；Vite dev server 浏览器实测华为 CE12812 真实数据 91 组正确渲染（根实体(2)、父索引 16777216 · CE12812 frame1(51)、各 LPU 板卡及子端口等），父索引列表头已移除；biome check 通过。仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.89.5
2026112122555001
crates 死代码清理（无行为变化，仅 dev_version z+1）：全量 pub 项引用计数扫描（222 项）+ clippy 交叉验证后删除 foims-agent-service 三类死代码——alert_episode.rs 删除零引用的 AlertRuntime::episodes_snapshot（doc 称供 API/测试观察但均未调用）、live_interest.rs 删除零引用的 LiveInterest::has_subscribers；live_poll.rs 删除 3 个仅 #[cfg(test)] 调用的 pub age_secs 方法（LiveDeviceSnapshot/IpmiLiveDeviceSnapshot/AgentLiveDeviceSnapshot，消费方实际以 snapshot.collected_at 判新鲜度），模块头文档同步移除 age_secs 引用、测试改内联计算年龄断言；foims-ipmi Cargo.toml 移除 clippy 报告的未使用依赖 foims-auth（源码无 foims_auth 引用）。验证：cargo fmt、cargo clippy --workspace --all-targets -- -D warnings、foims-agent-service 102 项单测全部通过；仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.89.6
2026112123080001
日志-运行日志页样式改为表格布局（仅前端 UI 调整，z 段 +1）：参考 fftp-http 管理端程序日志 SSE 页签的表格化日志样式（时间/级别/来源/消息列、级别列彩色文字、消息列 break-all 折行、滚动窗 sticky 表头），LogsPage 运行日志由终端深色窗格（live-pane 等宽字体行渲染 + 级别徽章）改为与其他日志页签同款 data-table 表格（序号/时间/级别/目标/消息五列，级别列按 ERROR 红/WARN 黄/INFO 绿/DEBUG 灰着色），表格在 runtime-fill 一屏布局内纵向自滚、sticky 表头（border-collapse 改 separate 使吸附边框不随滚动消失）；保留工具栏全部能力（连接状态/级别 chips 计数/关键字过滤/暂停/清空/回到底部跟随），解析失败续行仍按原文渲染在消息列；tables.css 新增 runtime-logs-table 固定布局列宽，variables.css 删除随之失效的 log-term 终端色板 16 变量，i18n zh/en 新增 live_col_time/level/target/message 四列头键。SSE 数据链路（useLiveLogs）零改动。验证：npm run typecheck、npm run build、biome check 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.89.7
2026112123200001
运行日志表头压薄（仅前端 UI 调整，z 段 +1）：v0.89.6 表格化后表头沿用 .data-table 默认纵向内边距（0.3rem）与 0.875rem 字号，日志表行密度高时头部占屏比例偏大；runtime-logs-table thead th 上下内边距收紧至 0.15rem、字号降至 0.75rem，sticky 吸附行为不变。验证：biome check、npm run build 通过；仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.90.0
2026112123445501
lettre TLS 后端切换 rustls（后端依赖功能优化，y 段 +1）：依赖审计发现 lettre 经 tokio1-native-tls 把 native-tls→OpenSSL 整栈混入（与全仓 rustls/ring 栈并存，双 TLS 后端双信任源）；workspace.dependencies 的 lettre 改 default-features=false 并以 tokio1-rustls-tls（tokio1+rustls+ring+webpki-roots）显式补齐 smtp-transport/pool/hostname/builder，剔除默认集中的 native-tls。cargo tree 证明 openssl/native-tls/tokio-native-tls/openssl-sys 已全部退出依赖图（openssl-probe 残留为 rustls-native-certs 的纯 Rust 证书路径探测辅助，不链接 OpenSSL）；lettre rustls provider 解析优先取进程已安装的默认 CryptoProvider，与 main.rs 启动时显式安装的 ring 一致。foims-notify 源码零改动（smtp.rs 仅用 relay/builder_dangerous，不涉自定义 TLS connector）。验证：cargo check --workspace --all-targets、cargo clippy --release --workspace --all-targets -D warnings 通过。y 段 +1，Cargo.toml 0.33.33→0.33.34 联动，frontend/package.json 不联动；foims-notify 源码与 crate 版本均未变更

v0.91.0
2026112123512301
reqwest 0.13.5 回退归并至 0.12.28（后端依赖功能优化，y 段 +1）：依赖审计发现 oauth2@5.0.0（openidconnect 底层）钉死 reqwest 0.12.28，与 workspace reqwest 0.13.5 构成双 major HTTP 栈（双 hyper/tower-http 0.6+0.7）；workspace.dependencies 的 reqwest 回退至 0.12.28 归并为单一版本，feature 由 rustls-no-provider（0.13 独有，且硬绑 rustls-platform-verifier）改为 rustls-tls-native-roots——0.12 的 __rustls-ring 为 hyper-rustls/tokio-rustls/rustls 全链注入 ring（不引入 aws-lc-rs），信任源沿用系统 CA（rustls-native-certs），与 0.13 平台验证器的系统信任语义一致；ring 提供者仍由 main.rs 启动时显式安装，原有 aws-lc-rs 防御目标继续满足。三处调用点（foims-notify webhook.rs、foims-auth sso.rs）仅用 Client::builder/timeout/redirect 基础 API，0.12 完全兼容，源码零改动。cargo tree 证明 lock 中 reqwest 仅存 0.12.28 单版本、rustls-platform-verifier 退出（其功能由 native-roots 等价承接）、aws-lc-rs 不在图中；tower-http 0.6.11 残留由 reqwest 0.12（oauth2/openidconnect 启用的 decompression features）固有携带，无法在不影响 oauth2 的前提下剔除。验证：cargo check --workspace --all-targets、cargo clippy --release --workspace --all-targets -D warnings 通过。y 段 +1，Cargo.toml 0.33.34→0.33.35 联动，frontend/package.json 不联动；业务 crate 源码与版本均未变更

v0.92.0
2026112200062201
通用 Webhook 支持自定义推送格式（通知模块小功能，y 段 +1）：WebhookTarget/TargetUpsert 新增 template 字段（system_configs JSON 内嵌，serde default 兼容存量配置，无 DB 变更）；send_generic 改为按模板渲染载荷——render_generic_payload 把 {{title}}/{{message}} 占位符替换为 JSON 转义后文案（json_escape_body 复用 serde_json 字符串转义，保证替换后仍可解析），渲染结果必须为合法 JSON（非法视为配置错误走 send_failed 留痕），模板为空回落默认 {"title","message"} 格式，新增 validate_generic_template 供保存端点落库前拦截；PUT /api/system/webhook/config 对 generic 渠道非空模板做渲染校验（validation.template_length ≤4096、template_invalid 两新键），非 generic 渠道模板统一置空避免无效数据；WebhookTargetView 回显 template 供编辑；WebhookTargetModal.vue 仅 generic 渠道展示推送模板 textarea（4096 上限、占位示例与占位符说明），NotificationTab.vue 草稿与保存载荷透传 template；server.webhook.template_invalid/validation.template_length 与顶级 webhook.template/template_placeholder/template_hint 六键补齐 zh/en；gen-ts-types 再生成 WebhookTargetPayload/WebhookTargetView（注意：TS_RS_EXPORT_DIR 未在环境配置，需按 archived 文档显式带 env 运行）。webhook.rs 补 4 个模板渲染单测（缺省载荷/自定义模板/特殊字符转义/非法模板报错）。验证：cargo fmt、workspace clippy --all-targets -D warnings、foims-notify 单测（23 项含新增 4 项）、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.35→0.33.36、frontend/package.json 0.1.93→0.1.94 联动；foims-notify 0.1.1→0.1.2

v0.92.1
2026112201053301
修复系统-通知页 i18n 消息编译 SyntaxError 崩溃（仅前端，z 段 +1）：v0.92.0 的 webhook.template_placeholder（含 {"title":"..."} JSON 示例）与 template_hint（含裸 {{title}}/{{message}}）被 vue-i18n 消息编译器按插值语法解析，`{` 后跟非法 token 抛 SyntaxError，SystemPage 首次渲染即崩；修复口径：占位示例属 JSON 代码语法不经 i18n——WebhookTargetModal.vue 内改为常量 TEMPLATE_PLACEHOLDER 直接绑定 :placeholder（template_placeholder 键删除），template_hint 改用 vue-i18n 字面量插值 {'{{title}}'} 转义显示占位符（node 直测编译器输出 {{title}} 原样）；zh/en 同步；fpak.sh 重新部署 /usr/share/foims/web 并重启 nginx。验证：npm run typecheck/build、biome 通过；浏览器实测 localhost 新构建（AppToast-gBXlB0Th.js/SystemPage-540YHmbf.js）控制台零错误，通知页正常渲染、添加目标弹窗打开且推送模板 textarea placeholder 与提示文案占位符按字面显示。仅 dev_version z+1，frontend/package.json 与 Cargo.toml 不联动

v0.92.2
2026112200481401
生产就绪审计中危项修复（4 项高优先级，z 段 +1）：审计确认无高危、8 项中危，本次修复其中 4 项业务损害类——①foims-notify webhook.rs load_webhook_targets 单目标钉钉密钥解密失败由"清空全部目标"改为跳过该目标并按新键 log.webhook.target_decrypt_failed 留痕（连带告警丢失），zh/en 补键且键集校验一致；②foims-ipmi collect/mod.rs read_power_status 失败由 unwrap_or(false) 静默降级改为 log_warn（log.device.ipmi.power_status_read_failed）留痕后再按关机降级（IpmiReading 无未知态，改模型影响面过大，留痕区分"确实关机"与"读取失败"），zh/en 补键；③scripts/init-pgsql.sh 五条 sed 替换加 /^\[database\]/,/^\[/ 段限定，不再误伤 [server].host（公共 URL 兼容字段）与其他段 port（162/9100），示例配置实测段内更新、段外零改动；④scripts/build-pkgs.sh RPM %files 的 /etc/nginx/conf.d/foims.conf 补 %config(noreplace)，与 DEB conffile 语义对齐（升级不再覆盖用户本地 nginx 配置）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-notify 单测 23 项 / foims-ipmi 单测 12 项全部通过，i18n zh/en 键集 diff 为空。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.92.3
2026112201142101
生产就绪审计中危项修复（其余 4 项，z 段 +1）：①foims-auth login/token.rs logout 的 access_token 撤销失败由 log_warn 放行改为与 refresh 同口径返回 Database 错误（客户端感知登出未收尾，消除响应成功而令牌在有效期内仍可用的半登出；唯一冲突幂等放行不变，revoke_access_token_failed 键保留并升 log_error）；②foims-snmp 采集 walk 失败日志补底层错误详情——共享 helper walk_index_value_map（ports.rs）与 arp（if_name/vlan）、entity（sensor）、cdp、poe（2 处）共 7 处内联站点由 let-else 改 match 并以 format_snmp_error(e).log_string() 注入 error 字段，8 个 walk_failed 日志键（zh/en）文案追加 {{error}}，运维可区分"设备无此表"与"采集失败"；③upgrade/0.33/upgrade_0.33.0.sql 头部补回滚口径块：第 9 节删列与第 10 节删原始层数据不可逆、唯一完整回滚 = 恢复升级前备份（pg_dump -Fc/pg_restore 步骤与备份可读性验证建议），禁止半回滚 schema（0.33 应用按新 schema 编译，半回滚得不匹配结构）；④根 package.json 修正 lint 工具链：biome@^0.3.3（npm 同名无关旧包）→ @biomejs/biome 2.6.3、oxlint ^1.94.0 → 1.89.0（与 CI 钉版对齐），dependencies 改 devDependencies 精确版本，无引用的根 vue-tsc 删除（typecheck 归 frontend 工程）；按 upgrade-lint-tools.sh 三处联动机制对齐（ci.yml 为版本权威）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-auth 76 项 / foims-snmp 107 项单测全过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.0
2026112201431401
da-scripts/release_check.sh 环境净化修复（y+1）：注入式开发环境（AI agent 沙箱）向 LD_LIBRARY_PATH 注入自带 libstdc++，与系统 node 所需版本不匹配（GLIBCXX not found），导致发布检查 9 项中 4 项失败（vite build / Biome / Oxlint / build-pkgs 打包均依赖 node）。修复：main 入口统一 unset LD_LIBRARY_PATH（cargo/rustc/node 均已实测不依赖注入库；LD_PRELOAD 为沙箱自身机制不在清理范围），并在文件头差异注释记录第 3 条。连带处理：根 node_modules 修复重建（biome 2.6.3 / oxlint 1.89.0 与 ci.yml 钉版一致，fe_biome/fe_oxlint 恢复受控版本路径）。验证：release_check.sh 9/9 全过（前端依赖安装/构建/Biome/Oxlint、cargo fmt --check/clippy/test/build、deb/rpm/zip 打包），退出码 0。CI 侧无影响（无 LD_LIBRARY_PATH 注入）。

v0.93.1
2026112212083801
数据库版本升级策略改为大版本基准制（仅规则文档，z 段 +1）：AGENTS.md 中「自 0.24.0 起按中版本生成迁移 SQL」的旧规则重写为新策略——自 1.0.0 起，每个大版本初始版本（N.0.0）发布后其数据库状态固化为该大版本的迁移基准，该大版本周期内所有 N.x.y 版本的迁移 SQL 均基于 N.0.0 基准库累计生成，每个中版本 y 仍仅保留一份最新累计脚本，产物放 upgrade/N.0/（如 upgrade/1.0/）；特例：1.0.0 的基准数据库即当前 0.33.36 库结构，0.x 升级链终结于 upgrade/0.23/ ~ upgrade/0.33/（存量 0.x 部署先按旧链升到 0.33.36 再走 upgrade/1.0/），现有 0.x 目录保留为历史链不再新增；大版本边界：下一个大版本 (N+1).0.0 是最后一个基于 N.0.0 基准的版本（其自身迁移置于 upgrade/N.0/ 链尾），发布后其数据库固化为新基准，此后 (N+1).x.y 与 (N+2).0.0 的迁移都基于 (N+1).0.0，例：1.9.9 → 2.0.0 时 2.0.0 是最后一个基于 1.0.0 数据库的版本，后续 2.x.x 与 3.0.0 都基于 2.0.0；每次数据库修改仍需同步 foims-init 建表代码与 check.rs 校验清单的要求不变。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.2
2026112212184601
清理 web-archive（旧原生 JS 前端存档）删除后的文档残留（仅文档/注释/配置，z 段 +1）：AGENTS.md、README.md、README_EN.md、docs/code-style.md（4 处）、docs/CSS-style.md、docs/dev_version.md 头部规则、scripts/build-pkgs.sh、.github/workflows/ci.yml 与 release.yml 注释删除 web-archive/旧原生 JS 存档描述；.gitignore 删除 web-archive/.trae/ 与 .lighthouseci/ 条目，.oxlintrc.json ignorePatterns 与 biome.json files.includes 移除 web-archive 排除项；连带去除 dev_version.md 头部「旧 bump_static_version.sh/?v=/MODULE_VERSION 机制已废弃」历史说明与 code-style.md「词条占位符维持旧版」表述（改为「统一 `{{name}}` 写法」）；docs/dev_version_achived_20261030.md 为历史归档原样保留，build-pkgs.sh 中 /opt/foims 清理逻辑为在途升级功能保留。验证：biome check frontend、oxlint 通过，bash -n build-pkgs.sh 语法检查通过，全仓 grep（除归档文档）web-archive/原生 JS/legacyBridge 引用归零。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.3
2026112212450001
da-scripts/snmp_test.sh 实现头部声明的 -3/-2 用法并新增 -h 主机、-o OID 选项（仅开发测试脚本，z 段 +1）：原脚本无参数处理，固定依次执行 v3 与 v2c 两条 snmpget；改为 getopts 解析 -3/-2/-h/-o（选项串 32h:o:，-3/-2 为无值开关，任意顺序可组合），HOST/OID 缺省 localhost 与 1.3.6.1.2.1.1.1.0（sysDescr），命中 -3/-2 后 exec 对应 snmpget 透传退出码；无 -3/-2 或非法选项输出用法到 stderr 退出码 1；参数引用加双引号防分词。验证：sh -n 语法通过，-2/-3 各自带与不带 -h/-o 共 4 组调用均以正确参数执行 snmpget（本机无 snmpd 返回 Timeout 属预期），无参与 -x 均输出用法退出 1。无业务代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.4
2026112212522101
lint 工具链升级 biome 2.6.3→2.6.8、oxlint 1.89.0→1.94.0（仅开发工具链，z 段 +1）：走 da-scripts/upgrade-lint-tools.sh 升到 npm latest，四处引用点（ci.yml / 根 package.json devDependencies / biome.json $schema / code-style.md 命令示例）自动改写，探针验证 + biome check frontend（23 文件）+ oxlint（351 文件 0 告警，规则数 131→133 全过）全绿，新版无配置迁移提示未跑 migrate；升级过程中发现 release.yml 发布流水线 lint 门仍钉旧版本且不在升级脚本改写清单内（与「自动改全部引用点」承诺不符）——将 release.yml 纳入脚本第五引用点（header 清单 / rel_biome-rel_oxlint 提取 / check_consistency 五处一致性校验 / rewrite_pins 改写 / pins_all_equal / final_summary），release.yml 钉版同步 2.6.8/1.94.0，code-style.md 升级命令说明补 release.yml（四处→五处）。根 package.json 与其 lock 在 .gitignore /package* 范围内为本机工具链不入库，CI 用 frontend 工程 lockfile 不受影响。验证：bash -n 语法通过、--check 五处一致、biome/oxlint 全绿。无业务代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.5
2026112215562901
清理 OpenSSL 开发库过时描述（仅文档/注释，z 段 +1）：全仓 TLS 栈已统一 rustls（Cargo.lock 无 openssl/openssl-sys/native-tls，lettre 经 default-features=false + tokio1-rustls-tls 剔除 native-tls），README.md 与 README_EN.md 前置要求删除「OpenSSL 开发库 libssl-dev（邮件组件 native-tls 依赖）」条目（lock 内残留的 openssl-probe 为 rustls-native-certs 传递依赖，纯逻辑探测 CA 路径，不依赖 libssl）；ci.yml 与 release.yml 中 aarch64 原生 ARM runner 的注释理由同步修正——原「lettre 引入 native-tls/openssl-sys、交叉编译拿不到目标架构 libssl」已不成立，改为 build-pkgs.sh 按 dpkg --print-architecture 取架构、原生编译产物架构天然正确（全仓 TLS 统一 rustls 无 libssl 交叉链接问题），runner 安排本身不变。运行时 openssl 命令行工具依赖（build-pkgs.sh 安装时自签 nginx 证书、rpm Requires: openssl、config.toml.example openssl rand）非 libssl-dev 开发库，保持不变。验证：全仓 grep 确认文档与 CI 注释中 libssl-dev/native-tls 过时表述归零（仅 Cargo.toml 剔除说明与归档文档保留）。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.6
2026112215575701
CI 系统依赖移除 libssl-dev（ci.yml 与 release.yml 安装步骤，z 段 +1）：两工作流「安装系统依赖」apt-get 列表删除 libssl-dev——前置确认 Cargo.lock 无 openssl-sys/native-tls/aws-lc-rs（TLS 全链 rustls/ring，openssl-probe 为纯逻辑传递依赖不链接 libssl），libssl-dev 对主程序构建已无作用；注释同步修正为「build-essential/pkg-config/libpq-dev 为主程序构建依赖」并补记不需要 libssl-dev 的原因。验证：全仓 grep libssl-dev 归零，YAML 结构未动仅步骤内注释与命令行修改。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.7
2026112216004201
CI 系统依赖移除 libpq-dev（ci.yml 与 release.yml 安装步骤，z 段 +1）：前置验证 Cargo.lock 全文件不区分大小写无「pq」命中（无 pq-sys/libpq-sys），sqlx postgres feature 为 sqlx-postgres 纯 Rust 协议实现，两工作流无 psql/postgres service 使用，libpq-dev 提供的开发头文件与 pg_config 无消费者，对 CI 构建无作用；apt-get 列表删除 libpq-dev，注释主程序构建依赖收敛为 build-essential/pkg-config 并补记不需要 libpq-dev 的原因。至此 CI 系统依赖为 build-essential/pkg-config/lintian/rpm/zip。验证：全仓 grep libpq-dev 在构建命令中归零（仅注释说明与版本记录保留），YAML 结构未动。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.8
2026112216145201
清理依赖移除后的过度注释（ci.yml 与 release.yml，z 段 +1）：按「移除依赖即全局清理相关文本，注释不再强调不用某依赖」原则，删除 4 处括注性冗余说明——ci.yml/release.yml 安装依赖注释中「全仓 TLS 统一 rustls，Cargo.lock 无 openssl-sys 不需要 libssl-dev；sqlx postgres 纯 Rust 实现不需要 libpq-dev」与 ARM runner 注释中「全仓 TLS 统一 rustls，无 libssl 交叉链接问题」，注释回归「依赖清单 + 为何显式声明」本职；Cargo.toml lettre 的 default-features=false 说明保留（该 flag 缺省即静默带回 native-tls，属易混淆例外）。验证：工作流注释无「不需要 libssl-dev/不需要 libpq-dev/无 libssl」表述残留。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.9
2026112216195601
全局清理「已移除/不再依赖」式历史叙事注释（前后端 5 文件，z 段 +1）：①根 Cargo.toml 删除 rustls-pemfile「停止维护请勿使用」残留备注（该依赖早已不在依赖树，rustls-pki-types 已在用，防混淆例外不成立）；②foims-agent-service/Cargo.toml SNMP 域注释删除「域拆分后本 crate 不再依赖 foims-resource」历史叙事（依赖图在文件内自明）；③foims-resource/cable_link.rs 两处「不再依赖防删触发器 P0001（→500）」叙事简化为当前语义「缺失时返回 400」（触发器为在用机制，守护删除方向，与创建预检无关，原表述反而误导）；④foims-models/lib.rs 头注释删除「保持原 models 模块布局、serde 校验路径无需调整」重构叙事；⑤frontend system.css「卡片容器已移除」叙事改为当前语义「组间距由分组头部上边距承担」。甄别保留：兼容在途代码注释（config.rs interval_secs 旧键、pagination.rs data 旧键、备份/旧版数据格式处理、build-pkgs.sh /opt/foims 升级清理、config.toml 旧键指引）为活逻辑说明；lettre/reqwest default-features=false 理由属易混淆例外保留。验证：cargo fmt --check 通过、biome check frontend（23 文件）通过、cable_link.rs 无「不再」叙事残留。无代码/依赖变更，Cargo.toml 与 frontend/package.json 不联动

v0.93.10
2026112316585201
SNMP 采集慢与 VLAN 台账静默为空修复（foims-snmp，z 段 +1）：①新建 collect/walk.rs 统一表列 walk 实现——GETBULK max_repetitions 由库默认 25 降为 10（net-snmp 口径，规避华为 VRP 等设备对大重复数 GETBULK 直接丢包后 5s×4 重传白等），GETBULK 失败按错误类型降级 GETNEXT 逐条重试（原仅 LLDP 有此降级，timeout/Snmp/WalkAborted/MalformedResponse 可降级，认证类直接冒泡），失败告警注入底层错误详情；②ports.rs 端口采集 8 列（ifDescr/ifAdmin/ifOper/ifHighSpeed/ifSpeed/桥端口映射/dot1qPvid/VLAN 成员位图）由串行改同会话 tokio::join! 并发（耗时从 8×T 收敛到 ~T），各列自动获得 GETNEXT 降级（原 GETBULK 丢包即空表字段全 NULL），VLAN 成员位图聚合改为复用已收齐列不再二次 walk；③vlan.rs VLAN 台账名称/成员/untagged 三列改 walk_index_value_map_checked：walk 最终失败显式报错（handler 400 vlan_fetch_failed），不再静默落库空台账——「采集失败」与「设备无 Q-BRIDGE 返回空集」可区分，三列并发、BRIDGE 桥端口映射保持容错降级；④lldp.rs 删除本地 collect_varbinds/walk_collect/is_bulk_retryable 与 LLDP_WALK_MAX_REPETITIONS 常量（原样并入 walk.rs），5 表（ifName/lldpLocPort 3 列/lldpRemTable）并发收齐后仍按依赖顺序处理，降级语义不变；⑤entity/lag/poe/cdp 四模块 walk_index_value_map 引用改指向 walk.rs，自动获得降级与 10 重复口径。walk.rs 新增 is_bulk_retryable 单测。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-snmp 单测 109 项全过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.11
2026112509432701
SNMP 采集同步接口 504 修复（网关+采集双侧优化，z 段 +1）：背景——运行日志实测设备 10.155.85.1 对 VLAN 静态表 egress/untagged 两列连 GETBULK-10 也整轮超时（35s=4×5s 请求+3×5s 退避），降级 GETNEXT 后仍不可达，同步接口总耗时超 nginx /api/ 通用 proxy_read_timeout 60s 被网关以 504 截断（后端仍在运行，响应写回已断开连接）。①nginx（foims.conf 与 foims-dev.conf 同步）：新增正则 location 覆盖全部 SNMP 采集类同步端点（interfaces/sync-snmp、lldp/entities/vlans/cdp/lag/poe/macs 各 sync、snmp-info、snmp-ports），proxy_read_timeout 放宽至 5m，其余代理口径（h2c、缓冲、头透传）与通用 /api/ 一致；两份配置均以 nginx -t 校验通过（临时证书+高位端口替换后验证，仓库文件本身未动证书/端口）。②采集侧 walk.rs：新增 WALK_BUDGET_SECS=120 总预算——单列 walk（GETBULK 含重试+GETNEXT 降级全程）超预算即终止，健康设备数秒完成不受影响，故障设备不再无界拖时；新增 WalkError 枚举（Snmp/BudgetExceeded）及 into_snmp_error（预算超限按 server.snmp.error.timeout 超时文案上报）、log_detail（告警注入底层错误详情）；预算超限截断的部分数据不可信，一律按失败上报不返回。③lldp.rs collect_varbinds 改用 WalkError::into_snmp_error 归一错误类型。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-snmp 单测 109 项全过、nginx -t 两份配置通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动。遗留提示：10.155.85.1 的 Q-BRIDGE 表在两种遍历方式下均不可达，需运维侧手工 snmpwalk 验证（疑似固件/ACL/社区串索引权限问题），预算超限时前端将收到明确的超时报错而非 504

v0.93.12
2026112517364401
SNMP walk 降级链补「小重复数 GETBULK」中间级（foims-snmp，z 段 +1）：针对 10.155.85.1（华为 CE12812，VRP 8.180）以 v2c/团体字主机命令与 API 双侧复测定位——IF-MIB 五列、桥端口映射、dot1qPvid、LLDP、实体、ARP、LAG 在 GETBULK-10 下均秒级正常；dot1qVlanStaticEgressPorts/UntaggedPorts（每行约 72 字节位图）与 lldpRemTable（252 行长文本）在 GETBULK-10 下静默丢包（无响应无 tooBig，重传耗尽约 20-35s），而 GETBULK-2 与 GETNEXT 均秒级取回全量（LLDP-2 约 2.1s）——v0.93.11 的「两种遍历方式均不可达」结论已过时，实测 GETNEXT 可达。①walk.rs 新增 WALK_DEGRADED_REPETITIONS=2：walk_varbinds 降级链由「GETBULK-10 → GETNEXT」扩为「GETBULK-10 → GETBULK-2 → GETNEXT」，宽行位列先走小重复数 GETBULK（快于逐条 GETNEXT 且规避丢包），仍失败才降级 GETNEXT，认证类错误照旧直接冒泡；②debug.rs 调试 walk（原固定 bulk_walk-20，无降级，实测 VLAN egress 35s 返回 0 行）改为复用 walk_varbinds 统一降级链与 120s 预算，结果截断 MAX_WALK_ROWS=500 口径不变，WalkError 经 log_detail 归一为 400 失败（不再以 success 空数组掩盖丢包），debug.rs 删除本地 WALK_MAX_REPETITIONS=20 常量，walk.rs log_detail 改 pub(crate) 供其引用；③walk.rs 单测补充 WALK_DEGRADED_REPETITIONS=2 断言。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-snmp 单测通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.13
2026112518081201
SNMP walk 降级链补「阶段级预算」（foims-snmp，z 段 +1）：用户反馈 v0.93.12 后 LLDP 同步仍失败。前端排查结论——线上 nginx（/etc/nginx/conf.d/foims-dev.conf）同步端点已有 5m proxy_read_timeout、前端 axios 无请求超时、浏览器实测设备「核心」端口同步 419 端口 ~20s 全量成功（状态/速率/VLAN/端口类型全填充），前端与网关均非问题。API 复测定位真正遗留故障：lldp/sync 120s 返回 400 lldp_fetch_failed(server.snmp.error.timeout)，且 journal 无任何降级告警——多表并发下 CE12812 对 lldpRemTable 大重复数请求「慢而不死」（每请求重试 1-2 次才回包），Cr10 阶段既不报错也走不完，120s 总预算在首级直接耗尽，降级链推进不到小重复数级（vlans/sync 28 条 200 正常、lldp/sync 400）。修复：walk.rs 新增 WALK_STAGE_BUDGET_SECS=45（须大于单请求重传链最坏 35s=5s×4 次+3 间隔），两级 GETBULK 各以 tokio::time::timeout 包裹——超时归一为可重试（BulkStage::Retry，附「GETBULK-N 阶段超过 45s 未完成」告警详情）推进下一级，不可重试错误照旧 Fatal 冒泡；GETNEXT 兜底级不设阶段上限（受 120s 总预算约束）；walk_varbinds 重构为 BulkStage 枚举（Done/Retry/Fatal），总预算超限 map_err 改闭包显式 Box。验证：lldp/sync 200（28 条邻居，47s，日志见「GETBULK-10 阶段超过 45s」→降 Cr2 成功）；回归 vlans/sync 200（28 条，35s）、snmp-ports 200（419 端口，35s）、macs/sync 200、浏览器端到端端口同步 PASS；cargo fmt、workspace clippy -D warnings、foims-snmp 109 单测通过；新二进制已安装 /usr/bin/foims 并重启 foims.service（18:05）。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.14
2026112609202201
SNMP walk 提速至主机命令同级（foims-snmp，z 段 +1）：用户反馈修复后主机命令 2-5s 返回而前端拉取仍 30s+。定位：①问题列（Q-BRIDGE 位图/LLDP rem 表）每次采集都要先白等 Cr10 整段重传链（约 35s）才降级——设备对该列恒定丢包，代价每次重复；②lldp 冷采实测探针单请求能回包但整段 walk「慢而不死」磨满 45s 阶段预算才降级。修复（walk.rs）：①新增 GETBULK 能力探针 WALK_PROBE_TIMEOUT_SECS=6：整段 walk 前先以 client.get_bulk 单请求同参探测（响应体量与 walk 首请求一致，可准确预测丢包），探针 6s 无响应直接降 Cr2 采集，问题列不再白等 35s 重传链，探针中途取消经 async-snmp 请求注册随取消清理（send_and_recv 注释确认 cancelled request 不泄漏锁）；v1 无 GETBULK（client.version() 判定）跳过探针；②Cr10 阶段预算 WALK_STAGE_BUDGET_SECS 45→20s（「慢而不死」磨蹭提前放弃，被提前放弃只损失 Cr10 效率、正确性由下一级保证），lldp 冷采 47.9s→22.8s；③新增进程内降级记忆 WALK_DEGRADED_MEMORY（LazyLock<Mutex<HashMap>>，键「设备地址|OID」，walk_memory_hit/confirm/evict，PoisonError::into_inner 处理锁中毒）：Cr2 档成功写入记忆，TTL 30 分钟内同设备同 OID 直接从 Cr2 档开始采集跳过探针，Cr10 恢复成功或该档彻底失败均清除记忆；热采实测零降级告警。验证（10.155.85.1，新二进制 09:16 部署重启后 API 实测）：冷采 snmp-ports 6.2s/vlans 7.6s/lldp 22.8s，热采（记忆命中）snmp-ports 1.3s/vlans 0.4s/lldp 3.0s，与主机命令 2-5s 同级；数据完整 419 端口、port_type/vlan 各 315 填充；6 分钟窗口仅 3 条降级告警（全部来自冷采）；cargo fmt、workspace clippy -D warnings、foims-snmp 109 单测通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.15
2026112609341701
设备页 SNMP 版本区分 v1/v2c（frontend，z 段 +1）：用户问询 v2c 与 v1 采集方法差异并要求设备页区分、采集按指定协议通讯。差异确认：①协议栈不同——core/mod.rs build_auth 对 v1 用 Auth::v1 构造（S-4 既有设计，复用 v2c 会让 v1 选项形同虚设）；②遍历能力不同——v1 无 GETBULK（RFC 1157），walk.rs WalkOptions 默认 Auto 方法对 v1 自动 GETNEXT 逐条遍历，GETBULK 能力探针亦对 v1 跳过（client.version()==V1 判定）；③计数器位宽——v1 无法可靠读取 Counter64（ifHCInOctets 等），metrics.rs B2 设计已实现 64/32 位计数器共用与 use_hc 探测回落。采集链路本就使用设备指定版本通讯（devices.snmp_version 白名单 v1/v2c/v3 + DB CHECK + 应用层验证 + build_auth 分派），唯一缺口是前端 DeviceModal.vue 版本下拉仅「SNMPv1/v2c」合并项与 v3 两档，无法选纯 v1。修复：DeviceModal.vue 版本下拉拆为 SNMPv1/SNMPv2c/SNMPv3 三选项，团体字字段 v-show 条件 snmpVersion!=='v3' 天然覆盖 v1，测试连接请求 snmp_version 随表单值传递走 Auth::v1 链路。验证：npm run typecheck（vue-tsc 无错误，沙箱内需 env -u LD_LIBRARY_PATH 运行 node）、npm run build 通过，产物部署 /usr/share/foims/web，浏览器实测设备编辑弹窗三选项齐全、选 v1 显示团体名且隐藏 v3 字段、无布局断裂（未保存变更）。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.93.16
2026112609371801
设备页 SNMP 版本选项文案精简（frontend，z 段 +1）：用户要求下拉选项去掉「SNMP」前缀，DeviceModal.vue 版本下拉选项由 SNMPv1/SNMPv2c/SNMPv3 改为 v1/v2c/v3（option value 不变，纯展示文案）。验证：npm run build 通过，产物部署 /usr/share/foims/web。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.0
2026112609561901
SNMP 汇聚弹窗采集反馈与加载圈动画修复（frontend，y 段 +1）：用户反馈两点——①端口子页页脚「从SNMP获取端口」有「获取中...」状态反馈，其余采集按钮没有，要求补齐并加计时；②硬件清单/LLDP 等等待页的加载圈不动。修复：①根因为主入口（main.ts）从未定义 @keyframes spin，device-modals.css 的 .spinner 引用的 spin 关键帧仅存在于 init.css（独立 init 入口），主应用加载圈静止——关键帧改独立命名 device-spinner-spin 定义进 device-modals.css（同时覆盖 CableLinkModal/LocateModal 复用 .spinner 的场景）；②新建 composables/useSyncTimer.ts（syncing + elapsed 秒级计时 + label(idle,running)/run(task) 包装，防重入 + onBeforeUnmount 清理），接入 SNMP 汇聚弹窗 8 个子页：UnifiedDevicePortsModal 页脚按钮显示「获取中... Ns」且冲突决策后的逐端口提交阶段同样计时（此前该阶段无任何禁用/反馈），Entity/Lldp/Vlan/Cdp/Lag/Poe 页脚「从SNMP同步」按钮统一显示「同步中... Ns」+禁用（Lldp 此前连禁用都没有），空态图标按钮一并走 run() 防重入，ArpModal（无页脚）与各页等待页文案追加已耗时秒数；i18n zh/en 新增 common.syncing。验证：npm run typecheck、npm run build、npx oxlint（348 文件 0 警告）通过（沙箱无 biome 二进制）。y 段 +1，frontend/package.json 0.1.94→0.1.95 联动，Cargo.toml 不动

v0.94.1
2026112611240601
运行日志空态布局修复（frontend，z 段 +1）：用户反馈运行日志页签无日志时布局样式异常。根因——860ff46b 将运行日志从终端窗格改为表格布局后，空态仅渲染一行 empty-row 表格空行，而 .live-scroll 窗格锁定一屏高、tables.css 的 .table-container > .data-table { flex: 1 } 令表格随窗格拉伸：浏览器把剩余高度按行分配（表头行同步虚胖），空行文本既不水平居中（模板用了全局不存在的 .text-center 类）也落不到垂直居中位置，孤行悬在大片空白上方。修复（LogsPage.vue）：①空态（liveLogs 为空或筛选后 visibleLogs 为空）不再渲染表格，改渲染 .live-empty 居中占位卡片（flex:1 占满窗格剩余高度、水平垂直居中、白底圆角阴影与其他页签表格卡片一致，标题取 logs.live_empty/logs.live_filter_empty，连接中附加 live_empty_hint），删除依赖浏览器行高分配的 empty-row 空行与失效的 .text-center 引用；②#runtime-logs-table 覆盖为 flex: 0 0 auto 不随窗格拉伸，行高保持自然、剩余空间数据尾部留白（与 main-content.css 对分页表格「表格保持自然行高」的既有原则对齐，顺带修掉少量日志时行高被摊薄虚胖的问题），有日志/多日志滚动、sticky 表头吸附均不受影响；③watch(visibleLogs) 为空时恢复 livePinned，避免清空后空窗格上残留「回到最新」悬浮按钮。验证：Chrome for Testing 158 headless 对空态/筛选空态/少量日志/大量日志四种状态截图比对（空态卡片居中、行高自然、滚动与吸附正常）；npm run typecheck（vue-tsc）通过、biome check frontend 通过（沙箱 node GLIBC 损坏，vite build 经 Windows node 依赖平台 native binding 无法完成，本次以 vue-tsc 同源 SFC 编译校验替代）。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.2
2026112618062301
运行日志锁屏溢出修复（frontend，z 段 +1）：用户同时反馈「SSE 状态被破坏」与「登录日志分页异常」。经 headless Chrome 实测（Chrome for Testing 158 直连 dev nginx 部署版，覆盖 1440×900/1024×768/900×700 视口）：两项均无法复现——①SSE：日志页状态指示（绿点+已连接）、清空后空态提示、页签切换断开/重连（run:C/log:D/ope:D/run:C）、成功登录产生新日志后 event:notify → 自动刷新（空→114 行）、设备页「实时推送已连接」、仪表盘「实时」全部正常；②登录日志分页：67/87 条记录时正确渲染 50/页分页条（共 N 条，第 1/2 页），点第 2 页正确加载 17/37 条且序号从 51 连续，sticky 贴底不遮挡末行，后端 /api/logs/login 分页参数亦正确（total/total_pages/items 对应）。实测发现的真实缺陷是锁屏布局溢出：reset.css 只清了 * { padding: 0 } 未清 margin，body 保留 UA 默认 8px 外边距（兼作全站四周留白），叠加 main-content.css 的 .main-content { min-height: 100vh }，把 #logs.runtime-fill（height: 100dvh）整体顶出视口 16px——运行日志页签恒现页面级滚动条、侧栏底部「退出登录」按钮被裁切，页面内滚动 16px 后工具栏贴边。修复：①LogsPage.vue 的 #logs.runtime-fill 高度改 calc(100dvh - 16px)（扣除 body 上下外边距）；②main-content.css 新增 .main-content:has(> .content-section.active.runtime-fill) { min-height: 0 } 解除主容器最小高度。验证：npm run typecheck、npm run build 通过（沙箱 LD_LIBRARY_PATH 污染经清空后 WSL node 22 恢复，vite build 正常），biome check frontend 通过；构建产物部署 /usr/share/foims/web 后 headless Chrome 实测 scrollH 900=视口高、pageScrollbar=false、侧栏底部完整可见，SSE 与分页回归项全部通过。测试插入的 login_logs 分页数据已清理。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.3
2026112712263001
SSE 连接状态刷新迟到修复（frontend，z 段 +1）：用户澄清「SSE 真实故障」为——每次刷新页面后连接状态需过几秒才正确显示。nginx 访问日志实锤根因（11:46:05-06 Firefox 会话）：刷新页面时会话已过期，新页面首批 API（auth/me、page-timeout、logs/live、logs/run）全部 401 → 前端 401 拦截器调 POST /api/auth/refresh 恢复会话 → fetch 类请求立即重发成功（毫秒级），但 EventSource 不走 fetch 拦截器，401 后只能按浏览器默认约 3s 的自动重连节奏恢复——日志页运行日志状态因此迟到数秒（期间显示误导性的「未连接」）。修复三处：①api/client.ts 的 refreshToken() 成功后派发 window 事件 foims:session-restored；②composables/useLiveLogs.ts 监听该信号，未连接时立即 close+open 重建通知流（毫秒级重连替代 3s 等待）；③composables/useLiveAgents.ts 同样接入（summaryChannels 通道补记 scope 字段，恢复时重建所有未连接的摘要通道；useLiveDevicePorts 同步处理并保留上一帧明细防弹窗闪空）。附带体验修正：LogsPage.vue 连接状态改三态——EventSource 已发起未收到 open/error 时显示「连接中…」（琥珀色呼吸点，i18n zh/en 新增 logs.live_connecting），不再把建连过渡期误显示为故障态「未连接」。验证：npm run typecheck、npm run build、biome check frontend 通过；headless Chrome（Chrome for Testing 158）实测刷新后状态元素 85ms 出现且三态渲染正确。部署待用户执行 fpak.sh（沙箱策略拦截 /usr/share/foims/web 写入）；另注：vite dev/preview 代理（http-proxy）对 SSE 200 流式响应头不上报，开发态经 dev server 访问时连接状态同样会停在「连接中」，生产 nginx 路径不受影响。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.3
2026112709240901
SNMP sysDescr 截断上限放宽与解析顺序修正（foims-agent-service，z 段 +1）：用户见 WARN「SNMP 采集文本超列宽已截断: 原长度 177 字符，保留前 128 字符」问询是否数据库字段问题。定位：日志出自 foims-snmp truncate_to_column_width（入库前主动截断，非 DB 报错），177 字符与整点触发吻合华为设备 sysDescr 典型长度；真正问题不在库——monitored_hosts 的 os 列建表即 TEXT 无列宽约束，snmp_poll.rs 的 MAX_OS_LEN=128 是从 agent 上报路径 ingest.rs 的业务校验口径（超限拒绝）照搬的「列宽截断」错位，对 sysDescr（实测可达 200+ 字符）属无意义丢数据，且截断先于 parse_linux_sysdescr 执行、arch 取自末尾 token，Linux uname 串超 128 字符时内核/架构解析丢失。修复（snmp_poll.rs）：①MAX_OS_LEN 128→512（TEXT 列入库兜底上限，sysDescr 正常不再触发截断告警），注释说明 os 不对齐 ingest 口径的原因；②kernel/arch 解析改用原始 info.os 先于 os 截断执行。entity/cdp 等 VARCHAR(128) 列的截断为真实列宽防御不动；ipmi_poll 同一 TEXT 列的 128 上限错位本次未动（用户指定仅改 SNMP 路径）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-agent-service 102 单测通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.4
2026112709270801
IPMI 路径 os 截断上限对齐 SNMP 口径（foims-agent-service，z 段 +1）：v0.94.3 的遗留项，用户要求一并修复。ipmi_poll.rs 的 MAX_OS_LEN=128 与 snmp_poll 同样错位——os 写 monitored_hosts.os（TEXT 列无列宽约束），128 是从 ingest 上报路径业务校验口径照搬的「列宽截断」错位。修复：MAX_OS_LEN 128→512（与 snmp_poll 的 MAX_OS_LEN 同值，入库兜底上限），常量注释同步说明 os 不对齐 ingest 口径的原因；IPMI 路径 os 取 BMC vendor_label（实测数十字符）无解析顺序问题，仅放宽上限即可。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-agent-service 102 + foims-ipmi 12 单测通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.5
2026112713073801
SNMP 冷采提速与 LAG 成员归属跨厂商适配（foims-snmp，z 段 +1）：用户反馈 LLDP 拉取 23s 仍慢、聚合口拉取数据不完整需验证。实测与根因（测试设备华为 CE12812，SNMP v2c）：①LLDP——journalctl 实锤 lldpRemTable 在 Cr10 档「慢而不死」（每请求重传 1-2 次才推进），GETBULK-10 阶段磨满 20s 阶段预算被砍后才降 Cr2 重走全表（约 2.5s），冷采 20+3≈23s；降级记忆 TTL 30min 内热点 3.4s，即慢代价全在冷采白等的 20s。修复 walk.rs：新增 WALK_STALL_SECS=6 单请求 stall 中止——GETBULK 阶段内单请求超 6s（略大于单请求超时 5s、小于重传链首个重试间隔结束点）无任何响应即合成 Timeout 返回，阶段立刻降 Cr2，不再磨满 20s 预算；GETNEXT 兜底档不启用 stall（兜底必须允许慢响应推进到底）；实测冷采 23s→11.0s，热采 3.1s，26 条邻居一致。②LAG——经 /api/agents/debug/snmp 对设备裸 walk 实锤华为 CE 非标实现：标准 dot3adAggPortEntry（1.2.840.10006.300.43.1.1.1.1.13）整表 0 行且连探针都静默丢包；成员行实际挂在 dot3adAggTable（…1.2.1.1.13，原代码 OID，注释误标为标准注册位置），列 12/13 值=所属聚合口 ifIndex，未附加成员以 2147483647（0x7FFFFFFF）哨兵上报。Eth-Trunk40 成员为空属设备真实状态（10GE1/11/0/40+10GE2/11/0/40 已配入聚合组 AdminKey=41、admin up，但 LACP 未附加），非采集丢数据。修复 lag.rs：成员归属改标准 portEntry.13 优先（Cisco/H3C 等标准实现恢复正确性——原 OID 在标准设备上会取到聚合口行的 CollectorMaxDelay 造成错配）、空表回退华为变体列，过滤 0/2147483647 哨兵值；新增标准列「确认空表」进程内记忆（TTL 6h，walk_index_value_map_checked 区分空表与采集失败，失败不记忆）跳过华为机每次白付的 6s 探针等待。实测 LAG 冷 7.2s（一次性确认）→ 热 1.0s（优于原 1.5s），Eth-Trunk7 两成员一致。验证：cargo clippy workspace --all-targets -D warnings、foims-snmp 110 单测（新增哨兵过滤用例）通过，release 构建部署 /usr/bin/foims 重启实测。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.6
2026112717062501
SNMP 厂商私有采集库 profile 化（foims-snmp，z 段 +1）：用户提出采集 OID 硬编码问题——每新增私有 OID 都要改代码重编译。方案（用户确认）：仅 vendor/mibs.rs 的 CPU/内存/温度三族私有 OID 库改数据驱动，台账层 collect/*.rs（LLDP/LAG/VLAN 等有表关联与怪癖语义）与 Generic 公共回退链留代码。实现：①新增 vendor/profiles.rs（serde 解析 + LazyLock 进程级注册表）与 vendor/profiles_default.toml（内置默认，include_str! 编译期嵌入，cisco/huawei/h3c 三家 OID 与怪癖注释原样迁入，mibs.rs 删除）；②运行时按 foims_common::config::CONFIG_PATHS 同口径读 /etc/foims/vendor_profiles.toml（开发环境回退当前目录 vendor_profiles.toml），文件条目整体优先（探测期最先尝试：OS id 精确匹配 → sysObjectID 最长前缀兜底，可覆盖内置同 id 条目或为识别-only 品牌挂接采集库），随后 LibreNMS os_discovery 规则、内置默认条目（仅 OS id，等价原 oid_set 静态表）、公共链，配置条目探测为空不阻断；③schema：[[profile]] id 必填 + 可选 sysobjectid_prefixes，cpu 列整数百分比 OID，mem kind=pool(name 可选/used/free)|entity(usage + size_mega(MB)/size_bytes 可选)，temp 列 unit=celsius(默认)|milli；条目内单条 OID/单位无效仅告警丢弃不致命，文件缺失/顶层解析失败回退内置默认，改文件+重启零编译生效；④VendorOidSet/VendorMemOids fn 指针表删除，VendorMib 收敛为纯识别规则（community/mod.rs、builtin.rs 与生成脚本 gen_vendor_community.py 同步去掉 oid_set 字段），live/profile.rs 探测层改 owned VendorProfile（profile_cpu_sources/profile_temp_sources/discover_profile_mem 复用原探测实现）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、foims-snmp 115 单测（新增 profiles 解析/最长前缀匹配/同 id 覆盖/非法条目降级用例）通过；release 部署 /usr/bin/foims 重启后启动日志实锤「SNMP 厂商 profile 配置加载: 3 条（/etc/foims/vendor_profiles.toml）」，临时探针（走服务自身配置/解密链路）实测华为 CE12812：vendor=huawei、cpu_sources=534、temp_sources=40、采样 cpu=16.0%/temp=39.0℃/mem_total≈14.7GB，探针与 /etc 影子文件（与内置默认相同，留之会在后续升级遮蔽新默认）已清理。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.94.7
2026112810580501
SNMP 模块重构方案文档（docs，z 段 +1）：用户要求结合前序分析（一份配置能否同时做识别+采集、同品牌不同型号/年份 OID 差异的 LibreNMS 处理方式、复杂 PHP 采集的可配置化边界）产出可落地的重构方案。新增 docs/SNMP模块重构方案.md：①现状盘点——四套采集来源（/etc vendor_profiles.toml、os_discovery.rs 404 条生成物、profiles_default.toml 三家、live/profile.rs 公共 MIB 回退）与识别侧 808 条规则/29 条 KIND_BY_OS 的分层事实，列 P1~P7 问题清单（识别仅返回字符串导致三次查表、优先级写死、同品牌多 OS 无继承、秒级与 5 分钟两套口径、型号差异靠隐式回退、MAX_DISCOVERY_TEMP_RULES 硬编码、表达能力弱于上游 YAML）；②问题一结论「逻辑统一可以、物理单文件不建议」，给六条理由（来源与生命周期不同、体积、校验强度、失败模式、部署权限、升级冲突）；③问题二拆解 LibreNMS 五层机制（多 OS id 深前缀、group 品牌族继承、每 OS 一份 os_discovery YAML、Shared PHP 回退链、运行期按有无数据动态回退）并附 Cisco CEM→CMP→CPM、Huawei MB/字节双列、H3C entity class 过滤等证据；④问题三按规模统计（302 个 PHP 类 42587 行、177 个直接 SnmpQuery、67 个自定义 discovery/poll、70 处 user_func）给出可配置化/不可配置化边界与三条判据，结论为有界 DSL + 编译期注册的代码逃生口；⑤目标架构 OsProfile{id,group,match,collect,origin} + id→group→generic 三级解析 + inherit/replace/disable + 生成物/内置补丁/现场覆盖三层合并 + schema v2 草案与 when/skip_values/divisor 字段表；⑥模块边界表、阶段 0~5 实施计划、测试计划、R1~R7 风险对策、整体验收标准与两个附录。仅文档改动，Cargo.toml 与 frontend/package.json 不联动

v0.94.8
2026112811254501
SNMP 模块重构方案按新前提重写（docs，z 段 +1）：用户追加三条前提——①接受破坏性变更，不要求平滑过渡，目标是逻辑清晰简洁；②不再合并上游 LibreNMS 配置文件，短期用现有存量数据、大后期自行维护；③LibreNMS 中能抽象为配置的一律配置化，不能抽象的复杂逻辑改造吸收。据此重写 docs/SNMP模块重构方案.md：①删除上一版「生成物+内置补丁+现场覆盖」三层合并与 Origin 优先级，改为「内置自维护 TOML + 极简现场覆盖」两层，同 id 整条替换、enabled=false 删除、不做字段级合并（附录 B 说明整条替换优于字段合并的三条理由）；②删除阶段 0 快照平滑过渡，改为一次性导入 + 一次性切换，Step1 模型/注册表骨架、Step2 一次性导入脚本（导入后归档不维护）、Step3 识别切换、Step4 采集切换、Step5 复杂逻辑吸收、Step6 清理；③删除 gen_vendor_community.py / gen_vendor_discovery.py 上游同步链，808 条识别规则与 404 条采集规则一次性并入 vendor/profiles/*.toml（一品牌一文件 + mod.rs 显式 include_str! 清单）；④配置化范围从 CPU/内存/温度扩到存储、全类型传感器、设备信息、行过滤、阈值、状态映射、when 条件（型号/版本/前缀/前置 OID），解释器限定 Column/Table/Scalar/Indexed/Filter/Transform 六原语 + custom 逃生口；⑤新增代码吸收清单（entity-physical/transceivers/device state/vlan 等用 Rust 重写语义而非翻译 PHP）与明确不做清单（无线/BGP/OSPF/VRF/applications/SLA/NAC/QoS）；⑥新增破坏性变更清单（配置路径与格式、identify 返回类型、VendorKind 删除、五个旧文件与两个脚本删除、MAX_DISCOVERY_TEMP_RULES 删除）、snmp_unknown_devices 未知设备发现表替代上游同步覆盖、设备金标 fixtures 测试方案、R1~R8 风险与十一条验收标准。仅文档改动，Cargo.toml 与 frontend/package.json 不联动

v0.94.9
2026112816000001
SNMP 重构合并修复与实时消费方迁移（foims-snmp/foims-agent-service，z 段 +1）：合并远程重构分支 Dev-vue3（97a84da6 厂商识别与采集重构、多厂商 TOML profile）后收尾。①识别/注册表修复——vendor/model.rs BuildError 补 Debug derive（测试 unwrap 编译失败）、vendor/identify.rs 测试辅助函数返回类型对齐 profile.id: String；②一次性导入数据与校验冲突收敛——LibreNMS 上游 29 组 sysobjectid 前缀完全重复（旧代码同长时内置规则先遍历胜出、社区死规则不生效，属上游常态），registry.rs 校验从 panic 降级为启动告警，identify.rs tie_break 最终并列从 id 字典序改为注册表顺序先声明者优先（FILES 顺序与旧内置优先遍历序一致，精确吸收旧裁决语义）；③profile 数据修补——h3c.toml 拆分描述词（comware=「comware,h3c」、h3c-brand=「3com」，使「H3C Comware Software」走 comware OS 级识别）、community-d-f.toml fortigate 补 descr_keywords（fortigate/fortinet，旧规则本无描述词按前缀识别）；④聚合语义细化——identify() 双通道聚合新增同品牌包含关系判定：前缀命中与描述词命中 brand 相同（如华为深前缀 yunshan + 「Huawei」描述词 → huawei-brand）时视为包含而非冲突，前缀更具体者胜出；跨品牌冲突仍描述词胜出（11 + comware → H3C）；⑤消费方迁移——foims-agent-service live_poll.rs/live_api.rs 改用 LiveSnapshot.brand 字符串与 DeviceProfile.identity.profile.brand（VendorKind 已随重构删除，API 载荷 LiveSummaryRow.vendor 仍为字符串不变形，无需再生成 TS 类型）；⑥测试修正——registry 语义矩阵测试 [[profile.collect.temp]] 数组表笔误改单表、generic CPU 链断言改 UcdCpuCounters、前缀重复用例补 GROUP_TEMPLATE 模板、juniper 识别-only 断言改为公共链兜底非空、replace 用例改为首候选 OID 断言、model.rs 正则非法样例换「([a」（新版 regex 已支持 (?<name>x)）。验证：cargo test -p foims-snmp 110 单测通过、workspace clippy --release --all-targets -D warnings 通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.95.0
2026112900502101
SNMP 模块重构落地 Step5/Step6 收尾（foims-snmp/foims-agent-service/foims-init/foims-resource，y 段 +1，破坏性变更已接受）：按 docs/SNMP模块重构方案.md 完成剩余两步。①Step5 复杂逻辑吸收——collect/{arp,cdp,entity,lag,lldp,poe,ports,vlan}.rs 平移 collect/topology/（逻辑不变，8 个消费方导入路径同步更新：foims-resource device 域 8 文件、foims-snmp handlers.rs）；§7「collect/metrics.rs 拆解」完成——流量部分平移 collect/topology/traffic.rs（IfaceCounters/NetRate/collect_nets/iface_rate_bps/walk_all/表列解析与状态文本纯函数 + 2 单测随迁），metrics.rs 收敛为趋势编排层（差值状态 SnmpState、read_resources 资源胶水、UCD swap/load/cores 辅助、链路翻动/重启检测、上报 JSON 合成），依赖方向保持 metrics→traffic 单向（collect_nets 签名改为注入上一轮状态切片 prev_ts+prev_ifaces，不再耦合 SnmpState）；collect_nets/walk_all 改 pub(crate) 供 core/reader.rs 与 live/collector.rs 复用；方案偏差记录：transceiver.rs/device_state.rs 不新建（光模块/电源风扇状态当前无数据消费方，按 §4.5 不背无对应设备的能力，待有消费需求按 §4.3 吸收清单落地，topology/mod.rs 已注明）。②Step6 清理——新增 snmp_unknown_devices 未知设备登记表（foims-init 建表模块+mod.rs 注册+check.rs 表清单/列清单；sys_object_id VARCHAR(255)/sys_descr TEXT 默认空串规避 UNIQUE 下 NULL 互异语义，(sys_object_id,sys_descr) 唯一约束，first/last_seen+hit_count，last_seen DESC 索引），foims-snmp 新增 unknown.rs record_if_unknown（识别未命中 generic 兜底时后台旁路 upsert，tokio::spawn best-effort 失败仅 warn；登记点收敛趋势轮询 snmp_poll.rs——5 分钟覆盖全部已配置设备、实时路径为其子集，避免双路径重复登记）；docs/监控采集与通知模块架构.md §2.1/§2.4 同步（识别注册表+resource 解释器+topology 平移新数据流、落表补 snmp_unknown_devices、补 §6.5 配置化指引）。③前置修复——foims-resource 编译报「queries overflow the depth limit」（sync_lldp_from_snmp async fn body 布局计算深度 130>默认 128，sqlx 宏+泛型 handler 嵌套随重构加深），按编译器建议 lib.rs 加 #![recursion_limit="256"]；resource/cpu.rs 修复 clippy cloned_ref_to_slice_refs。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp 109 单测通过、cargo check --workspace --all-targets 通过；API 载荷 LiveSummaryRow.vendor 字段名/类型未变（值改由 brand 填充），TS 生成物与前端无需变更。版本联动：Cargo.toml 0.33.36→0.33.37、foims-snmp 0.1.20、foims-agent-service 0.1.41、foims-init/foims-resource 0.1.25

v0.96.0
2026112912000001
SNMP 模块重构审计问题全量修复（foims-snmp/foims-init，y 段 +1）：依据 docs/SNMP模块重构审计报告.md 逐项修复。①P0-1 内存池候选角色下标错位——compute_pool 原按 4 元 roles 全量下标访问仅含已声明角色的 values，92 条 pool 候选取数失败/错位（generic UCD 内存、used+free/total+free/total+used 形状必失败）；三处调用方改为构造与 roles 等长的 values（未声明角色占位 None），补三种形状 + 含名称 + 零总量单测。②P0-2 ENTITY-SENSOR 表基——resource/sensors.rs SENSOR_TABLE 由 99.7 修正为 RFC 3433 表基 1.3.6.1.2.1.99.1.1（entry .1 由 col_oid 拼接），并修正 collect/topology/entity.rs:246 同类多一弧（原 12 弧，MIB/debug/mib.rs/LibreNMS EntitySensorMib 均为 11 弧）；补 OID 前缀断言。③P1-1 趋势温度——metrics.rs read_resources 增加 reader.temp()，以 kind="temp" 合并进 sensors（同标签去重），305 个仅声明 temp 的 profile 温度恢复。④P1-2 正则双重转义——纠正 community-g-i.toml hiveos-wireless、community-d-f.toml edgecos、community-p-r.toml ruckuswireless-unleashed 三条 `\\w/\\d/\\.`；新增注册表全量正则「可编译且无双重反斜杠」单测。⑤P1-3 未迁移规则追溯——审计报告补附录，列出 21 个未迁移 OS/96 条规则（cpu5/mem4/temp87）及原因（19 零证据 + ecosdn/linux 无识别规则）。⑥P1-4 范围与 VLAN——VLAN 补厂商回退：Q-BRIDGE 无数据时依次回退华为 HUAWEI-L2VLAN-MIB（hwL2VlanDescr）与 Cisco CISCO-VTP-MIB（vtpVlanName），补纯函数单测；transceivers 与设备状态（电源/风扇/HA/堆叠）正式移出本期 §4.3 范围（方案与 topology/mod.rs 偏差记录同步）。⑦P2——dlink 内存候选恢复 Percent→Pool、arbos 恢复 Percent×2→PercentTotal×2；to_celsius 允许 0/负温，仅剔除 >200、-127、raw=-1000000000 哨兵；ENTITY-SENSOR 定向分支缓存并应用 kind（不再硬编码 Temperature、尊重 filter）；传感器补 name（resource 解释器与台账 entity.rs 均 join entPhysicalName）；traffic MAX_NET_IFACES 24→128。⑧P3——registry/identify 注释 29→30 与并列裁决口径纠正；删除不可运行的 gen_vendor_community.py/gen_vendor_discovery.py，import-os-profiles.py 归档 da-scripts/archive/；identify 采集计划缺失与 live/profile 探测 OID 解析失败改错误日志/跳过（不再 panic）；snmp_unknown_devices 新增 evidence_key（objectID 优先、否则归一化 sysDescr）唯一键替代 (sys_object_id,sys_descr)，消除易变描述导致的表膨胀（foims-init 建表与 check.rs 列清单同步）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp（115 项）全通过。版本联动：Cargo.toml 0.33.37→0.33.38（y 段）、foims-snmp 0.1.21、foims-init 0.1.26；前端与 API 载荷未变，package.json/TS 生成物不联动

v0.96.1
2026112912300001
SNMP 辅助脚本清理与文档注释修正（da-scripts/docs，z 段 +1）：删除不再使用的 SNMP 辅助脚本——gen_vendor_rule_draft.py（产出的 Rust VendorRule 草稿格式已被 TOML profile 取代，且其引用的 docs/SNMP厂商MIB识别与绑定方案.md 已删除）、snmp_test.sh（手工 snmpget 测试脚本，含硬编码测试口令，无任何调用方）；一次性导入脚本 import-os-profiles.py 按方案 §7 保留在 da-scripts/archive/ 并修正其用法路径。同步修正陈旧引用：foims-snmp/Cargo.toml 的 toml 依赖注释（vendor/profiles.rs → 内置 vendor/profiles/*.toml + /etc/foims/snmp-profiles.d 现场覆盖）、vendor/mod.rs 测试注释（「导入自 community/」→「LibreNMS 上游导入」）、docs/SNMP模块重构方案.md Step2 路径（da-scripts/archive/import-os-profiles.py）。仅脚本/注释/文档改动，未动代码逻辑；cargo fmt 保持通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.96.2
2026112902154101
清理早期过渡兼容/回退逻辑（foims-common/foims-auth/frontend/src，z 段 +1）：全局审计「兼容/回退/过渡/旧版/遗留」标记，仅清理已确认无消费方或与现行契约不符的死分支，保留历史数据容错与真实运行时兜底。①后端 foims-common validation_errors_to_message 删除「非 server. 前缀历史消息包装 reason」死分支（全仓 validate 消息均经 message= 声明为 server.* key；validator 0.21 的 code-only 消息 message 为 None，走默认 key），同步删除对应单测与未使用的 msg 导入；②foims-auth JwtClaims.remember_me 文档纠正为「Option 区分 access 令牌不携带 claim 与 refresh 令牌显式取值，存量 refresh 缺省按非持久会话处理」，删除已不存在的「token_duration>=86400 启发式」陈旧描述（逻辑不变）；③前端删除与现行后端契约不符的响应双形态解析——SubnetUsageModal 的 /ip 仅分页 items（删 data/裸数组分支）、visualization 的 macs/lldp 仅裸数组（删 {items} 分支，并移除与 resultArray 完全重复的 resultList，DeviceDetailPanel 改用 resultArray）、DeviceModal 的 rooms/workstations/cabinets/positions 仅分页（删数组分支）与 device-templates 仅裸数组（删 {items} 分支）、ScheduledTaskModal 的 /networks 仅分页、NotificationTab 的 listUsersForPicker 仅分页；④i18n normalizeLeaf 删除语言包中不存在的数组节点分支（`{{x}}`→`{x}` 与 @|$ 转义仍保留，因 zh/en JSON 仍使用双花括号占位）；⑤修正 src/system/config.rs 保存 agent 段时「空令牌沿用磁盘值」的误导注释——现行前端保存表单本就不回传 enrollment_token，逻辑保留。⑥评估后保留（非过渡兼容）：config 恢复对缺 snmp.live 旧备份的沿用、单帧 AgentReport 上报、raw_metrics 缺字段 serde 默认、历史 emoji/旧日志文案渲染、机位未挂机柜按房间回退、6 段 cron 回填（后端仍接受 5/6 段）、CableLinkModal 选项归一（options 裸数组与 interfaces/patch-panels 分页确为两种真实形态）、layout/data-management 的 re-export（crate 内实际引用）。验证：cargo fmt --check、workspace clippy --release --all-targets -D warnings、cargo test -p foims-common validation、npm run typecheck、npm run build、biome check、oxlint 均通过。仅 dev_version z+1，frontend/package.json 0.1.95→0.1.96，Cargo.toml 不联动

v0.96.3
2026112902220801
按「当前版本不考虑历史数据容错」清理存量兼容（src/crates/frontend，z 段 +1）：撤销上一轮评估后保留的历史数据容忍分支，历史数据缺失/旧格式一律按无效处理。①配置恢复——删除「旧版备份缺 snmp.live 时沿用磁盘值」兜底，备份缺该段即按 None 落盘（src/system/config.rs）；②SNMP 趋势状态——SnmpState 及嵌套 IfaceCounters 移除全部 #[serde(default)]，缺字段的反序列化直接失败并被 load_snmp_state 丢弃（首轮不出差值指标），单测改为「完整解析成功、缺字段 is_err」（foims-snmp collect/metrics.rs）；③组织图标——OrgIcon 删除历史 emoji 纯文本分支，未知/空 key 统一回退默认 SVG，orgConfig 删除非字符串原样回显与 emoji 说明；④日志与通知文案——translateServerKey 仅翻译 server.* key（非 key 返回空串，不再回显历史原文）、translateNotificationContent 仅解析 {"key","params"}（解析失败/无 key 返回空串，不再展示历史纯文本）、TaskLogsModal.detailText 仅接受对象载荷（删除字符串分支）、ScheduledTasksTab.translateTaskMessage 去掉字符串兜底且 lastResultText 仅识别 success/failed；⑤foims-notify in_site 文档去掉「历史纯文本原样展示」。保留项说明：6 段 cron 回填不是历史兼容——main.rs 系统任务本身以 6 段（含秒）注册；机位未挂机柜按房间回退是当前 cabinet_id 可空模型；CableLinkModal 双形态来自两类真实端点。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp 状态反序列化、npm run typecheck、npm run build、oxlint 均通过。仅 dev_version z+1，frontend/package.json 0.1.96→0.1.97，Cargo.toml 不联动

v0.97.0
2026112913000001
系统通知管理 SNMP Trap 接收通道改版（仅前端，y 段 +1）：v1/v2c 团体名与 v3 USM 用户的新增/编辑由卡片行内输入改为弹窗（新增 SnmpTrapChannelModal.vue，kind 切换团体名单字段与 v3 用户名/认证/加密协议密码，协议清单与行结构抽到 snmpTrap.ts 共用），原「v3 USM 用户」表格更名为「接收通道」并新增版本列（v1/v2c / v3），合并展示团体名与 USM 用户：团体名行仅密码列承载团体字、其余列留空；表格改为只读展示 + 行内编辑/删除，新增入口拆为「添加 v1/v2c 团体名」「添加 v3 用户」；校验（空值/重复/密码必填与 8 字符下限/加密需认证）随弹窗执行，保存时团体名直接取数组（原逗号串拆分逻辑删除）；system.css 表容器更名 .snmp-trap-channels-container 并重排 7 列宽度与操作列横排样式。验证：npm run typecheck/build、biome check、oxlint 均通过。仅 dev_version y+1，frontend/package.json 0.1.97→0.1.98，Cargo.toml 不联动

v0.97.0
2026112822050601
SNMP Trap 接收通道布局与交互优化（仅前端，y 段 +1）：两个新增按钮（添加 v1/v2c 团体名/添加 v3 用户）合并为单个「新增」按钮并移至通道表表头末列（th-inline-action），接收通道标题行不再放按钮；版本（v1/v2c、v3）改到 SnmpTrapChannelModal 弹窗内下拉选择（编辑时锁定为行类型），弹窗标题统一为新增/编辑接收通道；v1/v2c 行新增用户名配置（表格用户名列展示，仅前端草稿态存储不提交后端、刷新后清空），团体名保持显示在认证密码列；确认回传 TrapChannelResult 增加 kind/username 字段、卡片侧 communities 改为 communityRows（community+username）结构、保存时仅取 community 映射；i18n zh/en 删除 add_community/edit_community/add_user/edit_user 四键、新增 add_channel/add_channel_title/edit_channel_title/username_frontend_only；system.css 删除仅此处使用的 .section-title-actions 规则。验证：npm run typecheck/build、biome、oxlint（27 文件 0 警告）均通过。y 段 +1，frontend/package.json 0.1.98→0.1.99 联动，Cargo.toml 不动

v0.98.0
2026112822221801
v1/v2c 团体字备注名落盘与通道表全列居中（前后端混合，y 段 +1）：确认 snmp.trap.communities 本就支持多团体字白名单（Vec，任意多个 v1/v2c 团体字同时生效，空列表拒绝全部 v1/v2c），在此之上把 v1/v2c 用户名从前端草稿态升级为持久化备注——foims-common 新增 SnmpTrapCommunity{community, username}（username serde default 空串），SnmpTrapConfig.communities 由 Vec<String> 改为 Vec<SnmpTrapCommunity>（config.toml 示例同步 [[snmp.trap.communities]] 表数组格式与注释，仓库 config.toml 为空列表不受影响，破坏性变更按 v1.0.0 前口径直接切换）；foims-agent-service trap.rs 接收器构建改取条目内 community 字段，备注名不参与接收鉴权；前端 SnmpTrapCard 加载/保存载荷改为 {community, username} 对象数组（保存时 trim、空团体字行过滤），SnmpTrapChannelModal/snmpTrap.ts 注释与占位文案同步（i18n 键 username_frontend_only 改 username_remark「备注名（可选，不参与接收鉴权）」zh/en）；system.css 通道表 th/td 全列 text-align center、操作列 flex justify-content center 保持按钮居中横排。验证：cargo fmt、clippy -p foims-common -p foims-agent-service --all-targets -D warnings、foims-agent-service 102 单测、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.38→0.33.39、frontend/package.json 0.1.99→0.2.0（c 段 99 进位归零）联动

v0.99.0
2026112915000001
SNMP Trap 与 Agent 服务配置 DB 化及热重载（前后端混合，功能优化 y 段 +1）：新增 foims-agent-service config_store（system_configs 的 snmp_trap/config、agent_service/config 与 agent_service/enrollment_token 三处，USM 密码与注册令牌 AES-GCM 密文落库、回显掩码、空密码不参与还原；首次启动从 config.toml 一次性导入旧段，此后 DB 为唯一事实源）与 reload_status（disabled/ok/pending_retry + effective_bind 只读快照）；foims-common 新增 ConfigNotifier（watch 计数唤醒）与 Config::validate_runtime（文件+DB 合并后校验监听地址/端口，Config::load 不再校验两段）；Trap 改为监督任务（指纹分级：仅 cooldown_secs 变化不重建、白名单/USM/端点/开关变化重建；端点变化先绑新再关旧，同端点先关后建，失败保留最后可用监听并按 30 秒有界重试）；Agent QUIC 接收改为监督任务（仅 enabled/bind_addr/port 重建 endpoint，证书物料首次需要时准备）；离线倍数与两层保留期改由执行器运行时读共享配置，系统任务 config 不再承载派生值；系统配置 GET/PUT、备份/恢复、令牌查看/重生成全部改走 DB，写文件时剥离 [snmp.trap]/[agent] 段；GET 注入 effective_bind/reload_status，前端两张卡片展示实际监听与重载状态并删除「需重启」提示；config.toml.example 移除两段示例，i18n zh/en 增删对应日志与提示键（令牌一次性导入单独记日志）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-common -p foims-agent-service、npm run typecheck/build、biome、oxlint 均通过。y 段 +1，Cargo.toml 0.33.39→0.33.40、foims-common 0.3.24→0.3.25、foims-agent-service 0.1.41→0.1.42、frontend/package.json 0.2.0→0.2.1 联动

v0.99.1
2026112911285901
IP 资源模块拆分与重复逻辑收敛（foims-resource，z 段 +1，纯重构行为不变）：ip.rs（2024 行）按职责拆为 ip/ 子目录——list（列表过滤与设备视角查询）、assign（单条新增/自动分配）、available（可用地址枚举）、mac_sync（ARP 观测同步/判活/陈旧翻转）、ip_change（IP 移动检测与通知）、pull（拉取入口与默认配置）、batch（批量新增），mod.rs 仅做声明与 re-export，lib.rs 与路由注册零改动。去重：create_device_ip 与 auto_assign_ip 的网卡解析抽 resolve_device_interface、INSERT interface_ips 抽 insert_active_ip + map_ip_insert_error（保留各自 409 文案）、网段摘要查询上提 helpers::fetch_network_summary 供单条与批量共用、sync_switch_macs 内两处 NOT EXISTS 条件更新合并 write_interface_mac。sync_switch_macs 由 333 行步骤化为 load_arp_observations/deactivate_unobserved/apply_interface_mac（主函数约 165 行），事务顺序（空观测回滚后事务外通知、detect_ip_changes 早返回前执行）不变。文档同步 docs/监控采集与通知模块架构.md 与 docs/kes_poc_checklist.md 中的 ip.rs 路径/行号。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-resource（50 项）、gen-ts-types 无漂移。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.99.2
2026112911432901
其余 1300+ 行文件拆分（主 crate + foims-models + foims-resource + foims-agent-service，z 段 +1，纯重构行为不变）：沿用 ip.rs 的「同名目录 + mod.rs 声明/re-export + 兄弟内部项 pub(super)」模式，对外路径与 API 名保持透明。src/system/config.rs（1443 行）拆为 config/：runtime（启动时刻）、store（配置读写/落盘校验助手）、basic（系统信息/配置读写/初始化关闭/备份恢复）、enrollment（注册令牌）、timeout（会话与页面超时）、language、recipients、smtp、webhook、password_policy、dashboard。foims-models models/device.rs（1400 行）拆为 device/：nic、interface、snmp、template、entity、create、update，测试按主题拆 tests_interface/tests_device。foims-resource room.rs（1337 行）拆为 room/：record（读模型/查询构建器）、list、create、detail、update、delete、networks、sync、validators（子模块私有，避免与 ip::list 的 glob 重导出歧义）。foims-agent-service alert_episode.rs（1318 行）拆为 alert_episode/：consts、state（纯状态机）、model（行映射/文案）、runtime（评估主流程）、persist（落库/刷盘/兜底扫描）、message、tests。SQL 文本、事务边界、i18n/日志键与路由签名均未改动；文档同步 docs/监控采集与通知模块架构.md、docs/SNMP-Trap与Agent服务配置DB化及热重载设计.md、docs/kes_poc_checklist.md 中的旧路径/行号。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-models（321）、-p foims-resource（50）、-p foims-agent-service（108）、gen-ts-types 无漂移。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.99.3
2026112912203301
全局模块可见性统一（纯重构，z 段 +1，不联动 Cargo.toml / frontend/package.json）：按“拆分目录只做实现细节、对外路径透明”的原则，将仅做全量 re-export 的拆分目录子模块统一改为私有 mod——src/system/config/（11 项）、foims-models models/device/（7 项）、foims-resource ip/（7 项）与 device/（13 项）、foims-init handlers/（4 项）；room/alert_episode 此前已私有。配套把 4 处 crate::device::host_monitor::sync_snmp_host_ip 调用点改走已再导出的 crate::device::sync_snmp_host_ip，并同步 lib.rs 递归上限注释。保留 pub mod 的目录均为真实公开 API 树（如 foims-snmp collect/、src/log::forwarding、models/ 的各模型文件、system::services），其子模块路径被跨模块按路径引用，不做改动。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-models -p foims-resource -p foims-init、gen-ts-types 无漂移

v0.99.4
2026120122045001
修复房间编辑无法新增网段（后端 bug 修复，z 段 +1，不联动 Cargo.toml / frontend/package.json）：foims-resource room/update.rs 的解绑子网前存量 IP 校验误用 PG 的 `!= ANY` 操作符——其语义是「与数组中任一元素不等」而非「不在数组内」，房间仅绑定一个网段时设备 IP 恰好等于该网段使校验恒通过；一旦在房间编辑中追加第二个网段，保留列表变为 [旧, 新]，存量设备 IP 与新网段不等即被误判为「属于将被移除的子网」，报「该房间内仍有 N 个设备 IP 属于将被移除的子网」400，导致已被设备使用的网段所在房间无法再新增网段（任何房间保存均被拒）。修正为 `!= ALL`（subnet_id 不在保留列表内，与 mac_sync.rs 判活既有口径一致），并补注释说明两个操作符语义差异防止回归；同步排查全仓其余 `!= ANY` 用点，foims-visualization layout.rs 两处（工位/机柜布局幽灵行清理）虽同模式但「先删全部再回填保留项」最终态等价、不影响功能，保持不动。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-resource（50）。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.100.0
2026120123045201
删除拦截由单行 toast 升级为多层关联资源模态框（前后端混合，y 段 +1）：后端新增 5 个删除预检端点 GET /api/resources/{rooms|cabinets|networks|network-regions|organizations}/{id}/dependencies，返回关联资源依赖树（DependencyNode{kind,count,items}/DependencyItem{name,children}，foims-common 新增 dependencies 模块承载共享类型与 10 条明细抽样上限，空数组=可直接删；拦截口径与各自 DELETE 的事务内检查一致：房间→机柜(机位/设备计数)/工位(设备计数)/信息点/直挂设备、机柜→机位(设备计数)/被线路引用配线架、网段→IP 明细(IP @ 设备名)/绑定房间、网络区域→网段、组织节点→子组织/房间/员工；预检为只读建议，删除事务内计数兜底保留防并发绕过）。前端新增 DeleteBlockedModal.vue（依赖树展示：类型标签统一复用 logs.resource_types 命名、明细附下一层占用计数、抽样不足总数时提示），ResourcesPage 与 OrganizationPage 删除按钮改走 guardDelete 预检——有依赖弹拦截框（不给必败确认按钮）、无依赖或预检失败回退原确认框（失败回退必要：最终删除仍由服务端兜底）；api/resources.ts 新增 fetchDeleteDependencies；i18n zh/en 新增 dependency.* 与 logs.resource_types.patch_panel/interface_ip、server.dependencies.retrieved；gen-ts-types 再生成 DependencyNode/DependencyItem；顺手修复 useLiveAgents.ts 详情通道会话恢复回调与全局摘要通道回调同名遮蔽（oxlint no-shadow 报错，内层改名 handleDetailSessionRestored，行为不变）（.cargo/config.toml 在工作区缺失，本次以 TS_RS_EXPORT_DIR=frontend/src/types/api/generated TS_RS_LARGE_INT=number 环境变量等价复现，存量生成物零漂移）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-common export_bindings、npm run typecheck/build、gen-ts-types 无漂移均通过。y 段 +1，Cargo.toml 0.33.40→0.33.41、frontend/package.json 0.2.1→0.2.2、foims-common 0.3.25→0.3.26、foims-resource 0.1.25→0.1.26、foims-organization 0.1.5→0.1.6 联动

v0.100.1
2026120201002201
SNMP 二轮审计遗留项收尾（重构/清理，z 段 +1，不联动 Cargo.toml / frontend/package.json）：①OID/常量收口——cdp 本地端口名改 core::oids::if_descr()，unknown 判定改用 vendor::registry::GENERIC_ID，metrics 温度契约词提 SENSOR_KIND_TEMP，VLAN 1..=4094 提 VLAN_ID_MIN/MAX（vlan/ports 共用），traffic 环回 ifType 24 提 IF_TYPE_SOFTWARE_LOOPBACK；lib.rs 移除无下游的 SwitchConfigError/get_device_ip_address 导出，metrics re-export 收窄为仅 net_sums；②varbind_text 签名由 &VarBind 改 &Value，删除 device/storage/sensors/mem 五处 VarBind::new 假包裹；③事件通知元数据（should_notify/正文 key/参数构造）合并为单张 EVENT_NOTIFY_META 表，新增关键事件只改一处；④handlers 九字段 req.or(db) 合并改由 core::build_probe_params 共享构造（设备分支复用 to_snmp_params_async 的凭据解密与默认口径）；⑤walk.rs 新增 walk_pair_value_map，cdp/poe（含功率列）/entity 三处列 walk 收敛到统一 walk_varbinds（获得探针/降级/预算能力）；⑥cpu/temp/sensors 三处 exec_column 收敛为 resource/mod.rs 的 exec_value_column 统一骨架（定向 GET/全量 walk/标量 GET/空态判定/skip 过滤单点维护）；⑦get_device_ip_address 下沉 foims_common::db::device_probe_ip，SNMP/IPMI 两域共用（IPMI 顺带补 id tiebreaker），移除两 crate 的本地副本与导出；⑧SnmpReader::walk 返回 Result 区分「空集」与「采集失败」（Client 实现改走 walk_varbinds，失败/截断返回 Err；walk_single_arc 保留容错版供辅助列，新增 walk_single_arc_checked 供主值列与内存 usage/percent，失败以 CandidateFailure::Error 中止该族，消除稀疏表静默丢行）；顺手修正两处与新口径不符的旧断言（mib name_of 最长前缀、sysinfo 内核版本跳过样本）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp/foims-common/foims-ipmi（117+）

v0.100.2
2026120201450001
SNMP 模块三轮独立审计全量修复（后端 bug/性能/重构，z 段 +1，不联动 Cargo.toml / frontend/package.json）：①实时采集兜底收敛——live/collector fetch 仅在 v1 + NoSuchName 时逐 OID 回退，其余错误按分块失败计，避免离线设备每块退化成 20 次串行超时拖垮采样节拍与退避判定；②ARP/FDB 采集改走 walk_varbinds（获得 GETBULK 探针/Cr2 降级/总预算），IPv4 ARP 实例弧长由 >=14 收紧为 base+5=15，避免非标准编码误取 ifIndex；③资源解释器——IndexCache 新增 get_for（一次加锁内比对比克隆，消除每候选整族深拷贝）、get_rows 按 MAX_OIDS_PER_REQUEST 分块并发、mem 实体/百分比主列尊重 indexed、池角色列批量 GET、定向采样 Invalid 也丢弃失效缓存；④ENTITY-SENSOR 行名写入 RowMeta::Sensor 缓存，定向采样不再每轮全表 walk entPhysicalName；⑤walk 新增 Cr10 可用正向记忆（TTL 600s，健康设备跳过每列探针 RTT）并为降级/正向记忆表加容量上限惰性清理（lag 空表记忆同口径）；⑥拓扑/指标并发化——entity 11 列、传感器 6 列、cdp 6 列、poe 5 列、traffic ifTable/ifXTable、metrics swap/load/cores/流量、端口探测 5 列均改 tokio::join；⑦Family::index 显式映射替代运行期线性查找 + unwrap_or(0)，补 index 与 ALL_FAMILIES 对齐单测；⑧事件——抑制查询按本轮事件类型收窄、站内通知改 foims-notify 新增 create_notifications_batch 单语句批量插入、未知设备邮件/Webhook 抽独立函数；⑨识别 descr_profile 结果按 sysDescr 缓存（注册表冻结，容量 512），避免每轮数百 profile 全量与正则重扫；⑩常量收口——UCD swap/laLoad/hrProcessorLoad 入 core::oids，cdp/poe/entity-sensor 列 OID 走 column_oid，MAX_NET_IFACES 更名 MAX_TREND_IFACES，temp 注释校正。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp（118）、-p foims-notify 均通过；仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.100.3
2026120202100001
SNMP 模块二轮审计 H-1~H-4 修复（后端 bug/性能，z 段 +1，不联动 Cargo.toml / frontend/package.json）：①H-1 varbind 按 OID 反查——async-snmp 明确不保证响应与请求位置对应，resource::get_rows、mem 池定向采样、cpu UCD 计数器采集全部改为按响应 OID 查找实例键，消除 storage（Size/Used 双列）、内存池多角色、CPU 六计数器在非合规代理重排时的读数错配；顺带以 OID 定位替代下标写入，消除计数器响应超出 6 行时的越界 panic；②H-2 主列失败可见——sensors 的 Type/Value 与 storage 的 Type/Units/Size/Used 改用 walk_single_arc_checked，采集失败以 CandidateFailure::Error 中止该族，不再被容错 walk 伪装成空表/无效值静默换候选，辅助列（Scale/Precision/Status/Descr/Name）保持容错；③H-3 抑制键口径统一——事件抑制键的 interface 与入库同口径截断到 EVENT_INTERFACE_MAX_CHARS(100)，消除超宽接口名每轮与库中截断值不相等导致的重复落库；④H-4 缓存零拷贝——IndexCache 行缓存改存 Arc<FamilySelection>，命中候选取用仅克隆 Arc（O(1)），消除实时路径每族每秒整族 BTreeMap 深拷贝。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-snmp（118）、-p foims-notify（23）均通过

v0.101.0
2026120516000001
两份 Rust 审计报告全量整改（前后端混合，功能优化与缺陷修复，y 段 +1）：认证域新增首因素后短期 challenge（邮箱/密码/LDAP/SSO），第二因素成功后才消费并支持失败重试，SSO 不再依赖已消费 code/state；用户名/邮箱统一 trim+lower 与表达式唯一索引，外部首登按约束分流，末位管理员更新/删除/到期禁用共用咨询锁，密码历史在事务内校验；组织/设备/网络/区域/房间等更新模型统一缺省/null/有值三态，DeviceUpdate 补 template_id，机位实行一位一机并加部分唯一索引，U 位触发器与父资源删除加父行锁；IP 非法过滤返回 400、批量逐条 SAVEPOINT、MAC 同设备冲突与空观测保护；限流公式/原子占桶、pgpass 转义、IPv6 URL、密钥权限与原子配置写入；任务调度统一 session advisory lock、croner 计算与启动 fail-fast；Agent 指标按桶接受乱序/同秒数据、提交后入聚合器、批量 flush、滚降不再依赖清理后的 max(id)，episode 按指标串行化并批量回写通知 ID；邮件失败不再阻断 Webhook，IPMI 凭据逐项合并、非法算法拒绝、电源未知不再伪装关机、SDR 不可读/截断显式处理；数据导入连接/线缆键含端口与端点方向、组织模板继承与根路径对齐、引用 DB 错误透传、导出 CSV/ZIP 分批临时文件与 pg_dump 直写文件；可视化反向端口整体规范化、自动发现不再删除导入连线、节点冲突忽略、布局锁房间；task_logs 纳入清理并补时间索引，新增 ARP 复合索引，init 索引唯一性分类校验、列完整性检查与数据库操作互斥；SNMP 复用传感器/CPU/名称采集、主值列 checked、清理死 profile 元数据与旧导出，收敛错误层/re-export/DTO。验证：cargo fmt、workspace clippy --all-targets -D warnings、cargo test --workspace 全部通过；TS 类型重新生成，npm run typecheck/build、biome check、oxlint 通过。数据库变更见 upgrade/1.0/audit-remediation.sql；当前环境无 PostgreSQL/Docker 权限，DDL 与并发时序未做真实数据库集成验证，导出名称上下文与导入逐行 upsert 仍有规模优化空间。Cargo.toml 0.33.41→0.33.42、frontend/package.json 0.2.2→0.3.0；各改动 crate 版本按本次发布统一递增。
v0.100.4
2026120210452801
恢复 SNMP Trap 配置热重载并修复编译错误（前后端混合，bug 修复 z 段 +1）：工作区遗留的「重构 SNMP Trap 服务，移除配置重载逻辑」提交未完成——trap.rs 被改为启动一次性装配（enabled=false 不启动）、配置保存后需重启生效，与 v0.99.0 确立的「Trap/Agent 配置 DB 化 + 热重载」方向相悖，且删除 Config::validate_runtime、ConfigNotifier、SnmpTrap*/AgentConfig 的 PartialEq 后未同步调用方，workspace 编译失败（E0599×2、E0432、E0369）。本次恢复：①trap.rs 回退为监督任务实现（共享槽读期望配置 + 变更信号，TrapRebuildKey 指纹分级——仅 cooldown_secs 变化不重建、白名单/USM/端点/开关变化重建；端点变化先绑新再关旧、同端点先关后建，失败保留最后可用监听并按 30 秒有界重试，冷却窗口每包从共享槽实时读取），含「重建指纹_仅冷却窗口变化不触发重建」单测；②foims-common 恢复 ConfigNotifier 与四处 PartialEq derive，validate_runtime 恢复并纳入 Config::load 末尾统一调用（补回文件加载期的 bind_addr 非空校验，DB 合并后由 config_store::load_into 再次校验同口径，config_store::load_effective 的 pool=None 分支删除与 load() 重复的防御校验）；③main.rs/app_state.rs 装配代码与监督任务签名本就吻合无需改动；④i18n 恢复被误删的在用键——en.yml 补 snmp_trap_reload_failed/config_db_load_failed/config_imported_from_file/report_rebuild_failed/report_stopped 与 enrollment_token_* DB 语义文案，删除无引用的 snmp_trap_bind_failed/enrollment_token_write_failed/report_disabled/report_enabling/report_server_failed；⑤前端 SnmpTrapCard.vue 回退为展示实际监听与重载状态（保存成功后 invalidateQueries 自动刷新），删除「需重启」toast，zh/en json 恢复 agent_service 与 snmp_trap 两段的 effective_bind/reload_ok/reload_disabled/reload_pending_retry（agent 卡片展示被同批误删一并找回）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-common -p foims-agent-service（263）、npm run typecheck/build（pak.sh 全量部署脚本）、生产环境重启后 UDP 162 监听确认（ss -nulp）均通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.100.5
2026120211190601
Trap/Agent 配置模块审计修复（配置错位 + 冗余清理，z 段 +1，不联动 Cargo.toml / frontend/package.json）：①config.toml.example 配置错位——846252d0 把 v0.99.0 已移除的 [snmp.trap]/[agent] 两段示例加了回来，且注释描述废弃旧机制（「enabled 默认 true」与实际 default false 不符、注册令牌「写回本文件」已改为加密写库、USM 密码「明文保存」已改为密文落库），误导管理员改文件调参（文件段仅一次性导入，此后 DB 唯一事实源）；重新移除两段并留注释说明迁移口径；②掩码还原双重执行——update_system_config 与恢复配置路径先按 DB 现值还原 trap 密码，save_trap 内部又还原一次（第二次幂等 no-op），删除两处调用方冗余还原，save_trap 成为唯一还原点（掩码传入→返回还原后明文回填共享槽）；③删除无调用方的死代码 load_trap/load_agent（read_trap/read_agent 已覆盖）。验证：cargo fmt、workspace clippy --release --all-targets -D warnings、cargo test -p foims-agent-service -p foims-common（263）均通过。仅 dev_version z+1，Cargo.toml 与 frontend/package.json 不联动

v0.101.0
2026120504090901
前端侧栏二级导航与系统信息页有限改造（功能优化，y 段 +1）：新增 config/subNavigation.ts 统一资源/可视化/日志/系统四组子项清单，MainShell 按 demo 落地可展开分组、子项圆点与选中高亮，保留原有 lime 主色、彩色一级图标、无顶栏布局、64px 收起宽度及移动端抽屉；useSubTabs 增加侧栏当前项登记和跨页一次性切换请求，同页切换、跨页跳转、浏览器前进/后退、localStorage 记忆与既有 query 深链保持同步，可视化继续使用非 query 画布切换并避免挂载前触发 onSwitch。系统信息页改为版本/数据库/时间/证书概览、真实连接池指标、CA 与最近到期证书摘要，复用 ServicesCard 的真实服务状态与既有运维操作，关于区保留作者、联系方式和开源清单并增加系统配置快捷入口；不加入无真实接口的 CPU、磁盘、更新检查、诊断包或许可证功能。清理已删除许可占位对应的无用样式与 i18n 文案，i18n zh/en 各 2964 键对齐。验证：npm run typecheck、npm run build、Node 24 执行 selfcheck:viz（几何 34 项、视图模型 12 项）、biome check frontend、oxlint frontend/src（355 文件 0 警告 0 错误）、git diff --check 通过；真实 Vue 应用 + API mock 浏览器回归覆盖 6 个资源子项、logs runtime 跨页切换、后退恢复、机柜画布、64px 收起及点击展开、系统信息与刷新、移动端抽屉，无 pageerror。frontend/package.json 0.2.2→0.3.0、package-lock 根版本同步；仅前端修改，Cargo.toml 不变

v0.102.0
2026120604355201
前端按 nextcloud-style-demo.html 全量视觉重构（界面与交互优化，y 段 +1）：迁移蓝色主色、浅深主题、本地 WebP 壁纸、玻璃表面、表单/表格/卡片/徽章/弹窗/反馈 token，三个 MPA 入口共享主题与壁纸偏好并防止首屏闪烁；主外壳改为固定顶栏 + 壁纸工作区 + 玻璃侧栏，原侧栏底部用户、语言、改密、退出与收起功能全部迁移至顶栏右侧，新增主题/壁纸开关，保留 RBAC、二级导航、移动端抽屉与焦点陷阱。新增面包屑和页面动作 Teleport 出口，主业务页移除页面级大标题/说明，新增、刷新等页面级操作迁移至页头，筛选、行内操作和画布工具保留原上下文；登录、忘记密码、2FA、初始化向导、系统七子页、组织/日志/仪表盘/Agent 及可视化专业组件统一适配，不引入 demo 假数据。弹窗统一 teleport 至 body 并改为视口内弹性高度，修复主面板滤镜导致 fixed 遮罩包含块偏移及顶栏覆盖问题，补齐 LogDetailsModal Escape 注册和 ChangePasswordModal 弹窗栈；修正移动端语言按钮换行、分页信息挤压、系统空表过度撑高。i18n zh/en 各 2972 键对齐。验证：npm run typecheck/build 通过（三入口与两张壁纸均产出），Node 24 可视化几何 34 项、视图模型 12 项通过，biome check frontend、oxlint frontend/src、git diff --check 通过；24 个主路由 390/768px 无整页横向溢出/无 pageerror，1440px 无明显近白残留，顶栏主题/壁纸/语言/改密/收起及移动抽屉回归通过，用户/线路/设备/SNMP 端口汇聚/证书/任务日志/拓扑连接/删除确认弹窗完成视口与滚动测量，三个真实画布经侧栏切换及自动绘制 mock 保存验证，登录校验/密码显隐/忘记密码和初始化前进后退通过；CDP 模拟 reduced-motion/reduced-transparency 后动画降级且 backdrop-filter 为 none，键盘 focus-visible 清晰。独立审查指出的移动端壁纸入口、最近到期过滤、登录/初始化壁纸无障碍名称和深色机位文字对比均已修复；复审发现的深色画布 tooltip 改为固定白字，浅色主色调整为 #006fa8、hover #005b87（白字按钮 5.47:1，主色对浅背景 >=4.97:1）；深色分页/登录/初始化实心 hover 改用 #005b87（白字 7.38:1），浅色主色选中面改不透明 #eaf4fa、hover #e1eef6（主色文字分别 4.90/4.63:1），消除壁纸透显导致的组织标签对比不足。未改后端、Cargo 或生成 API 类型，未新增运行时依赖。frontend/package.json 0.3.0→0.4.0、package-lock 根版本同步；仅前端及版本记录修改

v0.103.0
2026120611072201
前端第二轮界面优化（仅前端，功能优化 y 段 +1）：①可视化三画布（工位/机柜/全局）把自动绘制、保存布局、删除布局、创建连接、自动发现、自动布局等页面级按钮迁入 PageHeader 的 PageActions，与面包屑同处一行，工具栏仅保留筛选 select、连接模式、保存瞬时提示与缩放控件（缩放靠右），删除工具栏内页面级按钮与对应 flex-end 规则；②主机监控将状态筛选改为表头内嵌 select、主机名列内嵌 ThSearch，新增 400ms 防抖搜索（值变化重置页码），实时连接状态前移至 PageActions 首项，删除页签顶部工具栏；③操作日志搜索框迁入 PageActions（500ms 防抖与 action 查询参数不变），运行日志把级别筛选 chips 保留在表格卡片头、连接状态/暂停提示/关键字过滤/暂停继续/清空全部上移至 PageActions，删除 .live-toolbar/.live-actions 及其重复样式；④系统七页签所有卡片内表单行统一两栏（含会话设置的页超时/公共 URL），删除三栏、四栏阶梯与 form-row-2col 重复规则，≤768px 回落单列，保留系统信息概览、信息池、cron 等非输入框网格；系统用户/定时任务列表分页取消 auto 外边距，紧贴列表卡片；⑤确认全站唯一分页组件 Pagination.vue（13 处调用：日志×3、资源×6、IP、用户、SNMP 事件、Agent），样式类与「表格下方/卡片内」位置统一。验证：npm run typecheck/build 通过；biome check frontend、oxlint frontend/src（358 文件 0 警告 0 错误）、git diff --check 通过；Playwright + API mock 实测可视化三画布页头按钮数 2/3/3 且工具栏按钮 0、主机监控状态筛选/表头搜索/实时状态入页头、操作日志搜索触发 `action=admin` 查询、运行日志级别条在表格前且状态与操作入页头、系统七页签表单列数均为 2（390px 单列）、资源与用户分页均在表格下方，1440/390px 无 pageerror；未改后端、Cargo 或生成 API 类型，未新增依赖。frontend/package.json 0.4.0→0.5.0、package-lock 根版本同步；Cargo.toml 不联动

v0.104.0
2026120612005001
前端第三轮界面优化（仅前端，功能优化 y 段 +1）：①组织管理把全部展开/收起与搜索框迁入 PageHeader 的 PageActions，删除组织树顶部工具栏；组织树与模板层级引导线改为按子节点绘制，末级子节点线条只画到行中心（树 23px、模板 21px），不再越过最后一行；②可视化三画布的机构/房间筛选、连线模式、缩放控件与页面级动作全部并入页头操作区，删除全部 .toolbar 与移动端工具栏规则；③运行日志级别筛选由表格上方 chips 改到表头「级别」单元格内的 select，删除 .live-filter-bar/.live-levels/.live-chip 等样式；④系统-数据管理-Agent 配置「使用公共 URL 作为上报地址」由复选框改为滑块开关（.form-switch，保持原 v-model 与保存逻辑）；⑤系统-定时任务在「创建任务」左侧新增「内置任务」按钮与弹窗，主表仅展示用户任务，内置任务在弹窗内只读展示并保留立即执行/查看日志；⑥用户管理页头新增「密码策略」按钮与 PasswordPolicyModal，安全页签的密码策略卡片整体迁入弹窗并从安全页移除；⑦系统信息页由「4 张统计卡 + 数据库池 + 证书 + 服务 + 关于」改为原型四项面板：版本与运行、采集与接入服务（含证书摘要与服务操作）、存储与资源、许可与支持，删除重复的版本/数据库/证书/关于展示及对应 info-stat/info-about 样式。验证：npm run typecheck/build 通过；biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；Playwright + API mock 实测组织页头含搜索且树/模板末级线高 23px/21px、可视化三画布工具栏 0（工位 2 钮 3 选、机柜 3 钮 3 选、全局 4 钮 2 选）、运行日志表头级别 select 存在且页头状态保留、Agent 开关 appearance=none 40×22、定时任务主表 1 行且弹窗 2 行、用户页头密码策略弹窗可开且安全页策略控件为 0、系统信息恰为四项面板且无旧概览卡，390px 各页 doc==innerWidth 无横向溢出、无 pageerror。未改后端、Cargo 或生成 API 类型，未新增依赖；selfcheck:viz 因本机 Node 22 不含 TypeScript strip 支持无法执行（可视化算法未改动）。frontend/package.json 0.5.0→0.6.0、package-lock 根版本同步；Cargo.toml 不联动

v0.104.1
20261206130353
前端上一轮偏差修复（缺陷修复 z 段 +1）：①组织树与模板层级引导线恢复原连续样式，并在同级最后一项行中心增加向右弯折的收尾（组织树竖线 23px + 横线 8px，模板 21px + 16px），不再越过最后一行；②Agent 配置「使用公共 URL 作为上报地址」开关移到描述文字之后，保持原 v-model 与保存逻辑；③系统信息页按原型四项内容落地：版本与运行（当前版本、构建提交、运行时长、服务地址、数据库、Redis）、采集与接入服务（Agent 服务、SNMP Trap、站点 CA、mTLS、在线 Agent、实时连接）、存储与资源（CPU/内存/系统磁盘、备份目录、最近备份）、许可与支持（授权方式、设备数量、技术支持、开源组件/系统配置入口）；删除与系统配置重复的服务管理表格及数据库连接池，CPU/内存/磁盘因服务端无采集接口如实显示「未采集」，其余字段均取真实接口（运行时长/服务地址/数据库状态/证书/Agent 与 Trap 监听配置/在线 Agent/设备总数/备份任务结果）。验证：npm run typecheck、npm run build 通过；biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；Playwright + API mock 实测组织树与模板末级线含右弯（before 23/21px，after 8/16px）、开关顺序为描述→开关、系统信息恰为四项且行内容为原型字段、服务表格与连接池均为 0、390px 无横向溢出、无 pageerror。未改后端、Cargo 或生成 API 类型，未新增依赖；z 段修复不改 frontend/package.json 版本；Cargo.toml 不联动

v0.105.0
2026120613232901
前端速率限制卡片按维度细分（仅前端，功能优化 y 段 +1）：安全页签速率限制卡片在总开关下拆为「连接 / 登录 / 邮件」三个二级分组（section-title-row），连接组含 IP 限制、用户限制与时间窗口，登录组含登录限制（与连接共用时间窗口），邮件组含邮件发送限制与邮件限制窗口；表单绑定、保存载荷与后端 rate_limit 字段完全不变，仅调整展示分组；i18n zh/en 各新增 3 个分组标题键并保持键数对齐（3015）。验证：npm run typecheck、npm run build 通过；biome check frontend、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖。frontend/package.json 0.6.0→0.7.0、package-lock 根版本同步；Cargo.toml 不联动

v0.106.0
2026120613390301
系统子页布尔控件统一为滑块开关（仅前端，功能优化 y 段 +1）：①将 LDAP/SSO、Agent 服务、SNMP Trap 卡片头部的勾选框改为既有 .form-switch 滑块开关，并统一以 card-header-actions 承载开关与按钮；②速率限制「启用」与登录锁定（Fail2ban）「启用」由 true/false 下拉框改为开关，且移入各自卡片头部的按钮区（只读角色显示禁用态开关）；③日志外发启用、用户状态由布尔下拉改为开关，用户状态下拉不再参与原生 required 校验；④通知收件人的三类邮件订阅、Webhook 订阅范围、密码策略四项复杂度、定时任务启用等复选框统一改为滑块开关，保留多选设备列表的复选框语义；⑤清理已无引用的 .config-switch 及其移动端规则、收件人表与 Webhook 范围的 checkbox 尺寸覆盖，表单绑定与保存载荷字段保持不变。验证：npm run typecheck、npm run build 通过；biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖。frontend/package.json 0.7.0→0.8.0、package-lock 根版本同步；Cargo.toml 不联动

v0.106.1
2026120613565901
Agent 服务配置状态提示位置上移（仅前端，缺陷修复 z 段 +1）：将「实际监听 / 重载状态」提示从监听地址、端口表单行之后移到「服务端服务参数」标题行之后、表单行之前，使其紧跟标题展示；仅调整模板顺序，未改数据绑定、接口与样式。验证：npm run typecheck、npm run build 通过；git diff --check 通过；z 段修复不改 frontend/package.json 版本，Cargo.toml 不联动

v0.106.2
2026120614004601
Agent 客户端上报地址开关独立成标题行（仅前端，界面调整 z 段 +1）：将「使用公共URL作为上报地址」开关从表单行移入「Agent 客户端配置」下的独立二级标题行（标题居左、开关居右），关闭时下方继续显示「上报地址」输入框，开启时隐藏；输入框仍保留在内容区，数据绑定与保存逻辑不变。验证：npm run typecheck、npm run build、biome check frontend、git diff --check 通过；z 段修复不改 frontend/package.json 版本，Cargo.toml 不联动

v0.106.3
2026120614060301
Agent 服务配置标题行布局回调（仅前端，界面调整 z 段 +1）：将「实际监听 / 重载状态」提示并入「服务端服务参数」二级标题行（标题左、提示右），将「使用公共URL作为上报地址」开关及其文案并入「Agent 客户端配置」二级标题行，删除上一轮新建的独立标题行；开关关闭时下方仍显示「上报地址」输入框，输入框保留在内容区，数据绑定与保存逻辑不变；补充标题行内 .form-hint 外边距归零规则。验证：npm run typecheck、npm run build、biome check frontend、git diff --check 通过；z 段修复不改 frontend/package.json 版本，Cargo.toml 不联动

v0.106.4
2026120614151601
壁纸替换为程序化原创抽象渐变（仅前端，界面调整 z 段 +1）：登录页、初始化向导与主界面共用的 wallpaper-light.webp / wallpaper-dark.webp 由外部来源图片替换为本地程序化生成的 3840×2160 WebP（浅色为柔和天蓝流动渐变，深色为深海军蓝丝绸层次与青色光斑），配色对齐现有主题令牌与无壁纸回退渐变；生成脚本位于仓库外，不引入第三方素材与依赖；CSS 变量、壁纸切换逻辑、i18n 与资源文件名均保持不变。验证：npm run build 通过且产物包含新壁纸；git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.0
2026120614230601
前端全站主题迁移至 Open Color lime 色系（仅前端，功能优化 y 段 +1）：①variables.css 明暗两套令牌整体换色——主色/悬停/浅色底、主按钮（lime-6 底 + 深墨文字）、文字与中性色、玻璃表面/边框/阴影/焦点环、端口悬停、图表节点与连线全部改为 lime 家族；②图表蓝色令牌更名 --chart-lime-*，--color-blue 更名 --color-accent，并同步 visualization.css、orgConfig.ts、login.css、device-ports.css、organization.css、SubnetUsageModal.vue 的引用；③登录页角色改用固定 lime 家族色，装饰光斑、CA 下载链接、组织建筑徽章与 NIC 接口强调色同步；④顶栏半透明底色、侧栏遮罩、reset 无壁纸回退渐变改为深橄榄/浅 lime；⑤wallpaper-light/dark.webp 按 lime 色板程序化重绘（3840×2160，38–39KB）。关键对比度校验：主色/白 5.40、按钮文字/lime-6 7.19、位置标记文字 6.00、深色主色/背景 12.42，均达 AA。验证：npm run typecheck、npm run build 通过；biome check frontend、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖。frontend/package.json 0.8.0→0.9.0、package-lock 根版本同步；Cargo.toml 不联动

v0.107.1
2026120614564001
系统页面板布局微调（仅前端，界面调整 z 段 +1）：①数据管理-SNMP Trap 接收新增「Trap 接收配置」二级标题行，将「实际监听 / 重载状态」提示从表单行之后移入该标题行右侧（与 Agent 服务配置同构），新增 snmp_trap.section_service 中英文案；②日志管理-日志外发设置将「启用外发」开关从表单行移入外发二级标题行，与发送测试、保存按钮同处右侧操作区，表单行仅保留协议、采集主机、端口，action-buttons 增加垂直居中；只读角色仍显示禁用态开关；③安全-登录锁定移除与开关重复的状态徽章，「启用 / 未启用」文案直接作为开关标签并随切换实时变化，删除无引用的 security.enabled 键。验证：npm run typecheck、npm run build 通过；biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；i18n zh/en 各 3021 键对齐；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.2
2026120615165101
系统信息页三处调整（仅前端，缺陷修复与界面调整 z 段 +1）：①移除「版本与运行」标题行右侧的「运行正常 / 运行异常」状态徽章，仅保留刷新按钮，同步删除不再引用的 status_running、status_abnormal 文案键；②修复运行时长静态显示——以服务端上报的 uptime_seconds 锚定服务启动时刻，页签激活时每秒递增刷新（切走停止计时、切回立即校准），不再固定为查询瞬间的值；③「许可与支持」的原「系统配置」跳转按钮改为占位的「检查更新」，点击提示「检查更新功能暂未开放」，删除无引用的 system.system_config 键与 useRouter 跳转逻辑。验证：npm run typecheck、npm run build 通过；biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；i18n zh/en 各 3020 键对齐；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.3
2026120615283001
前端分页组件统一圆角（仅前端，界面调整 z 段 +1）：①分页页脚 .pagination-container 由仅顶部直角描边改为整条圆角卡片（四角 var(--radius-lg)、完整 var(--glass-border) 描边、水平内边距，保留 sticky 吸底与玻璃背景）；②页码、上一页/下一页、跳页按钮、每页条数下拉与跳页输入框圆角由 var(--radius-sm) 统一为 var(--radius-md)。仅样式改动，未改分页组件结构与交互。验证：npm run build 通过；biome check frontend（含 tables.css）、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.4
2026120615364001
Agent 配置下拉框样式统一（仅前端，界面调整 z 段 +1）：数据管理-Agent 配置的操作系统与包格式两个下拉框移除 .form-control 工具类，改由系统配置面板的 .system-config-section .form-group select 规则接管，与安全/日志等系统子页下拉框一致（不再受 140px 最大宽度限制，占满所在表单列并沿用同一聚焦、禁用与自定义箭头样式）；数据绑定与切换逻辑不变。验证：npm run build、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.5
2026120615472001
Agent 配置注册令牌行改为系统页通用双栏（仅前端，界面调整 z 段 +1）：①注册令牌由 field-action-row + dl.config-field 专用行改为 form-row form-row-2col 双栏，第一栏为「注册令牌 + 只读输入框」，第二栏为「重新生成令牌」按钮（只读角色隐藏按钮），窄屏由既有 576px 媒体查询回落单列；②删除随之无引用的 .field-action-row、.config-field/.field-value 样式及其移动端规则；数据绑定、重新生成确认弹窗与接口调用不变。验证：npm run typecheck、npm run build、biome check（system.css）、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.6
2026120615531001
定时任务头部按钮间距修复（仅前端，界面调整 z 段 +1）：内置任务与新增任务按钮此前作为卡片头部的两个直接子项，被 .config-card-header 的 space-between 分散到标题两侧；改用 .card-header-actions 包裹后两按钮作为一组紧贴排列在标题右侧，与系统其他卡片头部一致。验证：npm run build、biome check frontend、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.7
2026120616001001
机柜可视化柜体圆角修复（仅前端，界面调整 z 段 +1）：.cabinet-element rect 的 rx/ry 由无单位数值 4 改为 10px——CSS 长度必须带单位，原声明被浏览器判为非法丢弃，柜体一直呈直角；现按整柜宽度 150 取 10px 圆角，与全局拓扑房间/机柜分组圆角量级一致。填充、描边、U 位刻度与机位渲染不变。验证：npm run build、biome check（visualization.css）、git diff --check 通过；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.8
2026120617042001
设备编辑弹窗 SNMP 操作合并（仅前端，界面调整 z 段 +1）：移除页脚「从SNMP获取信息」按钮，其拉取品牌/型号/主机名的行为并入「测试SNMP」——测试失败直接提示并终止；测试成功后编辑态（已有 device_id）继续调用 /devices/{id}/snmp-info 回填三项并提示获取结果，新增设备尚未落库仅执行连接测试。同步删除不再引用的 get_snmp_info、save_before_snmp 中英文案键与 fetchingSnmp 状态，fetching_snmp 键保留供统一端口弹窗复用。验证：npm run typecheck、npm run build、biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过；i18n zh/en 各 3018 键对齐；未改后端、Cargo 或生成 API 类型，未新增依赖；z 段调整不改 frontend/package.json 版本，Cargo.toml 不联动

v0.107.9
2026120617310301
SNMP profile 前缀包含关系日志降级（仅后端，日志调整 z 段 +1）：注册表校验中的 sysobjectid 前缀包含关系（如 unifi 与 airos-af60 这类正常层级匹配）由 tracing::info! 降为 tracing::debug!，避免导入的 LibreNMS 层级数据在每次加载时刷出大量常态日志；完全重复的告警日志与其他校验逻辑不变。验证：cargo fmt、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、Cargo 版本与生成 API 类型，未新增依赖；z 段调整不改 Cargo.toml

v0.108.0
2026120618050001
修复华为 VRP 设备 IPv6 邻居 MAC 无法采集（功能 bug，y 段 +1）：实测 S5735-L8P4S-A1 的 ipNetToPhysicalPhysAddress 表以 ipv6z 编码返回 IPv6 邻居（addrType=4、addrLen=20 = 16 字节地址 + 4 字节 zone），而 parse_ipnet_to_physical_index 仅接受 addrLen=4/16，整行被丢弃。现同时接受 ipv4z(8)/ipv6z(20)：按长度取前 4/16 字节构造地址，zone 后缀不入 IP 文本（PostgreSQL inet 不接受 %zone），接口归属仍由索引 ifIndex 保留；补充真实华为 OID 的 ipv6z 与 ipv4z 单测。验证：cargo fmt、cargo test -p foims-snmp、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端与生成 API 类型，未新增依赖；Cargo.toml 0.33.42→0.33.43、foims-snmp 0.1.21→0.1.22 联动

v0.109.0
2026120618252201
邻居表命名重构（IPv4 ARP + IPv6 NDP 统一语义，y 段 +1）：原 arp.rs 只描述 IPv4 ARP，实际同时承载 IPv6 NDP（ipNetToPhysical），故全链路改为邻居语义——文件 arp.rs→neighbor_table.rs、模块 collect::topology::neighbor_table；模型 ArpEntry→NeighborEntry；采集/差异函数 get_arp_table_via_snmp→get_neighbor_table_via_snmp、diff_arp_entries→diff_neighbor_entries；事件常量 SNMP_EVENT_ARP_ADDED/REMOVED/CONFLICT→SNMP_EVENT_NEIGHBOR_*，值改为 neighbor_added/neighbor_removed/neighbor_conflict；表 snmp_arp_entries→snmp_neighbor_entries，索引 idx_snmp_neighbor_entries_*、唯一约束与 trg_*_updated_at 触发器同步改名；终端定位来源 source 'arp'→'neighbor'；前端 ArpModal.vue→NeighborModal.vue（DeviceSnmpModal 引用同步），i18n type_arp_*/source_arp/arp_fetch_failed/body_arp_conflict→neighbor_* 并重生成 DeviceLocateResult/SnmpMac 类型。新增 upgrade/1.0/neighbor-rename.sql：幂等完成表/主键与普通索引/唯一约束/触发器改名，并迁移 snmp_events 存量 arp_* 事件值。验证：cargo fmt、cargo test -p foims-snmp -p foims-models -p foims-resource（121 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings、npm run typecheck、npm run build、biome check frontend、oxlint frontend/src（359 文件 0 警告 0 错误）、git diff --check 通过。Cargo.toml 0.33.43→0.33.44；foims-models 0.2.23→0.2.24、foims-snmp 0.1.22→0.1.23、foims-resource 0.1.26→0.1.27、foims-init 0.1.26→0.1.27、foims-visualization 0.2.8→0.2.9、foims-data-management 0.2.13→0.2.14 联动；前端仅改名/i18n 按 z 段不联动 package.json

v0.110.0
2026120619003701
聚合口采集整改——支持华为手工负载分担 Eth-Trunk（功能 bug/增强，y 段 +1）：此前只按 ifTable.ifType==161 识别聚合口并只收录 LACP 已附加成员，实测 S5735-L8P4S-A1 的 manual load-balance Eth-Trunk（Eth-Trunk100）ifType 非 161，该聚合口整体缺失。现聚合口识别改为三源并集：①ifType==161；②华为 HUAWEI-IF-EXT-MIB hwTrunkIfTable（hwTrunkIfType=ethTrunk(1) + hwTrunkIfIndex，排除 ipTrunk）；③常见命名兜底（Eth-Trunk/Port-Channel/Bridge-Aggregation/bond）。成员归属在原标准 dot3adAggPortAttachedAggID 与华为 CE 变体列基础上，增加 hwTrunkMemTable.hwTrunkValidEntry=valid(1) 按 (hwTrunkIndex,hwTrunkMemifIndex) 补齐手工聚合成员（LACP 列已给出的成员优先）。厂商扩展仅对 sysDescr 含 huawei/vrp 的设备发起，未知 OID 失败仅 debug 留痕，不影响主流程；新增命名识别、以太聚合过滤、有效成员映射单测。验证：cargo fmt、cargo test -p foims-snmp（124 项通过）、cargo clippy -p foims-snmp --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖；Cargo.toml 0.33.44→0.33.45、foims-snmp 0.1.23→0.1.24 联动（device_lags 模型注释同步，无结构变更）

v0.110.1
2026120619123101
聚合口成员为空修复（z 段）：根因有两处——①HUAWEI-IF-EXT-MIB 的 hwTrunkIndex 是表内行索引（如 Eth-Trunk10 的 hwTrunkIndex=1），并非 Trunk 编号，部分平台不实现 hwTrunkIfIndex，原实现强依赖 hwTrunkIfType+hwTrunkIfIndex，映射结果为空后直接跳过成员表；②厂商扩展仅凭 sysDescr 含 huawei/vrp 启用，FutureMatrix 子品牌 sysDescr 可能不含这两个关键字，扩展表从未遍历。修复：gate 增加“ifDescr 含 Eth-Trunk 即启用”；新增 hwTrunkIfID（.1.3.3.1.2）与 ifDescr 的 `Eth-Trunk{id}` 名称兜底映射；hwTrunkIfType 缺失时不再排除，存在且非 ethTrunk 才排除；valid/类型判断改用 as_u32；新增每次同步一条 INFO 汇总（ifType/厂商表/命名命中与成员数）。验证：cargo fmt、cargo test -p foims-snmp（125 项通过）、cargo clippy -p foims-snmp --all-targets -- -D warnings 通过；未改数据库/前端/生成类型；Cargo.toml 0.33.45→0.33.46、foims-snmp 0.1.24→0.1.25 联动

v0.110.2
2026120619215901
聚合口成员采集增加 ifStackTable 兜底（z 段）：实测 S5735-L8P4S-A1 日志为「厂商表 0、成员 0」，而设备配置存在 Eth-Trunk100（manual，成员 GE0/0/3、GE0/0/4）与 Eth-Trunk110（lacp，成员 GE0/0/9、GE0/0/10）；dot3ad 成员列与 HUAWEI-IF-EXT-MIB hwTrunkMemTable 在该机型/链路状态下均无可用数据。新增标准 IF-MIB ifStackStatus（1.3.6.1.2.1.31.1.2.1.3）成员兜底：末 2 弧为（高层 ifIndex, 低层 ifIndex），仅收录 active(1) 且“高层=已识别聚合口、低层=非聚合口并存在于 ifDescr”的关系，避免 VLAN 子接口噪声；成员合并统一走 merge_members（已有来源优先，仅补缺）。同步日志追加 ifStack 成员数，便于判断该设备是否暴露层叠关系。验证：cargo fmt、cargo test -p foims-snmp（126 项通过）、cargo clippy -p foims-snmp --all-targets -- -D warnings 通过；未改数据库/前端/生成类型；Cargo.toml 0.33.46→0.33.47、foims-snmp 0.1.25→0.1.26 联动

v0.110.3
20261206194048
修复 SNMP profile 前缀重复告警被放大（z 段）：registry 校验中的 sysobjectid 前缀扫描块被误嵌套在外层逐 profile 循环内，导致同一套重复检测对 758 条 profile 各跑一遍——46 组完全重复被放大成约 3.5 万条 WARN，同时包含关系比对退化为 O(n³) 拖慢启动。现将该块移出外层循环只扫描一次：重复告警回落为实际 46 条（29 个重复前缀；系 LibreNMS 上游 OEM/同企业号多 OS 变体数据，靠 descr_keywords 与注册表顺序裁决，属常态而非配置错误），包含关系仍为 debug。验证：cargo fmt、cargo test -p foims-snmp（126 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖；z 段调整不改 Cargo.toml

v0.110.4
2026120619560001
收敛 SNMP 注册表启动期审计日志（z 段）：上版修复后每次启动仍有 46 条前缀重复 WARN 与 7 条候选数超限 WARN。两类均只依赖编译内置/现场 profile 数据，结果确定且属上游数据常态，逐条 WARN 无运行时价值。现改为「汇总一行 + 逐条明细 debug」：前缀完全重复输出“共 N 处（上游 OEM/同企业号多 OS 变体常态，注册表序裁决）”，候选数超限输出“共 N 条（探测成本随候选数线性增长）”，单条明细降为 debug（含具体 profile/owner）。配置错误 panic 与包含关系 debug 不变。验证：cargo fmt、cargo test -p foims-snmp（126 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖；z 段调整不改 Cargo.toml

v0.110.5
2026120620200001
SNMP 注册表静态审计下沉为测试门禁（z 段）：前缀完全重复与候选数超限只由内置/现场 profile 数据决定，运行期逐条/汇总 WARN 仍会每次启动刷出。现把内置数据审计前移到测试 `内置profile_静态审计`：提取 `duplicated_prefix_owners`（前缀→声明者，注册表序）与 `declared_candidate_count` 两个单一实现，断言内置 profile 的 30 个重复前缀集合与 7 个候选数超限 profile 集合均与显式清单一致——新增/删除重复时测试失败，强制人工确认后更新清单。运行期仅保留现场覆盖（`/etc/foims/snmp-profiles.d`、`./snmp-profiles.d`）引入的前缀重复（与内置或其他现场 profile 冲突）与候选数超限 WARN，内置数据逐条明细降为 debug；配置错误 panic 与包含关系 debug 不变。验证：cargo fmt、cargo test -p foims-snmp（127 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖；z 段调整不改 Cargo.toml

v0.110.6
20261206201139
修复 FutureMatrix（华为子品牌）SNMP 设备 CPU/内存/温度采集为空（z 段）：设备 192.168.10.10（S5735-L8P4S-A1）sysObjectID 为 1.3.6.1.4.1.56813.2.23.853（FutureMatrix 自有企业号），sysDescr 含 "Versatile Routing Platform"，原识别落到 huawei-brand，按华为 2011 企业号采集全部 No Such Object，随后 generic 的 UCD/HOST-RESOURCES 候选超时，导致实时与趋势的 CPU/内存/温度均为空（现场实测流量正常，详情采样峰值 rx≈949kbps、tx≈2.1Mbps，非故障）。实测 56813 下镜像华为实体表：CPU .5、内存使用率 .7、内存字节 .9、温度 .11 均可用。新增 futurematrix.toml 品牌文件（brand=FutureMatrix，sysobjectid 56813.2.23/56813，descr_keywords futurematrix），置于 huawei.toml 之前以保证描述通道先命中，避免跨品牌裁决回落到 huawei-brand；新增识别测试断言 profile/品牌及 CPU 计划 OID 为 56813 镜像表。验证：cargo fmt、cargo test -p foims-snmp（128 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖；z 段调整不改 Cargo.toml

v0.111.0
20261206204133
主机监控弹窗「温度/风扇」模块实现 SNMP 风扇转速实时采集（y 段）：此前实时快照只含温度汇总，风表明细仅 5 分钟趋势轮询落库后由 `raw.sensors` 展示，SNMP 实时摘要的 `fans` 恒为空。本次在 `LiveSnapshot` 增加 `sensors` 明细（`LiveSensorSnapshot{name,kind,value}`），仅在详情档（`LiveSampleSpec::sensors`，DETAIL=true，基线/列表/仪表盘档不采集）经 `ResourceReader::sensors()` 读取，首轮 walk、后续轮复用索引缓存定向 GET；`snmp_summary_row` 将 kind=fan 的读数映射为 `LiveSummaryRow.fans`（unit=rpm）。前端 AgentDetailModal 的「温度/风扇」卡新增实时风扇行（RPM 取整），并按名称去重趋势传感器中的同名风扇，避免实时与 5 分钟口径重复展示。当前环境设备 192.168.10.10（S5735-L8P4S-A1）实体表未暴露风扇实体（无风扇表，判定为无风扇型号），故本机不产生风扇行；支持 ENTITY-SENSOR-MIB 或厂商风扇表并声明 sensors 候选的设备将展示实时转速。新增 `摘要_风扇取自有扇传感器` 测试；重新生成 TS 类型。版本联动：根 Cargo.toml 0.33.47→0.33.48，foims-snmp 0.1.26→0.1.27，foims-agent-service 0.1.42→0.1.43，frontend 0.2.2→0.2.3。验证：cargo fmt、cargo test（foims-snmp 128 项、foims-agent-service 114 项）、cargo clippy --release --workspace --all-targets -- -D warnings、npm run typecheck、npm run build、oxlint、git diff --check 全部通过；未改数据库

v0.112.0
20261206210051
风扇缺失/故障的识别与提示（y 段）：现场核实 FutureMatrix S5735-L8P4S-A1 在风扇被物理取走后，SNMP 代理会把风扇实体/表整体隐藏（实体状态表无风扇行、56813 实体子树无风扇表），轮询侧与「无风扇型号」完全一致，采不到不能等同于故障。设备在 56813.5.25.180 暴露风扇 Trap 定义（FMFanRemove/FMFanFail/FMFanInvalid/FMFanUnusable）与插拔 Trap，硬件事件只能经 Trap 感知。Trap 接收端新增 `fan_event` 识别：优先匹配厂商告警标识，未命中再按 fan+remov/fail/invalid/unusable 英文描述兜底，命中后使用专用 i18n 标题/正文（`server.notification.snmp_trap.fan_title/fan_body`）写入站内通知，其余 Trap 仍走通用通知。前端「温度/风扇」卡在无任何风扇读数时显示「未检测到风扇（该型号无风扇或风扇已移除）」，不再静默留空；普通缺失不告警，避免无风扇型号误报。新增 `风扇trap_按标识与描述识别` 测试。版本联动：根 Cargo.toml 0.33.48→0.33.49，foims-agent-service 0.1.43→0.1.44，frontend 0.2.3→0.2.4；中英文案各 3021 键对齐。验证：cargo fmt、cargo test -p foims-agent-service（115 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings、npm run typecheck、npm run build、oxlint、git diff --check 全部通过；未改数据库与 foims-snmp

v0.112.1
20261206211455
风扇缺失语义修正：按厂商设计必须配备风扇时，缺失视为故障（z 段）。此前仅以中性提示“未检测到风扇”展示，无法区分设计允许不在位与故障。现于 vendor profile 增加 `fans_required` 元数据（默认 false，表示设计允许不在位/无风扇），FutureMatrix 置 true；`OsProfile` 解析该字段并由实时采集写入 `LiveSnapshot.fans_required`，摘要行新增 `fans_required` 下发前端。前端「温度/风扇」卡：必须配备且采集不到风扇读数时以故障态（危险色块）显示“风扇缺失或故障（该型号必须配备风扇）”；设计允许不在位时保留中性提示。风扇插拔/故障的持续告警仍由 FMFanRemove/FMFanFail 等 Trap 生成站内通知。新增摘要映射断言。验证：cargo fmt、cargo test -p foims-snmp（128 项）、cargo test -p foims-agent-service（115 项）、cargo clippy --release --workspace --all-targets -- -D warnings、npm run typecheck、npm run build、oxlint、中英文案各 3022 键对齐、git diff --check 全部通过；z 段不联动 Cargo.toml/package.json

v0.112.2
20261206214141
去除风扇 Trap 映射（z 段）：Trap 接收端不再识别 FMFanRemove/FMFanFail/FMFanInvalid/FMFanUnusable，也不按 fan+故障描述兜底，所有 Trap 统一走通用 SNMP Trap 通知；删除专用标题/正文文案键（中英文案各回落至 3020 键）及对应测试。风扇缺失判定改由 profile 的 `fans_required` 与实时采集驱动：必须配备风扇的型号在模态框中以故障态提示，设计允许不在位时保持中性提示。验证：cargo fmt、cargo test -p foims-agent-service（114 项）、cargo clippy --release --workspace --all-targets -- -D warnings、中英文案对齐、git diff --check 全部通过；未改数据库与其它 crate，z 段不联动版本文件

v0.112.3
2026120621594601
修复刷新页面后运行日志 SSE 状态显示慢与主机监控/运行日志状态机不一致（z 段，前后端混合修改）：① 后端 GET /api/logs/live 建连立即下发注释首包（`Event::default().comment("connected")`，注释不触发前端事件），无新日志时不再长时间零字节，要求首字节才完成响应的代理/浏览器（如 vite dev proxy）不会把连接卡在建连态；生产 nginx 路径原本响应头约 5ms 到达，差异主要出现在代理环境。② 前端统一 SSE 三态语义：useLiveAgents 增加 connecting，新建或设备集合变化重建时置「连接中」，open 置已连接，error 按 readyState 区分——网络类错误浏览器会自动重连（CONNECTING）保持「连接中」，仅致命错误（CLOSED，如鉴权失败）落到「未连接」；useLiveLogs 的 error 采用同一口径，自动重连不再误显示「未连接」。③ useLiveLogs 补旧连接事件守卫：open/error/notify 均校验 source === next，close 重建后旧 EventSource 的迟到事件不再写回状态或触发刷新（与 useLiveAgents 口径一致）。④ 主机监控页状态指示改三态（绿点已连接/琥珀点连接中/灰点未连接），首次建连不再显示误导性的「重连中」；新增 agents.live_connecting 文案，agents.live_disconnected 改为「未连接」/「Disconnected」。验证：cargo fmt、cargo clippy --release --workspace --all-targets -- -D warnings、npm run typecheck、npm run build、biome check frontend、oxlint（0 警告 0 错误）、中英文案各 3021 键对齐、git diff --check 全部通过；未改数据库与生成 API 类型，z 段不联动 Cargo.toml/frontend/package.json

v0.113.0
2026120622150001
Webhook 目标配置改为即时落库（y 段，仅前端）：通知页 Webhook 卡片移除独立「保存」按钮，新增/编辑弹窗点击确认即全量提交目标列表并在成功后关闭，失败保留弹窗与输入值并提示；行内删除改为二次确认弹窗，确认后立即提交剩余列表。落库期间统一置 persisting 禁用新增/编辑/测试/删除按钮并在弹窗禁用确认，避免并发全量覆盖；保存与删除分别使用独立成功/失败文案（webhook.delete_success/delete_failed），新增 webhook.confirm_delete 文案并移除已无用的 target_unsaved 键（中英文案各 3023 键对齐）。后端接口与 ts-rs 生成类型未变。验证：npm run typecheck、npm run build、biome check frontend、oxlint（0 警告 0 错误）、git diff --check 全部通过；y 段联动 frontend/package.json 0.2.4→0.2.5，未改后端与数据库，不联动 Cargo.toml

v0.114.0
20261206231025
SMTP 服务器配置支持多服务器（y 段，前后端混合）：通知页 SMTP 卡片由单服务器表单改为服务器列表（名称/地址/发件人/连接类型/操作），标题行改为「新增服务器」并经 SmtpServerModal 弹窗配置，测试按钮下沉到行内按服务器测试；存储由 smtp 逐项 key-value 改为 smtp.servers JSON 数组（密码 AES-GCM 密文、留空按 id 保留），列表第一台为默认服务器，供密码重置/验证码等系统邮件使用；邮件通知表格在「用户」与「通知语言」之间新增「邮件服务器」列，每个收件人独立选择发信服务器（MailRecipient.smtp_server_id，前端不提供默认占位、保存前必须手动选择），发送时按「服务器+语言」分组，所选服务器被删除时回落默认。新增 GET/PUT /api/system/smtp/config 列表载荷、POST /api/system/smtp/test 改按 server_id；升级脚本 upgrade/1.0/smtp-servers.sql 幂等转换旧配置。验证：cargo fmt、cargo test -p foims-notify（28 项）、workspace clippy --release --all-targets -D warnings、gen-ts-types（TS_RS_LARGE_INT=number）、npm run typecheck/build、biome、oxlint、中英文案各 3212 键对齐、git diff --check 全部通过。版本联动：根 Cargo.toml 0.33.49→0.33.50，foims-notify 0.1.2→0.1.3，foims-auth 0.1.12→0.1.13，frontend 0.2.5→0.2.6。

v0.115.0
20261206233001
网络区域与子网归属校验放宽为包含或相等（y 段）：原 `cidr_belongs_to_region` 依赖 `cidr_contains_subnet` 的严格包含语义（对齐 PostgreSQL `<<`，要求子网前缀更长），导致子网 CIDR 不能与所属区域配置的任一 CIDR 完全相同。现将判定改为 `<<=` 语义（子网前缀不短于父网且网络地址落在父网内），区域 CIDR 本身可直接作为子网 CIDR 使用；跨地址族与超网仍被拒绝。同步更新 `cidr_contains_subnet`/`cidr_belongs_to_region` 的文档注释与相关单测（新增 v4/v6 相等用例，移除“前缀相等不满足包含”的旧断言），网段创建/更新、区域 CIDR 收缩复查三条路径共用同一口径。验证：cargo fmt、cargo test -p foims-common -p foims-resource（63 项通过）、cargo clippy --release --workspace --all-targets -- -D warnings 通过；未改前端、数据库与生成 API 类型，未新增依赖。版本联动：根 Cargo.toml 0.33.50→0.33.51，foims-common 0.3.26→0.3.27，foims-resource 0.1.27→0.1.28。

v0.115.1
20261207001323
设备 SNMP 硬件清单表格列宽调整（z 段，仅前端）：实体表 `EntityModal.vue` 增加 `entity-table` 类，device-modals.css 对 `.lldp-table.entity-table` 启用固定布局并按 11 列百分比分配列宽（索引 6%、类别 9%、名称 9%、描述 12%、型号 14%、序列号 11%、制造商 8%、硬件版本 10%、固件版本 8%、软件版本 8%、FRU 5%，合计 100%），名称/描述列收窄、型号/硬件版本列加宽，传感器页签表格不受影响。验证：npm run typecheck、npm run build、biome check frontend、git diff --check 通过；z 段不联动 frontend/package.json 与 Cargo.toml。

v0.115.2
20261207003319
机柜模态框机位表格列宽调整（z 段，仅前端）：dynamic-lists.css 为机位列表的名称/起始U/结束U列补充 flex 比例（名称 1.6、起始U 0.7、结束U 0.7，描述列保持 1），名称列由 25% 增至 40%，起始U与结束U由 25% 收窄至 17.5%，列标题行与输入行共用同一组比例保证逐列对齐；配线架列表（dyn-columns-header）不受影响。验证：npm run typecheck、npm run build、biome check frontend、git diff --check 通过；z 段不联动 frontend/package.json 与 Cargo.toml。

v0.116.0
2026120701344001
SNMP 模块全量缺陷修复（y 段，前后端混合）：
1. 采集正确性：UCD CPU 计数器冷启动死锁——趋势路径新增 seed_cpu 播种（首轮采集并写回基线，本轮回落 hrProcessorLoad），失败/total=0 也推进基线；实时路径不播种。修正 RFC 3433 entPhySensorType 枚举（3/4 电压、5 电流、6 功率、7 频率、8 温度、9 湿度、10 转数）与 entPhysicalClass 枚举（RFC 6933 的 backplane/container/powerSupply/fan/sensor/module/port/stack/cpu）。新增 entity_precision_factor：正 precision 才除以 10^precision，负值仅表示有效位数不改读数（sensors 与实体传感器台账共用）。趋势流量优先读 ifXTable ifHighSpeed（col15），ifSpeed 饱和值 4294967295 视为未知，修复 10G/100G 端口被误判超速。
2. 采集可靠性：CDP 任一列 walk 失败改为向上冒泡，不再拿不完整邻居表与旧行做差产生虚假 cdp_neighbor_removed；uptime 增加来源标记（hr/sys），来源切换时跳过重启判定；实时 worker 复用比对加入 host_id，主机行删除重建后旧 worker 自动重启；IPMI 凭据清空时终止旧 worker；load_snmp_devices/load_ipmi_devices 过滤 status='disabled'，禁用后停止采集但不改变人工状态语义。
3. Trap 安全与可靠性：v3 用户按配置最低安全级别做 acceptance_policy，配置认证/加密的用户拒绝 noAuthNoPriv 伪造；安装 DES/3DES 盐值状态，修复 DES 用户构建失败；冷却键由来源 IP 扩展为「来源+版本+种类+Trap OID」，同设备不同告警不再互相抑制；配置保存增加 USM 协议/密码与团体字非空校验，还原后仍为空/掩码则拒绝落库；v3 用户名在编辑态锁定，避免改名导致密码掩码无法还原。
4. 事件与展示：record_events 收件人查询失败不再让已落库事件被误报为失败，也不阻断邮件/Webhook；终端定位 registered 在按 MAC 查询时要求登记网口 MAC 一致；前端 SNMP 事件补 poe_port_off/cdp_neighbor_added/cdp_neighbor_removed 类型与中英文案，detail.macs 数组可展示；AgentServiceCard 保存时带回 archive_retention_days/rollup_retention_days，避免回落默认值。
5. 调度：系统任务执行后回写 scheduled_tasks.last_run_at/last_result（任务管理页不再恒显示未运行），仍不参与 next_run_at 派发。
6. 破坏性数据模型与校验：snmp_neighbor_entries 唯一键由 (device_id, ip_address) 改为 (device_id, ip_address, mac_address)，同 IP 多 MAC（VIP/多宿主/IP 复用）不再互相覆盖；落库 upsert 与陈旧清理同步改为按 (IP, MAC) 对，数据管理导出的表键随之一致；upgrade/1.0/snmp-neighbor-mac-key.sql 幂等迁移存量库。设备新增/更新在保存前校验 v3 认证/加密协议可解析且加密必须配套认证（更新按请求覆盖后的生效值校验）。Agent 历史清理任务追加 snmp_unknown_devices 超 180 天未见的证据清理。
验证：cargo fmt、cargo check --workspace --all-targets、workspace clippy --release --all-targets -D warnings、cargo test 受影响 crate、npm run typecheck、npm run build。版本联动：根 Cargo.toml 0.33.51→0.33.52，foims-snmp 0.1.27→0.1.28，foims-agent-service 0.1.44→0.1.45，foims-scheduler 0.1.4→0.1.5，foims-resource 0.1.28→0.1.29，foims-init 0.1.27→0.1.28，foims-data-management 0.2.14→0.2.15，frontend/package.json 0.2.6→0.2.7。

v0.117.0
2026120708075501
修复第三轮独立审计 #1-#4 的 SNMP 数据错误（y 段，后端）：
1. UCD CPU 计数器状态由 total/idle 汇总值改为六个原始 Counter32 分量（Option 保留缺列），逐分量做 32 位回绕后再求和，避免部分分量回绕时总和回绕次数不一致导致 u64 下溢/使用率失真；idle 分量缺失或 busy 分量全缺时不计算虚假 0/100%。旧 _snmp_state.cpu 结构不兼容，按既定策略直接丢弃并重新播种。
2. ifTable 改为必需采集：walk 失败或有原始行但解析不出任何 operStatus 时保留上一轮 ifaces/if_status/if_admin 与 ts/last_poll_ts，不再用空状态覆盖；ifXTable 失败仍降级 32 位计数器，admin 单列缺失沿用上轮值。避免失败轮后流量基线丢失、恢复轮速率按错误间隔计算及链路误判。
3. CPU 计数器候选实际执行但失败时保留 prev.cpu；仅当前 profile 不执行该候选时才写 None，避免一次超时把基线清空导致每轮重新播种。
4. 邻居事件 diff 改为按规范化 (IP, MAC) 对比较：同 IP 多 MAC 的新增/删除不再被 old_by_ip 单值映射和 new_ips 掩盖；IP 经 IpAddr 标准化、MAC 去分隔符大写，避免 IPv6/MAC 书写差异产生假增删。补单分量回绕、缺失 idle、多 MAC 增减、IPv6/MAC 规范化测试。
验证：cargo fmt、cargo check --workspace --all-targets、cargo clippy --release --workspace --all-targets -D warnings、cargo test -p foims-snmp（132）与 foims-agent-service（114）通过。版本联动：根 Cargo.toml 0.33.52→0.33.53，foims-snmp 0.1.28→0.1.29。

v0.117.0
2026120708075501
修复第三轮独立审计 #1-#4 的 SNMP 数据错误（y 段，后端）：
1. UCD CPU 计数器状态由 total/idle 汇总值改为六个原始 Counter32 分量（Option 保留缺列），逐分量做 32 位回绕后再求和，避免部分分量回绕时总和回绕次数不一致导致 u64 下溢/使用率失真；idle 分量缺失或 busy 分量全缺时不计算虚假 0/100%。旧 _snmp_state.cpu 结构不兼容，按既定策略直接丢弃并重新播种。
2. ifTable 改为必需采集：walk 失败或有原始行但解析不出任何 operStatus 时保留上一轮 ifaces/if_status/if_admin 与 ts/last_poll_ts，不再用空状态覆盖；ifXTable 失败仍降级 32 位计数器，admin 单列缺失沿用上轮值。避免失败轮后流量基线丢失、恢复轮速率按错误间隔计算及链路误判。
3. CPU 计数器候选实际执行但失败时保留 prev.cpu；仅当前 profile 不执行该候选时才写 None，避免一次超时把基线清空导致每轮重新播种。
4. 邻居事件 diff 改为按规范化 (IP, MAC) 对比较：同 IP 多 MAC 的新增/删除不再被 old_by_ip 单值映射和 new_ips 掩盖；IP 经 IpAddr 标准化、MAC 去分隔符大写，避免 IPv6/MAC 书写差异产生假增删。补单分量回绕、缺失 idle、多 MAC 增减、IPv6/MAC 规范化测试。
验证：cargo fmt、cargo check --workspace --all-targets、cargo clippy --release --workspace --all-targets -D warnings、cargo test -p foims-snmp（132）与 foims-agent-service（114）通过。版本联动：根 Cargo.toml 0.33.52→0.33.53，foims-snmp 0.1.28→0.1.29。

v0.118.0
2026120804065401
修复第三轮 SNMP 独立审计 #5-#12，并补齐未知设备处置闭环（功能 bug/增强，y 段 +1，前后端混合）：
1. 厂商识别：同一 profile 声明企业根与多个型号级 sysObjectID 前缀时改取最长命中项，避免深层 OID 被企业根长度参与跨 profile 裁决；父 group 显式 disable 的采集族由未声明该族的子 profile 继承，且不再追加 generic 候选。
2. 设备凭据：新增/编辑设备均按请求覆盖后的最终 username、认证/加密协议与密码调用采集侧 build_auth 校验，覆盖密码缺失、长度不足、协议非法和 auth/priv 半配置；编辑态沿用三态语义，仅在 v3 且请求未提供新密码、最终协议仍需要密码时解密旧值，v1/v2c、显式替换/清除密码或关闭协议均不读取历史密文。
3. 邻居与导入：终端定位的 registered 统一要求邻居行 IP+MAC 属于同一登记网口，不再在按 IP 查询时仅凭 IP 判定；数据导入的 snmp_neighbor_entries 业务键将 IP 标准化、MAC 转为冒号分隔的规范存储形式，保证批内去重、ON CONFLICT 与已有行等值查找均与采集落库一致。
4. Trap 冷却：冷却键加入 v3 USM 用户名或 v1/v2c community，避免同一 NAT 后不同通道互相抑制；检查阶段不再提前写入时间，只有通知至少成功落库一条后才开始冷却，收件人查询/写入失败不抑制重发；cooldown_secs=0 时完全不写冷却表，避免无界增长。
5. 未知设备闭环：snmp_unknown_devices 新增 ignored/ignored_at/last_device_id，登记时记录最近来源设备；新增 GET /api/snmp/unknown-devices（状态筛选、关键字、分页）与 PATCH/DELETE /api/snmp/unknown-devices/{id}（admin/secadmin），主机监控页提供证据列表、复制 OID、忽略/恢复、删除确认和跳转来源设备编辑（无资源页权限的 secadmin 不显示跳转）；设备详情内嵌事件页不显示未接线的全局证据入口；自动清理跳过已忽略记录。升级脚本 upgrade/1.0/snmp-unknown-device-workflow.sql 幂等添加三列与 idx_snmp_unknown_devices_ignored_last_seen，foims-init 建表代码及 check.rs 同步。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、cargo test --workspace、npm run typecheck/build、biome check frontend、oxlint（373 文件 0 警告 0 错误）、git diff --check（不含 ts-rs 既有生成格式）通过；期间修复 foims-init 新索引只登记 check.rs 而未在建表代码创建的遗漏；npm run selfcheck:viz 因本机 Node v24.19.0 未编译 TypeScript 支持报 ERR_NO_TYPESCRIPT，本次未改可视化代码，该项未执行成功。TS 类型 SnmpUnknownDevice/SnmpUnknownDeviceQuery/UpdateUnknownDeviceBody 已生成。版本联动：根 Cargo.toml 0.33.53→0.33.54，foims-snmp 0.1.29→0.1.30，foims-resource 0.1.29→0.1.30，foims-data-management 0.2.15→0.2.16，foims-agent-service 0.1.45→0.1.46，foims-init 0.1.28→0.1.29，frontend/package.json 0.2.7→0.2.8。
部署注意：升级已有数据库前执行上述 SQL；未执行时未知设备列表会因缺列失败。

v0.119.0
2026120915300001
SNMP 端口台账补齐自身接口 MAC/IP，并以探测 IP 纠正人工默认管理口名（y 段 +1，前后端混合）：
1. device_interfaces 新增 if_index/if_name/if_alias/if_type 与 (device_id, if_index) 部分唯一索引，端口同步改以 if_index 幂等（首轮落库仍按 name 兜底回填），并清理本轮未出现、无连线、非托管的陈旧端口；interface_ips 新增 source（manual/snmp），仅 snmp 行随同步清理。升级脚本 upgrade/1.0/snmp-port-inventory.sql 幂等，foims-init 建表与 check.rs 列/索引清单同步。
2. 端口采集新增 ifName/ifAlias/ifType/ifPhysAddress，SnmpPort 输出 if_index/if_name/if_alias/if_type/if_phys_address；新增 IP-MIB 采集（IPv4 ipAdEntIfIndex、IPv6 ipAddressIfIndex），过滤回环/组播/广播/链路本地，产出 SnmpIpEntry。
3. 同步逻辑用 device_probe_ip（最早配置 IP）在 IP-MIB 反查管理口 ifIndex，仅对拥有该 IP 的人工行原地改名并回填 if_index/ifName/ifAlias/ifType，role 为 business/空时置 management，历史重复 SNMP 行在无连线时合并删除；业务口名称不自动改。自身接口 IP 按 if_index 关联端口后落 interface_ips（房间网段优先、全局最长前缀兜底，无匹配只计数不建网段），IP 冲突不抢占，SNMP 自有 IP 支持同设备跨接口迁移。
4. MAC 写入不覆盖已有值；同批同 MAC 仅保留物理以太网且 ifIndex 最小者；已被其他接口占用则跳过并留痕，避免全局唯一索引整批失败。
5. 邻居同步新增 self 过滤：设备把自己接口 MAC 学进 ARP/NDP 的条目不再写入 snmp_neighbor_entries。
6. 前端端口页「从 SNMP 同步端口」改为调用 POST /interfaces/sync-snmp 的服务端权威同步，删除 PortConflictModal 及前端逐端口拼装/冲突弹窗流程；同步后统一失效设备查询。gen-ts-types 再生成 DeviceInterface/DeviceInterfaceWithDevice/SnmpPort/SnmpIpEntry/PortSyncResult。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、cargo test -p foims-snmp（140）、cargo test -p foims-resource device::interface（5）、npm run typecheck、npm run build、oxlint 均通过；biome 对 .vue/JSON 路径按配置忽略（0 文件处理）。版本联动：根 Cargo.toml 0.33.54→0.33.55，foims-models 0.2.24→0.2.25，foims-init 0.1.29→0.1.30，foims-snmp 0.1.30→0.1.31，foims-resource 0.1.30→0.1.31，frontend/package.json 0.2.8→0.2.9。
部署注意：已有数据库需先执行 upgrade/1.0/snmp-port-inventory.sql，否则端口/IP 同步会因缺列与索引失败。

v0.120.0
2026120918222701
修复全局逻辑审计确认的 SNMP 同步数据安全缺陷并清理 i18n 死键/硬拼接（功能 bug 更新，y 段 +1，前后端混合）：
1. 端口采集改以各 IF-MIB 列已观测 ifIndex 并集组装（assemble_ports 纯函数 + 单测）：ifDescr 单列 walk 失败不再抹掉 ifName/状态列已采集到的端口；名称回落 ifDescr→ifName→if{ifIndex}。
2. 自身接口地址采集返回 DeviceIps（entries + v4/v6_collected 各族 walk 成功标记）：SNMP 来源 IP 清理仅对 walk 成功的地址族执行（空快照视为可信），观测到的可用地址（含无网段/映射失败/冲突/落库失败）全部进入保护集合，不再把落库失败或单族失败当成功而误删；两族均失败才整体失败。
3. 重复行 DELETE（管理口纠偏前与陈旧端口清理）增加「无 interface_ips」保护（interface_ips 外键 ON DELETE CASCADE 会级联丢失人工地址），陈旧端口清理另加 monitored=false；管理口更新改走 MAC 占用预检 + execute_row_isolated 单行隔离（if_index/MAC 冲突仅跳过本行不回滚整次同步），mgmt_renamed 仅在新旧名称实际不同才置 true。
4. resolve_interface_subnet 排序改按探测 IP 地址族取对应 masklen（CASE WHEN family(...)=4），修复 GREATEST 对双栈行取两族最大值导致的非最长前缀优先。
5. 同步事务提交前调用 host_monitor::sync_snmp_host_ip 刷新 SNMP 主机行 ip（管理 IP 迁移后不再滞留旧值）；同步消息删除固定 skipped=0 的 sync_all_skipped 分支，有端口写入失败时改用 sync_partial（saved/updated/failed 真实计数）。
6. network.rs 越界 IP 查询失败改用 server.network.check_ips_outside_cidr_failed（不再误报 IPv4 查重失败），越界拒绝改专用键 server.network.ips_outside_cidr（带 count）；operations.rs/x509/helpers.rs 进入 API error/reason 的四处中文改英文技术原因。
7. 后端日志键补齐：log.device.snmp.ips_fetch_failed/port_save_failed/ip_save_failed/mgmt_port_save_failed（原平铺键统一为 device.snmp.* 嵌套命名并补 zh/en 词条，缺失时日志输出裸 key）。
8. 前端 useToast 新增 showErrorWithDetail 失败通知拼接助手（标点由 common.detail_join 模板随语言决定），迁移 68 处 `${t(key)}: ${msg}` 硬拼接与 UsersTab 词串拼接（新增 user.delete_success/delete_failed 语义键）；NeighborModal/LldpModal 内联错误拼接同步改模板；VisualizationPage 自动发现汇总改单模板（auto_discover_done 增 connections 参数，删 connections_unit）。
9. 语言包清理：删除无引用的 help.* 整组、resource_tabs.load_tab_data、device.sync_added/sync_overwritten/sync_skipped/sync_result、device.conflict_* 九键、device.interface.sync_all_skipped；修正 security.app_fail2ban 英文为 "Login lockout"、port_type_invalid 枚举补 hybrid；SnmpEventsModal 失效键 device.direction/downtime 改 device.snmp_events.direction/downtime。zh/en 各 3024 键集合与占位符一致，1409 个静态 t() 引用全部存在。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、cargo test -p foims-snmp（141）、cargo test -p foims-resource device::interface（5）、cargo test -p foims-init、npm run typecheck、npm run build、oxlint（374 文件 0 警告 0 错误）、npx biome check 通过。版本联动：根 Cargo.toml 0.33.55→0.33.56，foims-snmp 0.1.31→0.1.32，foims-resource 0.1.31→0.1.32，foims-init 0.1.30→0.1.31，foims-x509-management 0.3.0→0.3.1，frontend/package.json 0.2.9→0.2.10。数据库结构不变，无需升级 SQL。

v0.120.1
2026121000000001
实施 SNMP 修复方案 P0-A/P0-B（计数器与速率正确性 + 内存链修复，y 段 +1，仅后端）：
1. 新增 crates/foims-snmp/src/core/counter.rs 共享差值判定 counter_delta：位宽分道（CounterWidth）、32 位预算（上限增速×间隔）覆盖 2^32 计数空间判 Ambiguous 不产出速率（高项：无 HC 的 Gbps 链路 300s 不再产出偏低虚假速率）、cur<prev 仅回绕窗口内单次校正否则 Reset、增量超预算 1.1 倍判 Implausible；附 bytes_per_sec_from_bps/max_pps_from_bps。
2. 新增 core/speed.rs 速率归一 normalize_if_speed_bps（0 与 Gauge32 饱和值 4294967295 视为未知）与 format_speed_mbps，ports.rs derive_port_speed/live/profile.rs discover_ports/traffic.rs collect_nets 三处共用（M3）；derive_port_speed 不再对饱和 ifSpeed 产出误导性 4294Mbps。
3. traffic.rs：IfaceCounters 增加 in_width/out_width（serde default 兼容存量状态 JSON），iface_rate_bps 改签名（prev/cur 各带位宽 + cap_bps），位宽跨轮变化差值判 None；错误/丢弃 Counter32 包计数改用最小帧包率物理预算（M2），清零/超预算不产出增量。
4. live/collector.rs：PortCounters 增加位宽字段，实时速率与趋势路径共用同一判定；cpu.rs 删除本地 delta32，cpu_usage_pct 分量 cur<prev 一律视为清零返回 None（M5：重启清零不再按 2^32 回绕校正产出虚假使用率，UCD jiffies 真回绕窗口约 497 天单轮跳过可忽略）。
5. SnmpReader 新增 get_many_classified（传输级/协议级错误分道，async_snmp ErrorKind::Snmp 即代理错误状态）；resource get_rows 批量 GET 失败仅在协议级错误时二分递归隔离被拒绝单 OID（Box::pin 防递归尺寸循环），单行缺失不再中止整族（M4），全部被拒才 Empty；传输级失败立即返回。
6. get_rows 列签名改为 &[(Oid, indexed)]：标量列（indexed=false）直取原始 OID 不再拼上行索引（C1：标量 percent/entity 定向采样隔轮丢失修复），mem.rs exec_percent/exec_entity、storage/sensors/temp/cpu 各调用点同步；mem exec_percent total 改为可选（C2：无 total 候选退化为仅百分比口径，读数只含 usage_percent 多行算术平均，used/free/total 为 None），TrendResources/SnmpSnapshot 增加 mem_usage_pct 承载仅百分比读数，agent-service 热列 mem_pct 以字节聚合优先、仅百分比口径回退读数；generic.toml 两条 UCD 池候选 total/free 标量字段补 indexed=false（C3）。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test -p foims-snmp（148）、cargo test -p foims-agent-service（115）通过。版本联动：根 Cargo.toml 0.33.56→0.33.57，foims-snmp 0.1.32→0.1.33，foims-agent-service 0.1.46→0.1.47。数据库结构不变，无需升级 SQL。

v0.121.0
2026121001210001
实施 SNMP 修复方案 P0-C 台账自动同步（y 段 +1，前后端混合）：
1. foims-common 新增 [snmp.inventory] 配置段（SnmpInventoryConfig）：enabled=false 默认关闭、interval_secs=3600（60 的倍数，300-3600）、jitter_secs=90、max_concurrency=2、sections 默认全段（ports/vlans/lag/poe/cdp/lldp/entities，空列表=全关）；validate_runtime 校验间隔倍数与区间、抖动不超间隔、并发 1-64、段名白名单；cron_expression() 由间隔推导 6 段 cron（分钟步进 5-59，≥3600 每小时整点）；config.toml.example 同步示例段。
2. 台账同步「服务函数化」：foims-resource 七个手动同步 handler（ports/vlans/lag/poe/cdp/lldp/entities）拆为 *_inner(pool, device_id[, lldp_timeout_secs]) 服务函数（返回 SyncCounts/LldpSyncCounts/PortSyncOutcome 计数），axum handler 仅保留参数解包、回读清单与结果消息组装；ports 段计数结构新增 ports_collected 供「设备无端口」消息判定；事件产出（PoE 断电/CDP 增删）随 inner 保留。
3. 新系统任务 snmp_inventory_sync（SnmpInventorySyncTaskExecutor，注册进 TaskRegistry，SystemTaskSeed 9→10 条）：选择已配置 SNMP 凭据（community 或 username 非空）的设备，按 max_concurrency 信号量小并发 + jitter 随机抖动启动，按固定段序执行 ports(+自身 IP)→vlans→lag→poe→cdp→lldp→entities；单设备单段失败隔离计数（warn 日志），任务摘要（设备数/全段成功/含失败段/失败段数/累计写入）写入 last_result；开关关闭或段集为空时 no-op；与 mac_sync 职责边界不变（不写邻居表）。
4. 系统设置页 SNMP 卡片（SnmpTrapCard.vue）扩展为 SNMP 服务卡片：新增「台账自动同步」区（启用开关/周期/抖动/并发/7 个段复选，保存前与后端同口径校验）；卡片标题与保存文案去 Trap 专名化（i18n zh/en snmp_trap.inventory_* 等 20 键）；server.task.inventory_* 任务消息与 scheduled_tasks.task_types.snmp_inventory_sync 标签 zh/en 补齐；system.css 新增段复选横向换行样式。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test -p foims-common（166 含新增 cron/默认值单测）、cargo test -p foims-resource（68）、cargo test -p foims --lib（41）、npm run typecheck、npm run build 通过。版本联动：根 Cargo.toml 0.33.57→0.33.58，foims-common 0.3.27→0.3.28，foims-resource 0.1.32→0.1.33，frontend/package.json 0.2.10→0.2.11。数据库结构不变，无需升级 SQL。

v0.122.0
2026121012000001
实施 SNMP 修复方案 §5 P1-1 FDB 本机学习口（报告 E6/D2/§11，y 段 +1，前后端混合）：
1. 新表 snmp_fdb_entries（FDB 原始观测：device/mac/vlan/bridge_port/if_index/fdb_status/first_seen/last_seen，唯一 (device_id, mac, vlan, if_index)）；snmp_neighbor_entries 增 local_if_index/local_interface_id(local_source/local_port_count 四列承载本机学习口归属。建表 SQL 同步 foims-init device_snmp.rs + indexes.rs（idx_snmp_neighbor_entries_local_interface、idx_snmp_fdb_entries_device_if/device_mac）+ check.rs 必需表/列/索引清单；存量库执行 upgrade/1.0/snmp-fdb-local-port.sql（幂等）。
2. 采集层 neighbor_table.rs：walk_vlan_map 改 walk_fdb_map（Q-BRIDGE dot1qTpFdbPort/Status + dot1qVlanFdbId + dot1dBasePortIfIndex 优先，BRIDGE dot1dTpFdbPort/Status 回退 vlan_id=0），单轮上限 50,000 超限置 truncated；get_neighbor_table_via_snmp 改返回 NeighborCollectResult（entries + fdb_entries + fdb_truncated + fdb_failed），FDB 失败不阻断 ARP/NDP；NeighborEntry 增 if_index（观测实例 ifIndex，降级归属用）；OID 补 dot1qTpFdbStatus/dot1dTpFdbPort/dot1dTpFdbStatus。
3. 落库层 mac.rs：FDB 单批原子 upsert（unnest 数组 + SAVEPOINT 隔离，失败仅降级归属）；仅完整采集且写入成功时按 last_seen < 本轮时间清理旧快照（截断/失败轮保留旧快照待下轮收敛）；归属决策纯函数 decide_local_attribution（LLDP chassis MAC 命中 device_lldps → 本地端口优先；FDB learned 候选次之，主端口取 ifIndex 最小、排除三层虚拟口与未映射项，local_port_count 记端口数；无证据降级 ARP/NDP）；self 过滤沿用接口 MAC 集合；读回查询 LEFT JOIN device_interfaces 带 local_interface_name。
4. 前端：NeighborModal MAC 表与拓扑设备详情 MAC 页签新增「学习本机接口/来源/关联端口数」列；设备详情端口行点击反查该端口学习到的 MAC（切入 MAC 页签带过滤条可清除）；gen-ts-types 再生成 SnmpMac.ts；i18n zh/en 新增 device.mac_learn_interface/mac_learn_source/mac_port_count/mac_filter_port/mac_filter_clear；visualization.css 补端口行可点击与过滤条样式。
5. 修复 foims-common config.rs clippy is_multiple_of lint（§4 遗留，顺带 foims-common 版本 z 联动）。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace（全绿，含 neighbor_table 16 项与归属决策 4 项新增单测）、bash da-scripts/gen-ts-types.sh（TS_RS_EXPORT_DIR/TS_RS_LARGE_INT=number 口径）、npm run typecheck、npm run build、oxlint、biome 通过。版本联动：根 Cargo.toml 0.33.58→0.33.59，foims-models 0.2.25→0.2.26，foims-snmp 0.1.33→0.1.34，foims-resource 0.1.33→0.1.34，foims-init 0.1.31→0.1.32，foims-common 0.3.28→0.3.29，frontend/package.json 0.2.11→0.2.12。
部署注意：已有数据库需先执行 upgrade/1.0/snmp-fdb-local-port.sql，否则 MAC 同步因缺列失败。

v0.123.0
2026121012300001
实施 SNMP 修复方案 §7 P1-3 LLDP 同端口多邻居（报告 E10，y 段 +1，前后端混合）：
1. 采集层 lldp.rs：LldpNeighbor 保留 lldpRemIndex（lldpRemTable 索引第三段，i32 溢出按 0 兜底），同端口多邻居不再在组装层合并丢失。
2. device_lldps 唯一键改 (device_id, local_port, rem_index)，rem_index INTEGER NOT NULL DEFAULT 0；建表 SQL 同步 foims-init device_snmp.rs + check.rs 列清单；存量库执行 upgrade/1.0/lldp-rem-index.sql（先按旧键每 (device_id, local_port) 保留 (updated_at,id) 最大一行去重，再重建唯一约束，幂等）。
3. 落库层 lldp.rs：upsert ON CONFLICT 改 (device_id, local_port, rem_index)；消失邻居清理改按 (local_port, rem_index) 对（unnest 数组 NOT EXISTS），同端口其余邻居不再误删。
4. 前端：gen-ts-types 再生成 DeviceLldp.ts；LldpModal 与拓扑设备详情 LLDP 页签新增「邻居索引」列（i18n device.lldp_rem_index zh/en），同端口多邻居按行展开。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿、npm run typecheck、npm run build、oxlint 通过。版本联动：根 Cargo.toml 0.33.59→0.33.60，foims-models 0.2.26→0.2.27，foims-snmp 0.1.34→0.1.35，foims-resource 0.1.34→0.1.35，foims-init 0.1.32→0.1.33，frontend/package.json 0.2.12→0.2.13。
部署注意：已有数据库需先执行 upgrade/1.0/lldp-rem-index.sql，否则 LLDP 同步 ON CONFLICT 会因缺列/旧唯一键失败。

v0.124.0
2026121014000001
实施 SNMP 修复方案 §8 P1-4 LLDP/CDP 拓扑链路候选（报告 E18/D3 闭环，y 段 +1，前后端混合）：
1. 新表 topology_link_candidates（来源 lldp/cdp、本端设备/端口/接口、对端设备/chassis/端口、置信度 high|medium|low、状态 pending|accepted|rejected、证据 JSONB）；幂等键为表达式唯一索引 uq_topology_link_candidates_key（device_id + COALESCE(local_interface_id,nil) + discovery_source + peer_chassis_id + COALESCE(peer_port_id,'')）；建表 SQL 同步 foims-init topology.rs + check.rs（表/列/索引），存量库执行 upgrade/1.0/topology-link-candidates.sql（幂等）。
2. 生成器（foims-visualization/topology.rs）：refresh_link_candidates 读 device_lldps/device_cdps/device_interfaces/devices 全量快照，纯函数 generate_link_candidates 匹配——LLDP chassis MAC 命中接口台账识别对端、双向命中（对端 LLDP 指回且端口对应）=high，单侧=medium，chassis 非 MAC/不可解析=low；CDP 按邻居设备名/主机名文本匹配=medium；落库先 UPDATE 后 INSERT（status 不回退），本轮未再观测到的 pending 候选按快照口径清理（accepted/rejected 保留）。单测 4 项覆盖双向/单侧/CDP/去重。
3. 动作与 API：GET/POST /api/resources/topology/link-candidates（列表带 status 过滤白名单 / 手动重生成）、POST .../{id}/accept（pending 候选写 cable_links，端点按 UUID 排序满足 chk_cable_links_canonical，ON CONFLICT DO NOTHING 容忍重复接受；端点未解析 400）、POST .../{id}/reject；http.rs 泛型 handler + routes 注册。
4. 任务编排：SnmpInventorySyncTaskExecutor 在本轮 sections 含 lldp/cdp 时于台账同步后调用 refresh_link_candidates，失败仅记日志不影响同步结果。
5. 前端：拓扑页工具栏新增「链路发现候选」入口，新组件 LinkCandidatesModal.vue（状态过滤/重生成/证据展示/接受/拒绝，接受后刷新拓扑连线）；api/visualization.ts 增 4 个候选接口；gen-ts-types 生成 TopologyLinkCandidate/LinkCandidateGenerateResult；i18n zh/en 增 viz.candidates_* 与 server.visualization.candidate_*；visualization.css 补工具条与证据列样式。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿、TS_RS_EXPORT_DIR 口径 export_bindings、npm run typecheck、npm run build、oxlint、biome 通过。版本联动：根 Cargo.toml 0.33.60→0.33.61，foims-init 0.1.33→0.1.34，foims-visualization 0.2.9→0.2.10（新增 chrono 依赖），frontend/package.json 0.2.13→0.2.14。
部署注意：已有数据库需先执行 upgrade/1.0/topology-link-candidates.sql，否则候选相关接口/任务因缺表失败。

v0.125.0
2026121016000001
实施 SNMP 修复方案 §9 P1-5 运行态能力（报告 F1/F2/F3，y 段 +1，前后端混合）：
1. 新表五张（foims-init device_snmp.rs + indexes.rs + check.rs 表/列/索引清单，存量库 upgrade/1.0/snmp-runtime-state.sql 幂等）：device_stp_bridge（STP 桥级快照，device_id 主键）/device_stp_ports（STP 端口快照，唯一 (device_id, if_index)）/device_interface_quality（EtherLike 链路质量快照，唯一 (device_id, if_index)，含 errors_delta/collisions_delta/prev_collected_at）/device_snmp_status（轮询健康状态，device_id 主键）/device_snmp_poll_daily（按日计划/成功计数，可用率分子分母）。
2. F1 STP 采集（foims-snmp collect/topology/stp.rs）：walk dot1dStpPortTable（state/enable/pathCost/designatedRoot/Bridge/Port/forwardTransitions）+ GET 桥级标量 + dot1dBasePortIfIndex 映射桥端口→ifIndex；OID 按 RFC 4188 修正报告 §5.1 的 dot1dStpPriority 标注（17.2.2.0 而非 17.2.1.2.0）；非网桥设备空快照跳过落库不记失败；foims-resource device/stp.rs 事务内覆盖式 upsert + 消失端口清理，GET /devices/{id}/stp 与 POST .../stp/sync 路由；台账自动同步段白名单增 stp（INVENTORY_SECTIONS 7→8，config.toml.example 同步），task_executors 增 stp 分支。
3. F2 链路质量：foims-snmp collect/topology/etherlike.rs walk dot3StatsTable（alignment/fcs/单次/多次/迟到/过度冲突/载波/超长帧/内部MAC接收/符号错误 + 双工），设备不支持整组跳过；snmp_poll.rs 在趋势轮询内追加采集并落库，增量走 core/counter.rs 新增 low_rate_counter_delta（低速计数器单次回绕校正 + 包率物理预算，理由：错误类计数器自身回绕物理不可达，标准 32 位判定在 5min 预算下整轮 Ambiguous 会致特性失效），任一列不可信整组 NULL；GET /devices/{id}/interface-quality 联查端口名。
4. F3 轮询健康：snmp_poll.rs poll_and_upsert 拆分 poll_device（成功返回建会话到系统组读取完成的 rtt_ms，失败返回原因文本），成败均 upsert device_snmp_status（last_poll_at/last_success_at/last_error/consecutive_failures/rtt_ms/collect_flags）并累加 device_snmp_poll_daily 按日计数；GET /devices/{id}/snmp-status 返回状态 + 24h/7d 可用率（分母为计划轮次，无计划轮次返回 null 避免新设备误报 100%）。
5. 前端：DeviceSnmpModal 页签 9→12（STP/链路质量/采集健康），新组件 StpModal.vue（桥标量摘要 + 端口状态徽标，forwarding 绿/blocking 红环路风险）、QualityModal.vue（错误/冲突累计与增量、双工）、SnmpHealthModal.vue（最近采集/失败原因/响应时延/可用率）；i18n zh/en 新增 device.stp.*/device.quality.*/device.snmp_health.* 与 server.device.stp.*/quality.*/snmp_health.*；gen-ts-types 生成 DeviceStpBridge/DeviceStpPort/DeviceStpView/DeviceInterfaceQuality/DeviceSnmpStatus/DeviceSnmpAvailability/DeviceSnmpHealth（collect_flags ts 覆盖 unknown 规避递归 JsonValue 深度实例化）。
6. 顺带修复 §5/§8 批次遗留 lint 与测试问题（-D warnings 下暴露）：routes/mod.rs 单 .route() 误并三组路由致测试目标编译失败（拆分为三条）；foims-visualization 拓扑候选 unused import/variable、collapsible_if、CDP fixture 缺主机名与同键去重测试口径（连接键含对端 chassis，不同 chassis 各自成键）；foims-common config.rs 测试 field_reassign_with_default；foims-snmp neighbor_table doc_lazy_continuation；foims-resource mac.rs type_complexity 且 lib.rs 补 cfg_attr(test) unwrap/expect 豁免（与其他 crate 同口径）。
验收偏差说明：F2 阈值告警接线与 F1 端口抽屉徽标/设备列表健康徽标未在本批实现（验收标准「STP/链路质量/健康状态在设备页可见」已达成），待 §6/§10 后续批次评估接线。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿（新增 stp 2 项/etherlike 1 项/counter 1 项/可用率 1 项单测）、export_bindings、npm run typecheck、npm run build、oxlint、biome 通过。版本联动：根 Cargo.toml 0.33.61→0.33.62，foims-snmp 0.1.35→0.1.36，foims-models 0.2.27→0.2.28，foims-init 0.1.34→0.1.35，foims-resource 0.1.35→0.1.36，foims-agent-service 0.1.47→0.1.48，foims-visualization 0.2.10→0.2.11，foims-common 0.3.29→0.3.30，frontend/package.json 0.2.14→0.2.15。
部署注意：已有数据库需先执行 upgrade/1.0/snmp-runtime-state.sql，否则 STP 同步/链路质量/轮询健康落库因缺表失败；[snmp.inventory] 若显式配置 sections 需追加 "stp" 段（未配置则默认全段含 stp）。

v0.126.0
2026121003262101
实施 SNMP 修复方案 §6 P1-2 MAC 优先认领（报告 D3 闭环，y 段 +1，前后端混合）：
1. 新表 mac_ip_bindings（观测来源交换机 device_id + 认领网口 device_interface_id + ip_address/mac_address/state(bound|conflict)/evidence JSONB，唯一 (device_id, ip_address)，网口删除级联清绑定）；foims-init device_snmp.rs 建表 + indexes.rs 二级索引 + check.rs 表/列/索引清单，存量库 upgrade/1.0/mac-ip-bindings.sql（幂等）。
2. 认领决策纯函数 decide_mac_claim（mac_sync.rs，6 项单测）：MAC 归一反查 device_interfaces——未命中不产绑定（保持现有 IP 锚逻辑）；唯一命中且 IP 未登记或登记在同网口 → bound（同 MAC 换 IP 自动归位）；唯一命中但 IP 已登记到其他网口 → conflict（不抢占人工 IP，interface_ips 零写入）；命中多网口 → conflict（duplicate_mac）。
3. sync_switch_macs 接入 apply_mac_claims：邻居观测剔链路本地/组播后逐条决策，单语句 unnest 批量 upsert（绑定/冲突证据含 claim_source=mac_reverse|ip_registered、冲突 reason、候选/登记网口名）；变更检测仅绑定新建或网口/状态变化时产出事件与计数，稳态轮次零事件；全量拉取清理本轮未认领绑定（解绑跟随 MAC 注销），子网拉取为部分快照跳过清理；事件 mac_ip_bound(info)/mac_ip_conflict(warning) 常量入 foims-models，事务提交后经 record_events 落 snmp_events（30 分钟抑制窗口生效）；空观测路径由回滚改为提交（认领绑定仍需落库）。
4. MacSyncResult 增 bound_count/conflict_count，pull 聚合与 server.ip.mac_sync_completed 文案（zh/en）补绑定/冲突计数。
5. 前端 NeighborModal IPv4/IPv6 表增「绑定状态/绑定证据」两列（SnmpMac 增 binding_state/binding_evidence，两处查询 LEFT JOIN mac_ip_bindings；证据 JSONB 以 #[ts(type="unknown")] 导出规避递归 JsonValue 深度实例化，前端 unknown 收窄）；i18n zh/en 增 device.mac_binding_*/mac_conflict_*。
6. 顺带修复 foims-init 建表顺序缺陷（v0.122.0 引入）：device_snmp::create 原位于 device_interfaces::create 之前，而 snmp_neighbor_entries.local_interface_id 外键引用后者，全新部署初始化必败；调整为 device_interfaces 之后创建（mac_ip_bindings 同依赖该顺序）。
验收：同 MAC 换 IP 自动归位（未登记新 IP 产 bound 绑定）；冲突不抢占人工 IP（conflict 态 + 事件，interface_ips 不动）；绑定事件可追溯（snmp_events 可查，MAC 页证据列展示认领接口/冲突原因）。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿（新增认领决策 6 项单测）、export_bindings、npm run typecheck、npm run build、oxlint 通过。版本联动：根 Cargo.toml 0.33.62→0.33.63，foims-models 0.2.28→0.2.29，foims-init 0.1.35→0.1.36，foims-resource 0.1.36→0.1.37，frontend/package.json 0.2.15→0.2.16。
部署注意：已有数据库需先执行 upgrade/1.0/mac-ip-bindings.sql，否则 MAC 页查询/认领落库因缺表失败；全新部署由 foims-init 直接建表（含顺序修复）。

v0.127.0
2026121012000001
实施 SNMP 修复方案 §10 批次1（E3 + E19 + F5/F6，y 段 +1，前后端混合）：
1. E3 physical_type 映射（foims-resource/device/interface.rs 纯函数 map_physical_type，11 项断言单测）：ifType 24/53/131/136→virtual、71→wifi；以太网类 6/62/117 按 ifDescr 关键词（sfp/xfp/qsfp/fiber/fibre/光/basex/base-x）区分光口→sfp、否则 rj45；其余→other。同步路径双写：新端口按映射落库；存量行仅在「本轮判虚拟」或「历史值为 other」时覆盖（人工设置的 rj45/sfp 等不被抢占）。
2. E19 数据导出/清理覆盖（foims-data-management）：spec.rs 新增 7 张 TableSpec（device_entities/device_sensors/device_vlans/device_cdps/device_lags/device_poe_ports/snmp_events，均仅引用 devices；JSONB 成员数组、occurred_at 事实时间原样导出导入），modules.rs device 模块表清单 7→14；import/resolve.rs upsert_row 增两条路由——snmp_events 无唯一约束、device_cdps.neighbor_device_id 可空参与唯一键，均走 IS NOT DISTINCT FROM 匹配路径（同 positions.cabinet_id 口径），避免 ON CONFLICT 规格失配报错。
3. F5 设备时间偏差：oids.rs 增 hr_system_date；foims-snmp collect/metrics.rs 纯函数 hr_system_date_offset_secs（DateAndTime 8/11 字节解析，11 字节按携带时区换算 UTC、8 字节视为 UTC，6 项断言单测）；snmp_poll.rs 每轮 GET hrSystemDate 计算偏差秒，成功轮写入 device_snmp_status 新列 time_offset_secs（INTEGER，失败轮不覆盖）；NTP 状态 OID 需真机核对，首版不做（报告 §5.5 口径）。
4. F6 链路稳定性：oids.rs 增 if_last_change；collect/topology/ports.rs 并发 walk ifLastChange + GET sysUpTime（与 ifLastChange 同钟口径），纯函数 if_last_change_at 换算绝对时刻（last_change>uptime 回绕期返回 None 不猜测，回归单测并入 assemble_ports 用例）；SnmpPort/DeviceInterface/DeviceInterfaceWithDevice 增 last_change_at，DeviceInterface 另增 #[sqlx(default)] flap_count_24h（仅 /nics 查询经 LATERAL 统计 snmp_events 24h link_flip 按设备+端口名联出）；同步路径 UPDATE COALESCE 保留旧值、INSERT 直写。
5. 数据库：device_interfaces 增 last_change_at TIMESTAMPTZ、device_snmp_status 增 time_offset_secs INTEGER；foims-init 两处建表 + check.rs 列清单同步，存量库 upgrade/1.0/snmp-clock-link-stability.sql（幂等）。
6. 前端：gen-ts-types 再生成 SnmpPort/DeviceInterface/DeviceInterfaceWithDevice/DeviceSnmpStatus；UnifiedDevicePortsModal 端口 tooltip 增「最近链路变化/24h 翻动次数」两行；SnmpHealthModal 增「时间同步」行（≤60s 显示正常，超限显示偏差秒）；i18n zh/en 增 device.last_change_at/flap_count_24h 与 device.snmp_health.time_sync*。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿（新增 hrSystemDate 解析/ifLastChange 换算/physical_type 映射单测）、export_bindings、npm run typecheck、npm run build、oxlint、biome 通过。版本联动：根 Cargo.toml 0.33.63→0.33.64，foims-snmp 0.1.36→0.1.37，foims-models 0.2.29→0.2.30，foims-init 0.1.36→0.1.37，foims-resource 0.1.37→0.1.38，foims-agent-service 0.1.48→0.1.49，foims-data-management 0.2.16→0.2.17，frontend/package.json 0.2.16→0.2.17。
部署注意：已有数据库需先执行 upgrade/1.0/snmp-clock-link-stability.sql，否则端口同步/轮询健康落库因缺列失败；存量端口的 physical_type 将在下一次 SNMP 端口同步时自动从 other 补映射为 rj45/sfp/wifi（人工设置值不覆盖）。

v0.128.0
2026121014000001
实施 SNMP 修复方案 §10 批次2（E5/E7/E8/E9/E11/E12/E13/E14 台账能力补齐，y 段 +1，前后端混合）：
1. E5/E7 VLAN：collect/topology/vlan.rs 并发 walk ifName/ifDescr 与 dot1qVlanCurrentEgressPorts，VlanRecord 增 member_names（ifName 优先、ifDescr 回退、ifIndex 占位）与 current_member_ports（仅对静态台账行标注运行态成员，动态-only VLAN 不建行）；device_vlans 增 member_names/current_member_ports JSONB 列，同步 INSERT/UPDATE 双写；VlanLedgerModal 增成员端口名列 + 运行态与配置成员不一致计数提示。
2. E8 LLDP：oids 增 lldp_rem_man_addr（1.0.8802.1.1.2.1.4.2.1.2），实例尾段= subtype+ManAddr 字节弧、按值长度从尾部反推 (local,rem) 键，同键优先 IPv4（地址族 1）；LldpNeighbor/DeviceLldp 增 neighbor_mgmt_address，device_lldps 增 VARCHAR(64) 列，LLDP 同步落库；LldpModal 增邻居管理地址列。
3. E9 包级计数/CDP：traffic.rs 同一 ifTable walk 增解析 col11/15/17（收发 unicast/未知协议）与 col21 ifOutQLen（Gauge 当前态），ifXTable 增 col2-5 组播/广播包计数；IfaceCounters 增 in_pkts/out_pkts/unknown_protos（存量状态 JSON serde default 兼容），NetRate 增 pkts_in_pps/pkts_out_pps（三列合计差值/秒）/unknown_protos_delta/out_qlen，趋势快照 nets JSON 增 packets/out_qlen；CDP walk 增 cdpCacheNativeVLAN（col 11），CdpRecord/DeviceCdp 增 native_vlan，device_cdps 增 INTEGER 列，CdpModal 增 Native VLAN 列。
4. E11 LACP：oids 增 dot3ad_agg_port_actor_oper_state（…1.2.1.1.21），纯函数 lacp_state_text 按成员 collecting|distributing 位聚合（全转发=distributing/部分=degraded/无=down/全未知=None 不伪造状态，单测覆盖）；get_lags_via_snmp 填充既有 device_lags.lacp_state 列，LagModal 无需改动。
5. E12 PoE：walk 增 pethPsePortPowerPriority(col4)/PowerPairs(col5) 与 pethMainPseTable col2/4（容量/实测瓦）；get_poe_ports_via_snmp 返回值扩为 (ports, PoeBudget)；新表 device_poe_budget（device_id PK，capacity_watts/consumed_watts，覆盖式 upsert 且 COALESCE 保留上轮有效读数），device_poe_ports 增 power_priority/power_pairs；GET /poe 响应改 {ports, budget}；PoeModal 增优先级/线对列与预算行。
6. E13 实体/传感器：oids 增 ent_alias_mapping_identifier（47.1.3.2.1.2），collect_entities 并发 walk 别名映射（实例尾 2 弧=逻辑实体.ifIndex），EntityRecord/DeviceEntity 增 interface_ifindexes JSONB；纯函数 sensor_unit 按 entPhySensorType 映射单位（3V/4A/5W/6Hz/7℃/8%RH/9rpm/10cmm），SensorRecord/DeviceSensor 增 sensor_unit VARCHAR(16)；EntityModal 实体表增关联接口列、传感器表增单位/采集时间列。
7. E14 磁盘 IO：oids 增 UCD-DISKIO-MIB diskIODevice/Reads/Writes 三列，collect() 第四路并发 walk，纯函数 match_disk_io（basename 优先、子串回退）对齐 hrStorage 磁盘行、disk_io_iops 差值算 IOPS（回绕/非正间隔→None）；SnmpState 增 disk_io 计数状态（serde default），DiskRow 增 read_iops/write_iops 并进快照 JSON（此前恒 Null）；util_pct 无 UCD 口径维持 Null。
8. 数据库：device_lldps/device_vlans/device_cdps/device_poe_ports/device_entities/device_sensors 各增列 + 新表 device_poe_budget；foims-init 建表与 check.rs 列/表清单同步；存量库 upgrade/1.0/snmp-ledger-capabilities.sql（幂等）；E19 导出规格同步补 member_names/current_member_ports/interface_ifindexes/sensor_unit。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿、export_bindings、npm run typecheck/build、oxlint（383 文件 0 警告）、biome 通过。版本联动：根 Cargo.toml 0.33.64→0.33.65，foims-snmp 0.1.37→0.1.38，foims-models 0.2.30→0.2.31，foims-init 0.1.37→0.1.38，foims-resource 0.1.38→0.1.39，foims-data-management 0.2.17→0.2.18，frontend/package.json 0.2.17→0.2.18。
部署注意：已有数据库需先执行 upgrade/1.0/snmp-ledger-capabilities.sql，否则 VLAN/LLDP/CDP/PoE/实体同步与 PoE 列表接口将因缺列失败；GET /poe 响应结构由数组改为 {ports, budget}（前端 PoeModal 已同步适配）。

v0.129.0
2026121015000001
实施 SNMP 修复方案 §10 批次3（E15 Trap 持久化与外发，y 段 +1，前后端混合）：
1. 落 snmp_events：agent-service/trap.rs 站内通知成功落库后新增 record_trap_event——来源 IP 经 device_interfaces+interface_ips 反查台账设备（未匹配设备的通知不入事实表，避免外部来源撑爆），INSERT event_type=trap_received（foims-models 新常量 SNMP_EVENT_TRAP_RECEIVED）、severity 纯函数 trap_event_severity（linkDown/authenticationFailure/egpNeighborLoss→warning，其余→info）、detail JSONB 携带 source/version/kind/trap_oid/trap_name/varbinds；纯函数 standard_trap_name 映射标准 Trap OID（1.3.6.1.6.3.1.1.5.1-7，企业私有 OID 无标准名），单测覆盖。
2. 按配置外发：push_trap_external 经 foims_notify::push 双渠道（邮件+Webhook）分发，NotifyKind::SnmpEvent、订阅范围由 NotifyScope.snmp_event 门控（系统-通知配置页既有开关即「按配置」，无新增配置键）；文案发送方内联中英双语文案（与观测事件外发同口径）；落库/外发失败均仅记日志，不影响已完成的站内通知。
3. 冷却语义不变：落事件与外发同站内通知共用同一冷却窗口（cooldown_secs>0 且站内通知写入成功才标记），重复 Trap 不重复入库/外发。
4. 前端：SnmpEventsModal 事件类型筛选与列表增 trap_received，detail 摘要增 Trap 类型/版本/来源三段；i18n zh/en 增 device.snmp_events.type_trap_received/trap_name/trap_version/trap_source。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿（新增 standard_trap_name/trap_event_severity 单测）、npm run typecheck/build、oxlint（383 文件 0 警告）、biome 通过；本批无 ts_rs 类型变更，生成物无需再生成。版本联动：根 Cargo.toml 0.33.65→0.33.66，foims-models 0.2.31→0.2.32，foims-agent-service 0.1.49→0.1.50，frontend/package.json 0.2.18→0.2.19。
无表结构变更：trap_received 复用 snmp_events 既有列（interface 为 NULL），存量库无需执行升级脚本。

v0.129.1
2026121007150001
SNMP 审计报告实施后独立复核与回归修复（普通缺陷修复，z 段 +1，前后端混合）：
1. 修复 Q-BRIDGE FDB 实例解析：RFC 4363 标准索引为 FdbId+6 MAC（20 弧），原实现误要求额外 VLAN 弧（21 弧），导致标准设备 FDB 行全部跳过；现接受 20 弧并兼容 21 弧厂商形态，补标准/扩展回归用例。
2. 修复 LLDP 管理地址采集：lldpRemManAddr 为 not-accessible，改从 lldpRemManAddrSubtype 行的 OID 索引解析 TimeMark/LocalPort/RemIndex/Family/Len/Address，支持 IPv4/IPv6 与有无 TimeMark，补构造实例测试。
3. 修复 MAC 优先认领同 IP 多 MAC 的批量 upsert 冲突：mac_ip_bindings 唯一键为 (device_id,ip)，原逐 MAC 行会触发同键二次更新并回滚整个 mac_sync；现按 IP 合并，冲突优先，多 MAC 指向不同网口或存在未登记 MAC 时不自动绑定，每 IP 仅一行并补单测；事件详情补 IP。
4. lldp-rem-index.sql 改为仅在新唯一键不存在时执行首次去重与约束迁移，重复执行不再报 duplicate constraint，也不会误删同端口 rem_index 不同的多邻居。
5. 事件中心补 mac_ip_bound/mac_ip_conflict 筛选、zh/en 类型文案与认领原因/候选网口详情；冲突原因映射收敛到 formatter.ts 的 macClaimReasonLabel，NeighborModal 与 SnmpEventsModal 共用。
6. 清理 C4/C5/C6 存量配置：5 处列表字面量 probe 改等价 regex；删除 epson-scanner ASCII 编码 OID、netgear 拼接前缀、apc-epdu enterprise 0 前缀。
7. 审计报告状态按 v0.120-v0.129 实施结果更新；按 RFC 4188 纠正 STP 桥组标量 OID（Priority=17.2.2.0，TimeSince/TopChanges/Root=17.2.3..7.0），新增 §15 记录 R1-R7 与未接线边界；删除本文件重复的 v0.129.0 条目。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test --workspace 全绿、gen-ts-types 无新增漂移、npm run typecheck/build、oxlint（383 文件 0 警告 0 错误）通过；未连接真机，厂商 OID 差异仍需现场验收。版本：仅 dev_version z+1，根 Cargo.toml 0.33.66、受影响 crate 与 frontend/package.json 均不联动。

v0.129.2
2026121017455001
修复全新部署初始化向导建表失败「系统初始化失败」（普通缺陷修复，z 段 +1，仅后端）：
1. 根因：uq_topology_connections_physical 唯一索引的端口换向表达式用裸 CASE WHEN…END 作索引键元素，PostgreSQL 索引键/ON CONFLICT 推断只接受列名、函数调用或括号包裹的表达式，解析报 42601「语法错误 在 CASE 或附近」；全新建库 create_tables 在此中断（报错行号 1241 为 sqlx 对 PG 错误字段的无害透传，定位以 position=233 为准），初始化向导第 3/4 步均 500。
2. 修复三处同一模式：foims-init schema/tables/topology.rs 索引 DDL 两个 CASE 各包一层括号；upgrade/1.0/audit-remediation.sql 第 5 节同款裸 CASE 同步加括号（存量库执行该脚本同样会失败）；foims-data-management import/resolve.rs 的 topology_connections physical 分支 ON CONFLICT 冲突推断列同步加括号（导入路径此前同样 42601）。
3. 临时复现验证（已清理）：测试库上调用真实 create_tables，修复前复现 42601/position 233，修复后 create_tables + validate_table_columns + check_required_tables_exist 全部通过；PG16 psql 验证带括号 CASE 的唯一索引与 ON CONFLICT 推断均合法；check.rs 期望索引定义（CURRENT_PHYSICAL_INDEX_DEF 与片段标记）本就含括号形态，无需变更；check_has_data 对缺 users 表安全返回 false，上次失败残留的半套空表可被重建路径正常处理。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、foims-init/foims-data-management 测试全绿（29+64）；重编译部署 /usr/bin/foims 并重启，/api/auth/init-status 与 /api/init/check-pgsql 正常，服务处于初始化模式待向导重试。版本：仅 dev_version z+1，根 Cargo.toml 0.33.66、frontend/package.json 均不联动。

v0.129.3
2026121022240701
代码组织命名对齐（纯结构性改名，无行为变化，z 段 +1，仅后端）：
1. foims-init 建表文件 tables/ips.rs → tables/interface_ips.rs，对齐同目录「文件名=表名」惯例（devices.rs→devices 等）；mod.rs 声明/调用与 check.rs 注释同步。
2. foims-collect-service（原 foims-agent-service）模块 api.rs → config_package_api.rs：该文件实际仅为「Agent 配置包下载 API」，与 agents_api.rs/live_api.rs 并列时名字过于泛化；lib.rs 模块声明保持字母序，routes/mod.rs 引用同步。
3. crate 改名 foims-agent-service → foims-collect-service：crate 实际承载 Agent 接收 + SNMP/IPMI 采集 + Trap 接收 + 实时快照 + 降采样聚合（lib.rs 自述「数据采集服务」已超出 agent-service 之名），改为名实相符；目录 git mv、crate Cargo.toml name、根 Cargo.toml members/workspace 依赖/注释、6 个主程序源文件 use 路径、其余 crate 现行注释（foims-snmp/foims-ipmi/foims-notify/foims-x509-management）、docs/document.md 同步。
4. 有意保留：system_configs 的 agent_service 配置键与 packaging.rs 的 foims-agent.service systemd 单元名（运行时/DB 值，改名会破坏存量部署）；dev_version 历史条目不回写。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings（0 错误）、cargo test -p foims-init（64）/ -p foims-collect-service（117）全绿；无 DB 结构与载荷类型变更。版本：仅 dev_version z+1，根 Cargo.toml 0.33.66、frontend/package.json 均不联动。

v0.129.4
2026121204241301
注释清理与用户手册完善（文档/注释修改，z 段 +1）：
1. 清理第一方 Rust/TS/Vue/CSS/Shell 注释：删除名称直译、步骤复述、注释掉的死代码、纯装饰分隔线和旧 HTML/JS 移植出处；修正 SystemPage/DataManagementTab/AgentsPage 等与当前七页签、数据页卡片职责、30s 列表轮询+SSE 实时读数不一致的说明；保留并发、事务、安全边界、协议格式、单位与兼容原因等 why 注释。
2. 修正失效导航：移除指向已删除 docs/agent-design.md、docs/SNMP模块重构方案.md 的路径与章节号；foims-agent 双副本说明改为独立仓库及 Agent 仓内相对路径；code-style crate 树更新为 foims-collect-service，删除不存在的 foims-portal 依赖树；清理旧 modals/ 样式路径。
3. README 重写安装/升级/手动部署/配置边界/初始化/快速开始/验证命令： Rust 最低版本按当前依赖修正为 1.94，Node.js 修正为 22.12+（或 20.19+），补充手动部署所需账户/目录/证书、数据库权限、UDP 9100/162、数据库化运行配置及升级备份注意事项；删除仓库不存在的捐赠图片引用。
4. docs/document.md 从功能清单扩为用户与运维手册：补充角色权限矩阵及后端边界、控制台一次性验证码与初始化回环+Host 限制、首次录入顺序、各资源的保存/删除/功率/房型/网段约束、IP 自动分配真实入口、布局自动保存、Agent 独立安装包+配置包部署、告警抑制、通知订阅、syslog、内置/用户定时任务、CSV/SQL/JSON 备份恢复边界、升级与 FAQ；删除不存在的 FOIMS Portal 描述，补齐运行日志、Webhook、SNMP 新能力和当前 crate 清单。
5. nginx 两个示例仅修正注释：说明仅追加 allow 不能绕过初始化的 Host 校验，推荐 SSH 本地端口转发；foims-dev.conf 文件头纠正为 HTTP 开发配置并删除与实际文件不符的包安装/TLS 描述，原有监听与代理指令不变；同时在 README/手册注明 ProtectSystem=strict 下证书目录的 ReadWritePaths 检查项——现有 foims.service 仅放行 foims-certs，CA 与导入目录未覆盖，本次不擅自改变服务行为，留待单独修复。
验证：cargo fmt --check、cargo clippy --release --workspace --all-targets -D warnings、npm run typecheck、npm run build、biome check frontend（0 警告）、oxlint（388 文件 0 警告 0 错误）、git diff --check、Markdown 本地链接检查通过、可视化 geometry/viewmodel 自检经 npx tsx 执行全部通过；未改业务逻辑、DB 结构或载荷类型。版本：仅 dev_version z+1，根 Cargo.toml 0.33.66、frontend/package.json 0.2.19 均不联动。

v0.129.5
2026121210070501
修复部署风险：systemd 证书目录未全部放行（部署配置修复，z 段 +1）
1. deploy/services/foims.service：ReadWritePaths 由仅放行 /etc/ssl/foims-certs 扩为 /etc/ssl/foims-ca、/etc/ssl/foims-certs、/etc/ssl/foims-import-certs、/etc/ssl/foims-import-cas 四项。此前 ProtectSystem=strict 下根 CA 生成/轮换与外部证书、外部 CA 导入均写只读文件系统失败；注释同步说明各目录用途与「目录须预先存在」的启动约束。
2. scripts/build-pkgs.sh：deb postinst 与 rpm %post 均改为创建四个证书目录（foims:foims 0750），保证 ReadWritePaths 指向的路径在服务启动前已存在；文件头补打包说明，man FILES 补 foims-ca / foims-import-certs / foims-import-cas 条目，与 purge/erase 已清理四目录的口径一致。
3. README 与 docs/document.md 措辞由「应自行覆盖」改为「仓库单元已覆盖、安装包已建目录，自定义单元须保留四项」，消除文档与实现不一致。
验证：bash -n scripts/build-pkgs.sh、systemd-analyze verify deploy/services/foims.service（无警告）、git diff --check 通过；未改业务逻辑、DB 结构或载荷类型。版本：仅 dev_version z+1，根 Cargo.toml 0.33.66、frontend/package.json 0.2.19 均不联动。

v0.130.0
2026121212251701
数据管理 crate 逻辑缺陷与业务一致性全量整改（功能修复与导入可靠性改进，y 段 +1，前后端混合）：
1. CSV 往返：LLDP 补 rem_index 并改为 (device_id,local_port,rem_index) 业务键；JSONB 数组按 JSON 导出、原生 inet/cidr 数组仍输出 PG 字面量；设备空 SNMP 凭据更新时保留旧密文，新增设备为空；interface_ips 导出并迁移 source；重复/空表头拒绝，日期时间与非有限数值在入库前校验，SQLSTATE 22007/22008 归为输入错误。
2. 业务规则：网络/区域、房间组织与房型、IP 房间—子网绑定、工位布局房间、布局坐标、设备 SNMP 最终配置、机柜/机位/VLAN/功率/员工联系方式等统一复用 resource/models 校验；主拓扑端口归属设备、逻辑成员连接类型和在用组织模板 levels 兼容性补齐；区域与模板在同批依赖行写入后按最终状态复核。
3. 并发与名称：导入涉及的已有设备接入人工接口写锁和提交后写代次；房间、工位、机柜、设备、组织及接口名称的路径分隔符规则与 CSV 编解码对齐。
4. 备份与调度：PostgreSQL 主机统一 URL/CLI 形式，修复 [::1] 的 pg_dump/pgpass/psql；数据库口令拒绝 CR/LF；pg_dump 增加超时、stderr 排空、kill/wait 和临时文件守卫；定时备份失败仍清理旧文件并传播删除错误；days 仅缺键默认 30，显式 null/字符串/小数/越界值拒绝。
5. 审计与日志：CSV 导入导出和整库 SQL 导出补操作审计；任务日志纳入统计卡，定时清理结果携带 log_type/days/deleted；用户手册改为单事务全回滚、非缺失行删除、凭据保留及 CSV/SQL 备份边界说明。
验证：cargo check --workspace --all-targets 通过；foims-data-management 38 项测试、foims-common 172 项、foims-init 66 项、foims-models 345 项、foims-resource 86 项通过；完整 clippy/workspace 测试、前端构建与独立复核结果以最终任务证据为准。真实 PostgreSQL 冲突推断、pg_dump 挂起/取消和恢复演练受环境限制，未伪造运行时结果。
版本联动：根 Cargo.toml 0.33.66→0.33.67，foims-common 0.3.30→0.3.31，foims-models 0.2.32→0.2.33，foims-resource 0.1.39→0.1.40，foims-organization 0.1.6→0.1.7，foims-auth 0.1.13→0.1.14，foims-init 0.1.38→0.1.39，foims-data-management 0.2.18→0.2.19，frontend/package.json 0.2.19→0.2.20。

v0.130.1
2026121218494501
数据管理整改 R1/R2 独立复核问题修复（并发一致性与往返缺陷收尾，普通缺陷修复，z 段 +1，仅后端）：
1. 补齐 devices 行的 `房间/设备名` 预锁路径；导入首表写入前按 TableSpec 引用统一锁定本批房间（含 rooms.name、旧设备房间与空间/线路端点），rooms 按名称排序；devices UPSERT 前再统一锁定新旧机柜、机位和工位并复核旧挂载点，功率终态 SUM 不再反向补锁；设备删除复用同一父级锁入口。
2. 组织/模板与房间组织归属、员工创建共用 `foims-common::db` 的组织路径事务级咨询锁；仅导入 organizations 也会在写入前 `FOR UPDATE` 锁定并保存全部模板旧 levels，最终兼容复核覆盖隐式继承模板。
3. IP 写入在房间锁后锁定设备行并重读房间，覆盖 CSV、单条/批量新增、自动分配和设备网卡整体保存；批量房间按 UUID 排序加锁。房间整体替换网段绑定与 IP 写入因此串行化，设备换房/删除使用相同父级锁序。
4. 网段/区域导入在首次写入前获取全局网络写锁；`interface_ips.source` 仅 INSERT 保留、同实例 UPDATE 不覆盖；JSON/JSONB 字符串导出保留合法 JSON 引号；SQLSTATE 22007/22008 归入输入格式错误；在线 pg_dump 的 handler 取消会置位信号并 kill/wait 回收子进程。
验证：cargo fmt、cargo clippy --workspace --all-targets -D warnings 通过；cargo test --workspace --no-fail-fast 全部套件 0 failed，其中 foims-data-management 45 项、foims-common 172 项、foims-resource 86 项、foims-organization 12 项。gen-ts-types、前端 typecheck/build/biome/oxlint 在本轮前端改动后已通过，后端锁修复未改载荷。独立复核已经历 R1-R4，R5 结论以 .trae/specs/data-management-remediation/review.md 为准。无可用 PostgreSQL 与真实 pg_dump，实库并发、HTTP 断连及恢复演练仍未执行，不声称运行时通过。
版本：仅 dev_version z+1；v0.130.0 已完成的根 Cargo.toml、受影响 crate 与 frontend/package.json 版本不重复联动。

v0.130.2
2026121221410801
数据管理整改 R3-R7 并发复核收尾（普通缺陷修复，z 段 +1，仅后端）：
1. 导入房间预锁改为按 TableSpec 引用统一收集，覆盖 rooms.name、room_id 外键、设备/端口/机柜/机位/线路端点；interface_ips/device_nics/device_interfaces 从同行 device 取房间。rooms 按名称排序，旧设备房间查询修正为 JOIN rooms.name。
2. IP 写入统一“网络 CIDR→房间→设备行”锁序：CSV、单条/批量 IP、自动分配、网卡保存与 SNMP 自身 IP 均在 CIDR/绑定检查前持网络锁；SNMP 删除全局最长前缀网段兜底，只能落入设备房间已绑定网段。
3. 设备换房的 IP 检查移到 devices UPDATE 与网卡差量保存之后，对最终仍存在的全部接口 IP 生效，覆盖非托管网口；更新前快照在父级锁后以 FOR UPDATE 重读，并发换房/挂载/功率/SNMP 变更返回 409，UPDATE RETURNING 的实际房间用于后续保存与检查。
验证：cargo fmt、cargo clippy --workspace --all-targets -D warnings、cargo test --workspace --no-fail-fast 均通过，data-management 45 项、resource 86 项、common 172 项、organization 12 项；R8 独立复跑全测/clippy 并确认 I-16/I-17 闭合、TR-10.3=4/5。gen-ts-types 与前端检查沿用本轮已通过结果，后端后续修改未改载荷。真实 PostgreSQL 并发交错、CIDR 收缩、HTTP 断连、pg_dump 与恢复演练仍未执行；并发结论来自静态锁序/数据流和独立复核。
版本：仅 dev_version z+1，不联动 Cargo.toml 或 frontend/package.json。

v0.130.3
2026121222222501
CI/CD、打包脚本与初始化模块审计修复（普通缺陷修复，z 段 +1）：
1. 发布门禁：ci/release 的 Release 均等待 frontend+build，手动 Release 的 frontend 等待 prepare；build 权限收敛为 contents:read，artifact 缺文件即失败；release_check 补齐 workspace 测试、TS 漂移、可视化自检与 shell 语法检查。
2. 安装安全：删除 build-pkgs.sh 构建期为所有安装包生成同一 JWT 密钥的逻辑，改为首次启动仅对公开占位符生成本机随机密钥并原子写回，FOIMS_JWT_SECRET 优先且不回写，写盘失败拒绝启动；init-pgsql.sh 改为标识符白名单、Base64 psql 变量和 format(%I/%L) 安全 SQL，不再回显密码、打印 PGPASSWORD 命令或用 sed 修改 TOML，连接配置统一由向导测试通过后写入。
3. 初始化可靠性：update_config_enabled/database 改用 toml_edit 原地保留注释，缺 [init]/[database] 或目标键时失败而非假成功；删除重复临时文件实现，统一 foims_common::write_atomic（0600 创建、继承权限、fsync、失败清理）；管理员已提交但 init 开关落盘失败时按本次 user_id 补偿删除，失败记录含用户 ID 的中英文日志。
4. 数据保护：删库/清库前备份判断由 users 行数改为 has_application_data（普通/分区表、视图、物化视图、外部表），避免 users 为空但其他业务对象存在时无备份删库；check_has_data 仅表达初始管理员状态。
5. 部署一致性：DEB/RPM/pak.sh 的 uds_group 与 SupplementaryGroups 统一使用 nginx worker 主组；pak.sh 覆盖配置前备份并生成 drop-in；DEB GLIBC 依赖按实际二进制符号生成，补 openssl/PostgreSQL 客户端依赖并修正仓库 URL。
6. 文档：新增 docs/CI-CD与打包初始化审计报告-2026-12-12.md，README 中英文、运维手册和 config.toml.example 同步。
验证：cargo fmt --check、cargo clippy --release --workspace --all-targets -D warnings、cargo test --release --workspace --no-fail-fast 全部通过（foims-init 67 项、foims-common 配置新增 3 项）；TS 生成物无漂移、npm run typecheck/build 通过；工作流 YAML、shell 语法、DEB 维护脚本 sh -n、UDS 主组模拟和 init-pgsql 隔离 mock 通过。RPM 构建/安装、真实 PostgreSQL provisioning、systemd 实机升级与故障注入未执行；当前 Node 未启用 Amaro，可视化自检报 ERR_NO_TYPESCRIPT，未声称通过。
版本：仅 dev_version z+1，根 Cargo.toml 0.33.67、frontend/package.json 0.2.20 不联动；foims-common 0.3.31→0.3.32、foims-init 0.1.39→0.1.40。
独立复核 R1 追加修复：旧包 A1a!+28 位共享 JWT 精确识别并轮换；修复单段相对配置路径 rename 后父目录 fsync 误报；配置写后重读与管理员补偿前磁盘 true 二次确认，无法确认时不删除管理员；init-pgsql 对既有库补 CONNECT/TEMPORARY/CREATE 并校验 owner/superuser；备份对象探测扩展到非系统全部 schema。复跑全量 clippy 与 workspace release 测试通过。测试副作用：复核代理违规连接本机 PostgreSQL，foims 角色密码被改且未找到可恢复配置，详见审计报告“测试执行意外与数据库待恢复事项”，需用户提供原密码或授权重置并同步开发配置。

v0.131.0
2026121312300001
组织-人员/房间、子网与设备模型审计整改（功能修复，y 段 +1，前后端混合）：
1. 员工删除改为事务内锁定、解绑工位并删除，操作日志记录解绑数；workstations.manager_employee_id 外键改 ON DELETE SET NULL，覆盖其他删除路径，前端确认文案同步为自动取消管理人。
2. 每房至少一个子网：RoomCreate/RoomUpdate 校验非空，房间创建/更新与 CSV 按最终绑定复核，room_networks 导入收集目标房间；新增 P0402 延迟约束触发器（COMMIT 检查，允许先建房后绑网及先删后插），db_error 映射明确业务错误，init 自检覆盖外键删除动作与触发器。
3. CSV 模块归属：room_networks 随 room 模块导出，全量顺序改为 organization→network→room（含绑定）→cabinet→device→cable-link→visualization，避免房间模块单独往返时缺少必需子网；前端模块说明与用户手册同步。
4. 名称模型：共享 trim 助手统一设备、网卡/嵌套网口、独立网口、信息点、配线架和设备模板更新；纯空白由既有长度校验拒绝，嵌套网口补禁止冒号规则并保留 SNMP 接口名中的斜杠；补设备名/网卡/网口回归测试。
5. 前端必填与边界：设备房间补星号和提交校验；房间区域/子网、动态工位/机柜/信息点名称、机柜机位 U 位/配线架补稳定必填标识与无障碍名称；网段增加双栈至少一项的组级提示；独立机位 U 位 45→48 并统一 1-48 整数校验，机柜容量限 1-48。
6. 模板口径：按“仅预填、可覆盖”修正 DeviceCreate 误导注释，运行行为不变。
升级：新增 upgrade/1.0/org-subnet-room-and-employee-delete.sql；先列出存量无子网房间并中止，人工补绑后重跑，不自动猜测网段；脚本幂等重建员工外键与房间触发器。详见 docs/存档/组织子网设备模型审计报告-2026-12-13.md。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、cargo test --workspace --no-fail-fast 全部通过（models 348、resource 86、organization 12、data-management 46，模块顺序测试为版本收尾时补充）；gen-ts-types 无漂移，npm typecheck/build 通过，Biome 2.6.8 与 Oxlint 1.94.0 均 0 警告。可视化自检因 Node v24.19.0 无内置 TS 支持报 ERR_NO_TYPESCRIPT，未声称通过；未连接真实 PostgreSQL，未执行升级脚本、并发/HTTP/浏览器实机验收或 pak.sh。
版本：y 段 +1，根 Cargo.toml 0.33.67→0.33.68、frontend/package.json 0.2.20→0.2.21；foims-common 0.3.32→0.3.33、foims-models 0.2.33→0.2.34、foims-organization 0.1.7→0.1.8、foims-resource 0.1.40→0.1.41、foims-init 0.1.40→0.1.41、foims-data-management 0.2.19→0.2.20，Cargo.lock 与 frontend/package-lock.json 顶层版本同步（后者原停留 0.2.8，仅校正版本字段，不动依赖解析）。

v0.131.1
2026121318160101
初始化页第一步区分“未处于初始化模式”与 PostgreSQL 检测失败（普通缺陷修复，z 段 +1，仅前端）：
1. 进入页面及重新检查时先请求公开的 /api/auth/init-status；init_enabled=false 时显示警告态“系统未处于初始化模式”，明确本次未执行 PostgreSQL 检测，并提供返回登录页入口，不再把 /api/init/check-pgsql 的 404 或其他初始化路由不可用误报为数据库安装/运行故障。
2. 模式状态查询失败时单独显示“无法确认初始化模式”；确认处于初始化模式后才调用 /api/init/check-pgsql，并兼容其顶层响应与统一 API 信封。检测请求失败、响应结构异常与已执行探测后的未安装/未运行分别提示，避免未知错误及不适用的安装建议。
3. 中英文案同步，增加请求代次保护，防止语言切换或连续点击时旧响应覆盖新状态。
验证：npm run typecheck、npm run build、Biome（24 个 CSS/格式文件 0 警告 0 错误）与 Oxlint（388 文件 0 警告 0 错误）通过；fpak.sh 部署后经真实浏览器验证：init_enabled=false 时仅请求 /api/auth/init-status，显示“系统未处于初始化模式”和返回登录页按钮，不调用 check-pgsql，跳转登录页成功；恢复 init_enabled=true 后显示 PostgreSQL 已安装并运行且可进入下一步，控制台无错误、无横向溢出。测试期间仅临时切换并恢复 init.enabled，配置逐字节还原，未操作数据库结构或业务数据。
版本：仅 dev_version z+1，根 Cargo.toml 0.33.68、frontend/package.json 0.2.21 不联动。

v0.131.2
2026121320130101
新增前端渲染性能分析与分阶段优化方案（文档修改，z 段 +1）：基于当前 Vue 3 路由懒加载、分页、SSE 共享通道和机柜分批渲染现状，定位画布提示/拖拽更新范围、实时列表整页补丁与 width 动画、运行日志全量解析和 DOM、玻璃效果与固定壁纸、隐藏页签计时、语言包启动成本及工位全量 IP 拉取等风险；按 P0-P2 给出改造步骤、回归重点、真实设备测量方法和验收门槛，明确不对普通分页表格盲目虚拟化。仅新增 docs/前端渲染性能优化方案-2026-12-13.md，未改业务代码、数据库结构、API 契约或前端版本；开发库数据量与自动化浏览器帧采样不足以形成 FPS 前后对比，文档未虚构性能实测结果。
版本：仅 dev_version z+1，根 Cargo.toml 0.33.68、frontend/package.json 0.2.21 不联动。

v0.132.0
2026121321470401
顶栏新增个性化入口与简约纯色主题（可见功能优化，y 段 +1，仅前端）：
1. 主应用顶栏原壁纸按钮改为“个性化”按钮，弹窗集中提供玻璃/简约界面风格、浅色/深色模式与壁纸开关；选择即时生效，复用 ModalShell 焦点陷阱、Esc 和遮罩关闭，补齐中英双语文案、风格预览、开关语义与窄屏单列布局。登录页和初始化页保留原有明暗/壁纸快捷按钮。
2. useTheme 新增 appearanceStyle 与 setAppearanceStyle，持久化到 foims-appearance；原有 foims-theme、foims-wallpaper 键继续沿用。theme-bootstrap.js 在首屏写入 data-appearance，避免刷新后风格闪烁。
3. variables.css 新增简约风格的亮色/暗色表面、边框、阴影、模糊和背景 token，保留品牌色、状态色、布局与业务组件结构；主内容、侧栏、卡片、表格、弹窗和提示统一收敛，登录/初始化页同步关闭装饰光斑与固定背景。修正暗色侧栏背景和隐藏壁纸底色变量。
验证：npm run build（含 vue-tsc）通过；Biome 2.6.8 检查本次 6 个全局样式文件、Oxlint 1.94.0 检查本次 4 个 TS/Vue 文件均 0 警告 0 错误；真实浏览器验证玻璃/简约 × 浅色/深色、壁纸开关、Esc/焦点返回、刷新持久化、英文文案、390px 窄屏、登录页继承及资源页表格。未执行 pak.sh 部署，生产环境复测待发布后进行。
版本：y 段 +1，frontend/package.json 0.2.21→0.3.0 并同步 package-lock 顶层版本；根 Cargo.toml 0.33.68 不联动。

v0.133.0
2026121403271901
台账同步迁入定时任务并开放全部内置任务编辑（功能优化，y 段 +1，前后端混合）：
1. 新增任务类型目录与 GET /api/system/task-types，统一 12 类执行器的创建权限、默认 Cron/config、表单形态和参数校验。用户仍只能创建原五类任务；内置任务的名称、类型锁定且禁止删除，Cron、启停和参数可编辑，普通任务不能改成内置执行器。名称 trim 后非空且不得占用 system_ 前缀。
2. 调度器移除内置任务固定内存 Job，用户与内置任务统一按数据库 next_run_at 到期认领，沿用条件 UPDATE、PostgreSQL 会话咨询锁、立即执行互斥、任务日志和运行状态回写；保存/启停/创建后 Notify 唤醒，15 秒兜底扫描、5 分钟补齐空 next_run_at。启动播种改为 ON CONFLICT DO NOTHING，不再覆盖管理员配置；停用后重新启用从当前时刻计算，不补跑错过轮次；执行中修改 Cron 不会被旧调度结果覆盖。关闭时等待派发循环。
3. SNMP 台账参数从 [snmp.inventory] 迁入 snmp_inventory_sync 的任务 config（jitter_secs/max_concurrency/sections），Cron 成为唯一周期来源；执行器从 ctx.config 读取参数，LLDP 超时仍取 SNMP 基础配置。数据管理 SNMP 卡片删除台账区块，定时任务列表合并内置任务，弹窗按类型显示 days/MAC/interval/inventory 表单，补齐 STP 第八段和六段 Cron 编辑。旧 TOML 段不再生效；一次性启动迁移补旧空 config，并将旧版实际由 TOML 总开关控制的台账任务停用，避免升级后意外采集。
4. agent_offline、agent_snmp_poll、agent_ipmi_poll 的 interval_secs 改严格校验 60-86400，非法配置不再静默回退；无参数任务拒绝未知字段。scheduled_tasks 新增启用任务的 next_run_at 部分索引，foims-init 建表/check.rs 与 upgrade/1.0/editable-builtin-tasks.sql 同步；本机 foims 库已实际执行该幂等索引 SQL。
5. 用户手册更新内置任务可编辑范围、六段 Cron、轮询间隔与离线阈值关系及升级注意。TS 新增 TaskTypeInfo/TaskConfigForm，ScheduledTask 注释同步；zh/en 补齐 12 类任务和参数文案，删除旧 SNMP 台账区块文案。
验证：cargo fmt、release workspace clippy --all-targets -D warnings 通过；foims task_catalog 8 项、scheduled_task 目录测试、scheduler 31 项、common 175 项、init 67 项、collect-service tasks 相关测试通过；workspace 全量测试仅 foims-x509-management 的 3 个既有导入用例失败（server.certificate.read_failed），其余套件通过，未将其记为全绿。npm typecheck/build、相关 Biome/Oxlint、中英键集合一致性和 git diff --check 通过。未重启正在运行的旧服务，未做新旧进程并存的 HTTP/实调度验证；真实 PostgreSQL 仅执行并确认了新索引，未修改业务数据。
版本：y 段 +1，根 Cargo.toml 0.33.68→0.33.69，foims-common 0.3.33→0.3.34、foims-models 0.2.34→0.2.35、foims-scheduler 0.1.5→0.1.6、foims-collect-service 0.1.50→0.1.51、foims-init 0.1.41→0.1.42；frontend/package.json 0.3.0→0.4.0 并同步 package-lock 顶层版本。

v0.134.0
2026121403520001
修复 SNMP 接口流量观察需求互相覆盖、默认采集口选择及华为/智选风扇采集（功能修复，y 段 +1，前后端混合）：
1. 实时订阅由单一档位改为「节奏 + 数据范围」合并：主机列表的 1 秒 Watch 不再覆盖仪表盘 Overview 的流量需求，Detail 同时保留流量、全端口状态与传感器；档位变化提前唤醒逻辑继续按合并需求比较。
2. 实时探测读取 ifOperStatus，未显式配置 monitor_if 时优先选择首个 link-up 物理/聚合口，全部 down/未知时才回落首口；HC 计数器验证改在最终采集口上执行，避免首口不支持 Counter64 时误降级，增加实际采集口与 HC 类型调试日志。
3. 资源行索引由单 u32 改为完整索引后缀，支持华为 hwFanStatusTable 的「槽位.风扇序号」复合索引，发现、缓存、批量定向 GET 与其他单索引表共用同一实现；缓存键改为（族，候选），sensors 按类型合并，厂商 fan 成功后仍采集 ENTITY-SENSOR 的电压等其他类型，且通用 fan 不重复追加。
4. 华为/智选 profile 增加 56813/2011 镜像的 hwEntityFanSpeed（.10.1.5）候选；依据 V200R/V600R MIB 文档按全速百分比展示，不再把所有 SNMP 风扇硬编码为 RPM。实时与趋势 sensors JSON 增加 unit，旧趋势记录缺 unit 时仍按 RPM/℃ 默认口径展示；详情 SNMP summary 优先使用详情 SSE 自身数据，避免同 IP 隐藏来源或共享列表未覆盖时误判不新鲜。
验证：foims-snmp 162 项、foims-collect-service 117 项单测通过，含复合索引两轮 walk/GET、风扇与电压并存、fan 类型去重、默认 up 口及观察需求合并；release workspace clippy --all-targets -D warnings、npm typecheck/build、相关 Oxlint、git diff --check 通过，TS 生成类型无本次漂移。当前开发机位于 192.168.0.0/24，无法访问 192.168.10.1/.10 现场设备，未完成真实交换机端到端复测；未执行 pak.sh，未改数据库结构。
版本：y 段 +1，根 Cargo.toml 0.33.69→0.33.70，foims-snmp 0.1.38→0.1.39、foims-collect-service 0.1.51→0.1.52；frontend/package.json 0.4.0→0.5.0 并同步 package-lock 顶层版本。

v0.134.1
2026121407193101
新增全局死代码、逻辑缺陷与简化审计报告及配套整改方案（仅文档，z 段 +1）：覆盖主程序、15 个 workspace crate、前端三入口和部署/升级链路，归档 60 项功能与可靠性议题（含待业务裁决项）、8 项死代码候选和 8 组重复实现方向；按 P1/P2、静态确认/条件确认/业务裁决分级，逐项给出源码证据、触发条件、影响、现有防护和验证限制。整改方案映射 F-01～F-62 与 D/S 编号到 10 个工作包，给出六项开工决策、建议工时、实施顺序、测试与回滚要求。二次独立复核撤销 F-19（空 SSE 注册表仍有首帧）和 F-46（显式 NULL 端口仍参与交换），并修正 Cron 新建路径、告警阈值补扫、MAC 拉取范围、日志陈旧提示、历史升级脚本和候选刷新锁等表述；未把 Knip 默认入口误报、cargo-machete 候选或 generated DTO 零页面引用直接判为可删死代码。
验证：release workspace clippy --all-targets -D warnings、前端 typecheck/build、Oxlint 1.94.0（391 文件）、Biome 2.6.8（24 文件）通过；workspace 测试解析到 34 个套件、1333 项通过、3 项失败，均为 foims-x509-management 既有导入用例在读取固定站点 CA 时被沙箱拒绝（server.certificate.read_failed），未记为全绿；可视化 selfcheck 因 Node v24.19.0 无 TypeScript 支持报 ERR_NO_TYPESCRIPT，未执行断言。报告 130 个源码链接均通过路径与行号范围检查，git diff --check 通过。未修改业务代码、数据库、Cargo.toml、frontend/package.json 或 TS 生成物，未部署/重启，未做真实 PostgreSQL、外部协议或浏览器验证。
版本：仅 dev_version z+1，根 Cargo.toml 0.33.70、frontend/package.json 0.5.0 不联动。

v0.135.0
2026121419135901
全局死代码、逻辑缺陷与简化审计整改（功能修复与可靠性优化，y 段 +1，前后端混合）：
1. 认证与安全：修复定时任务更新 SQL 占位符错位；LDAP 匿名首次绑定与已有密码保留；主密钥备份不一致时失败关闭并保留双文件；重置/修改密码统一 UTF-8 72 字节上限；忘记密码使用配置中的公开地址；限流开关关闭时用户计费中间件直接放行；refresh 唯一冲突不再吊销该用户全部令牌；新增登录页 URL 重置密码入口。
2. 并发与一致性：链路端点按规范顺序加锁，设备、信息点、配线架、网口、模板和房间同步删除共用锁序，修复清理链路后并发插入与级联删除竞态；设备/员工更新补行锁与 RETURNING 复核；列表排序补 id 决胜列，消除分页重复与漏行；机柜容量在应用、导入和数据库触发器三层校验，新增 P0403 独立错误码。
3. 采集与调度：修复到期桶强制刷盘、恢复通知进程内重试、SNMP 实时值覆盖、调度关闭排空、旧采集时间覆盖热列、Trap 冷却误标记、证书复用剩余寿命检查、实时指纹缺少设备名等问题；单台交换机邻居表不再批量停用未观测 IP，失活统一由陈旧度任务处理；MAC 拉取同时指定子网与设备时取交集。
4. 数据导入导出：设备 CSV 补 IPMI 字段并将 ipmi_password 纳入脱敏/空值保留；公式注入防护覆盖原始前导撇号且往返只剥一层；导入结束后复核机柜容量；统一房间名称校验并删除重复实现。
5. 部署与证书：Nginx 固定图标与主题脚本缓存策略，新增 SNMP 调试读超时；新增 root oneshot nginx-apply helper 与 polkit 最小授权，服务账户不再直接写 nginx；证书删除前检查 Nginx 引用并处理 404；初始化备份改为 0600 新建文件、有界 stderr 与超时清理。
6. 配置与前端：SMTP secure 布尔升级为 none/ssl/starttls 显式枚举并提供迁移 SQL；删除未使用的 session-timeout 接口及配置；连接池指标正名为在途请求/总耗时；可视化布局 ID 去重覆盖机柜与工作站；空页回退、只读门禁、日志/删除请求代次、SSE 首帧、分页截断提示、服务重启单飞、Dashboard 时钟、配置查询就绪门禁和定时任务编辑竞态等修复。
7. 工程门禁：删除未使用依赖与重复代码；修复日志 SSE 流构造；类型生成脚本和 CI 统一使用绝对 TS_RS_EXPORT_DIR，避免 ts-rs 把副本写入 crates/*/frontend；修正拓扑索引静态检查定位与 NULLS NOT DISTINCT 断言。
8. 对照整改方案二次复核补漏：系统信息在线数改查 active，nginx 新增 /reset-password 登录入口；房间/机柜新建主记录成功后保存 ID，子项失败重试转为更新而非重复创建；员工列表改统一分页并支持姓名/电话/邮箱搜索，新增 EmployeeSelect 远程搜索与已选值回显，两个工位管理人表单共用；定时任务 interval 提示按 agent_offline 与采集任务区分并说明与 Cron 无关；导入附带 CA 前明确提示会替换站点 CA、删除旧私钥并二次确认，修正后端注释与用户手册中的 IPMI/离线阈值旧口径；删除无调用方的 log_task_execution、JwtUtils::generate_secure_secret 及确认未使用的依赖。
升级：新增 upgrade/1.0/smtp-tls-mode.sql 与 upgrade/1.0/position-cabinet-capacity.sql。容量脚本遇存量越界会中止，须按脚本注释人工处理后重跑；旧 secure=true 因无法区分历史 STARTTLS，按原 relay() 语义迁移为 ssl，需管理员复核。
验证：cargo fmt、release workspace clippy --all-targets -D warnings 通过；cargo test --workspace --no-fail-fast 共 35 个套件 1347 项通过、0 失败；前端 typecheck/build 通过，Biome 检查 24 个文件、Oxlint 检查 392 个文件均 0 警告 0 错误；bash -n 与 polkit JS 语法检查通过；可视化 selfcheck 因 Node v24.19.0 无内置 TypeScript 支持报 ERR_NO_TYPESCRIPT，未执行断言。未执行真实 PostgreSQL 升级脚本、并发交错/HTTP 实机验收、systemd/polkit 实机重启和 pak.sh 部署，相关结论仅限静态与单元验证。
版本：y 段 +1，根 Cargo.toml 0.33.70→0.33.71；foims-auth 0.1.14→0.1.15、foims-collect-service 0.1.52→0.1.53、foims-common 0.3.34→0.3.35、foims-data-management 0.2.20→0.2.21、foims-init 0.1.42→0.1.43、foims-notify 0.1.3→0.1.4、foims-organization 0.1.8→0.1.9、foims-resource 0.1.41→0.1.42、foims-scheduler 0.1.6→0.1.7、foims-visualization 0.2.11→0.2.12、foims-x509-management 0.3.1→0.3.2；frontend/package.json 0.5.0→0.6.0 并同步 package-lock 顶层版本。

v0.136.0
2026121500000001
ohmyrust 全量审计整改与模块边界重构（功能优化、可靠性与可维护性，y 段 +1，仅后端）：
1. 错误处理与资源清理：逐项处置 9 个静默 Result；认证日志目录、pgpass 清理、备份半成品删除和子进程回收补充诊断。初始化备份新增文件与子进程 RAII 守卫，覆盖 pgpass 创建、pg_dump spawn、stderr 线程创建、try_wait、join、metadata、超时及空输出等全部提前返回路径，避免遗留含敏感数据的 SQL 或僵尸进程；pgpass 创建后由所有者统一接管写入失败清理，在线 SQL 导出的创建、克隆、pg_dump 与返回值守卫覆盖 JoinHandle 输出取消窗口；正常客户端断连、关闭通知和无 SSE 订阅者保留尽力而为语义。
2. SNMP 配置：12 处生产 panic 改为 RegistryError 结构化传播，覆盖内置/现场 profile 读取、TOML 解析、构建、继承、generic 与采集计划缺失；主程序在数据库和采集任务前执行启动预检，趋势、实时和台账路径传播注册表错误，不再回退到与识别结果无关的采集计划。
3. 配置与异步 I/O：init 配置 API 改用 ConfigUpdateError，主配置保存复用 config::ConfigError，保留写后回读确认；CSV 导出拆为异步数据库事务/500 行批次读取、容量 2 通道与 blocking CSV/ZIP 写入，明确失败、取消、响应接管和临时文件清理；在线数据库导出的文件创建与句柄克隆移入阻塞线程池。QUIC 证书、旧配置导入、UDS、备份、证书和任务辅助的同步实现与 async 编排分层。
4. 依赖与结构：Tokio 移除 full，按 workspace 与各 crate 实际使用声明特性；42 个超长文件按业务动作、算法、表族和类型拆为职责子模块，41 个裸 bool 参数改为 RememberMe、AuditOutcome、CpuSeeding、NeighborDiffMode、ObservationScope、FlushMode、AlertCoverage、RootScope、RangeBound、InitMode 等业务枚举，33 个高 clone 文件通过借用、Cow、所有权转移、Arc 共享和职责拆分降低复制。路由、SQL、DDL 校验清单、API/序列化格式、权限、锁序和测试覆盖保持。
验证：cargo fmt --all -- --check、git diff --check 通过；cargo clippy --release --workspace --all-targets -- -D warnings 输出 Finished 且无警告（Cargo 退出码 0，TRAE 沙箱外层因 /proc fd 限制返回 1）；cargo test --workspace --no-fail-fast 共 35 个套件、1366 项通过、0 失败（Cargo 退出码 0，沙箱外层另因 /proc 与 /etc/foims/encryption.key 访问限制返回 1）；gen-ts-types.sh 退出码 0，generated 与各 crate bindings 无漂移；中英 i18n 各 423 个叶子键且集合一致。ohmyrust 0.5.0 复扫 533 个 Rust 文件、113334 行：0 error、0 warning、score 100、waived_count=0。独立行为抽查未发现路由、SQL/DDL、测试弱化或枚举反转回归；核心 Review 发现的备份提前返回清理与在线导出同步创建文件问题已补修并新增守卫测试。未执行真实 PostgreSQL、pg_dump/psql、SNMP/IPMI/QUIC、LDAP/SSO、systemd/UDS 或浏览器端到端验证，未做大数据导出性能压测；未部署、未重启服务、未提交或推送。
版本：y 段 +1，根 Cargo.toml 0.33.71→0.33.72；foims-auth 0.1.15→0.1.16、foims-collect-service 0.1.53→0.1.54、foims-common 0.3.35→0.3.36、foims-data-management 0.2.21→0.2.22、foims-init 0.1.43→0.1.44、foims-ipmi 0.1.1→0.1.2、foims-notify 0.1.4→0.1.5、foims-organization 0.1.9→0.1.10、foims-resource 0.1.42→0.1.43、foims-scheduler 0.1.7→0.1.8、foims-services 0.2.0→0.2.1、foims-snmp 0.1.39→0.1.40、foims-visualization 0.2.12→0.2.13、foims-x509-management 0.3.2→0.3.3；foims-models 等未修改 crate 与 frontend/package.json 不联动。


v0.137.2
2026121700290201
合并后设备管理审计 M-01～M-07 修复（缺陷修复，z 段 +1，前后端联动）：
1. 权限与角色：设备页 SSE 改传 canViewMonitoring computed；详情摘要、端口、历史和监控查询统一受响应式权限门控；角色变化关闭监控详情/弹窗、清理旧角色设备查询，打开详情增加当前权限守卫；拉取 MAC 弹窗增加打开守卫与权限撤销关闭。
2. 多来源操作：AgentDetailModal 上报当前选中 host/source/status，详情 footer 可对当前来源启停或删除，不再只操作 primary_host_id；删除当前来源成功后关闭详情并刷新设备与 agents 查询。
3. 刷新与排序：单设备 MAC 拉取成功后通知父页同时失效 IP 与设备主表；任务类型列不再按隐藏 task_type 排序；设备主 IP/MAC 的 SELECT 与 ORDER BY 统一为 COALESCE 展示表达式，MAC 支持 primary_interface 回退，并补 device_id 稳定次键。
验证：cargo fmt、cargo check -p foims-resource --all-targets、release workspace clippy --all-targets -D warnings 的 Cargo 检查通过（外层沙箱 /proc 限制返回 1）；npm run typecheck/build、Oxlint 4 文件、Biome frontend 24 文件通过。未做浏览器角色切换/多来源操作及真实 PostgreSQL 排序实测。
版本：z+1，根 Cargo.toml 与 foims-resource 的 x/y 段未变化，按规则不联动；frontend/package.json 不变。

v0.137.1
2026121618300001
合并远端 Dev-vue3 冲突解决（缺陷修复，z 段 +1，仅后端与前端个别行）：
1. 指标聚合器：保留本地重构（agent 帧确认、retired 墓碑、关闭排空 drain_until、has_pending_writes、cleanup_dropped_retry_bucket）并融合远端「删除主机后指标落库无限重试」修复（write.rs `is_host_missing` 外键 23503 判定 + flush 外键失败分支丢弃整机状态），reclaim_idle 文档注释融合双方语义；tests.rs 导入取并集（MARK_FRAMES_AGGREGATED_SQL + is_host_missing）。
2. foims-init import_sync：保留本地受管后台任务版 psql 导入（ImportChild 有界 stderr 排空），弃用远端残留的旧 `.output()` 写法。
3. foims-snmp：trend.rs 删除本地遗留的 `Arc::try_unwrap` 解包行（远端 v0.136.1 已将 `collect_nets` 回退为普通 BTreeMap，保留会编译失败）；cache.rs 四个方法取远端最小可见性 `pub(super)`（合并后仅 collect/resource 内部调用）；sensors.rs 取远端 `&value_oid` 局部变量与 `CpuSeeding` 测试导入；core/tests.rs 去除 `normalize_blank` 重复导入（双方各补一次）。
4. 前端：DashboardPage.vue `useLiveAgents` enabled 改传 `canViewMonitoring` computed 本体（远端新增的 permissions.ts 统一权限模式，与 hiddenSections 判定等价），不传 `.value` 以保留 ref 响应性；AgentsPage.vue / IpPage.vue 接受远端删除（路由已由 DeviceManagementPage 取代）；dev_version.md 双方条目按 v0.137.0 在前、远端 v0.136.1–v0.136.6 在后拼接。
5. Cargo.lock 以远端锁文件为基础由 cargo 按各 Cargo.toml 自动补齐差异；合并产物 12 个文件经 `cargo fmt --all` 归一（无逻辑改动）。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -- -D warnings 通过（无 error/warning）；cargo test -p foims-collect-service --lib metrics_aggregator 24 项通过；前端 npm run typecheck、npm run build 通过。未运行 workspace 全量测试与 pak.sh 部署验收。
版本：仅 dev_version z+1（v0.137.0→v0.137.1），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.137.0
2026121605343601
两轮全局审计全量修复与独立复审整改（功能修复、安全与可靠性优化，y 段 +1，前后端混合）：
1. 恢复认证模块编译；修复任务 Cron 二次补秒、候选生成 URL、设备模板 items 解析与描述回显、重置链接被已登录会话跳转覆盖。
2. 用户与身份：创建用户尊重 enabled；LDAP/SSO 默认角色禁止 admin；OIDC 以 issuer+subject 稳定绑定，存量同名 SSO 账户仅允许一次性认领；refresh 与用户安全更新共用行锁，新增 security_version claim 并由中间件/refresh 校验，消除秒级 iat 吊销误伤；密码策略读取、历史插入与裁剪统一走事务连接。
3. 资源与证书：普通建线、CSV、接受候选共用排序去重的多态端点行锁；nginx 证书引用解析支持引号、转义和行尾注释，删除与应用共用配置锁。
4. 采集与告警：Agent 非温度传感器不再误用 max_temp 范围；IPMI 温度统一转摄氏；高速口包计数采用 low-rate 算法；删除/禁用 Agent 清理实时快照；证书 SAN 定期自愈；关闭时循环排空指标并由主程序等待；帧持久化去重并保存待聚合载荷，启动/周期补偿崩溃遗留；恢复通知 pending 持久化，hydrate 失败后重试且未恢复前跳过实时评估。
5. 部署与数据：长备份/恢复和初始化请求匹配网关超时；初始化 psql 纳入受管后台任务与互斥生命周期；连接池至少 2 连接；清库仅允许 FOIMS 已知表，未知 public 关系预先拒绝；密钥备份失败不再静默启动；Trap community 与 Webhook URL 敏感凭据按角色/字段脱敏并支持掩码还原。
6. 前端：机位房间查询响应式、详情请求代次、通知与系统表单 hydrated/dirty 防覆盖、SSE 401 主动刷新与跨标签单飞、角色响应式订阅、长列表完整分页或截断提示、实际按钮权限收敛。
升级：必须先执行 upgrade/1.0/identity-frame-delivery.sql 再启动新代码，新增 users.security_version/oidc_issuer/oidc_subject、host_alert_episodes.resolved_notify_pending、agent_report_frames 及 pending 索引。agent_report_frames 是本次首次引入，尚无已发布旧结构；开发库若执行过本轮中间版本，需删除该表后重跑脚本。
验证：cargo fmt、release workspace clippy --all-targets -D warnings 输出 Finished 无警告；workspace 全量测试各套件通过，沙箱外层 /proc 与 /etc/foims/encryption.key 限制另行返回非零；认证新增真实临时 PostgreSQL 18.7 用例验证历史事务与 OIDC 索引；前端 typecheck/build、Oxlint 395 文件、Biome 24 文件通过；nginx -t 与异步状态/采集数值/证书解析测试通过。可视化 selfcheck 仍受当前 Node 无 TypeScript 支持限制，已用 Vite/临时打包执行同一断言。未对开发业务库执行升级，未做真实 PostgreSQL 并发/崩溃恢复、IdP/BMC/交换机、浏览器多标签、systemd/polkit 与 pak.sh 部署验收。
版本：y 段 +1，根 Cargo.toml 0.33.72→0.33.73（同时修正 HEAD 清单停留 0.33.71 的漂移）；foims-auth 0.1.16→0.1.17、common 0.3.36→0.3.37、models 0.2.35→0.2.36、collect-service 0.1.54→0.1.55、snmp 0.1.40→0.1.41、ipmi 0.1.2→0.1.3、resource 0.1.43→0.1.44、data-management 0.2.22→0.2.23、visualization 0.2.13→0.2.14、x509-management 0.3.3→0.3.4、init 0.1.44→0.1.45、notify 0.1.5→0.1.6、services 0.2.1→0.2.2；frontend/package.json 与 package-lock 0.6.0→0.7.0。
v0.136.1
2026121613242301
修复合并上游（7677518d）引入的编译失败（缺陷修复，z 段 +1，仅后端代码结构）：
1. foims-auth/login：`mod.rs` 未声明随上游新增的 `cookies`、`external_user` 子模块，导致 `token.rs` 的 `super::cookies`/`super::external_user` 导入与 `mod.rs` 的再导出全部解析失败；补齐子模块声明，并把 `ExternalUser`/`TwoFactorStatus`/`find_or_create_external_user`/Cookie 辅助改为从实际定义模块再导出（不再经 token 私有导入转发）。
2. foims-snmp：`traffic::collect_nets` 返回与入参被改为 Arc 包装，但消费方 `metrics/trend.rs` 与 `SnmpState` 字段仍是普通 `BTreeMap`；回退 `collect_nets` 为普通 `BTreeMap` 并去掉 trend 中失效的 `into_owned()`。`resource/cache.rs` 的 `SelectionRows`/`EntitySensorSample`/`FamilySelection` 提升为 `pub(crate)`（消除 E0365 私有再导出与「类型比字段更私有」），driver 实际调用的 `drop_candidate`/`hr_processor_cores`/`mark_hr_processor_attempted`/`hr_processor_attempted` 补 `pub(super)`。`sensors.rs` 定向 GET 的列参数改传 `&Oid` 以匹配 `get_rows` 签名；`core/tests.rs` 补 `normalize_blank` 导入；`mem.rs` 单测 5 处 `vec!` 改数组（clippy useless_vec）。
3. foims-data-management：`import/resolve.rs` 与 `import/resolve/tests.rs` 同时存在同名 `mod tests`（合并遗留重复），删除 resolve.rs 内联的 203 行重复测试块。
4. src/i18n/zh.yml：`settings.pgpass_remove_failed` 多缩进两格使 rust_i18n 宏解析失败（proc macro panicked），按 en.yml 缩进对齐。
5. 合并带入的 29 个文件未按 rustfmt 格式化（CI `cargo fmt --check` 会拦截），`cargo fmt --all` 归一，无逻辑改动。
6. Cargo.lock 随根 manifest 0.33.71 重新生成：HEAD 锁文件残留 0.33.72/0.2.22/0.1.44/0.2.1 等与各 Cargo.toml 不一致的陈旧版本条目。
验证：cargo fmt --all --check、cargo build --workspace、cargo clippy --release --workspace --all-targets -- -D warnings（Finished 无警告）均通过；前端 npm run typecheck 通过；bash da-scripts/gen-ts-types.sh 退出码 0 且 generated 无漂移。未执行 cargo test 全量、pak.sh、真实 PostgreSQL 升级与设备端到端验证。
版本：仅 dev_version z+1（v0.136.0→v0.136.1），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.136.2
2026121616372001
表格对齐体系统一（前端样式重构，z 段 +1）：
1. 基础对齐内建：`tables.css` 在 `.data-table td`/`.data-table th` 上直接声明 `text-align: center`，删除上一版引入的 `.table-center` 整表变体与历史 `.col-center`（约 209 处）、`.index-column`（约 36 处）共三组对齐规则——列居中由逐列 opt-in 的附加类改为表格默认行为，消除同一对齐意图的三套实现。
2. 例外改为反向类：新增 `.col-left`（`.data-table th.col-left`/`td.col-left`）单列左对齐，含义为「整表居中、本列长文本例外」。
3. 其他表族同口径：`device-modals.css` 的 `.mac-group-table`、`.lldp-table` 基础规则补 `text-align: center`，并删除 `lldp-col-index`/`lldp-index` 的重复居中声明，LLDP 描述列 `.lldp-desc` 与实体分组标题行 `.entity-group-cell` 例外左对齐；`visualization.css` 的 `.topology-detail-table` 表头由左改居中并补单元格居中；`system.css` 的 `.recipients-table` 由左改居中（首列姓名/邮箱例外左对齐），删除 SNMP Trap 通道表在基础居中后变冗余的 th/td 居中声明；`agents.css` 为仅作对齐用途、本身无样式基类的 `.agent-nets-table` 补居中声明。
4. 模板清理：29 个 SFC 中 `col-center`/`index-column`/`table-center` 类名全部移除（仅剩该类的 class 属性整体删除，其余类保留）；长文本列改为 `.col-left`：`ResourcesPage` 网络区域/房间/机柜描述列、`LogsPage` 登录日志 UA 与错误信息、运行日志消息、通知内容、`NotificationTab` SMTP 主机与发件人、Webhook 目标名、`TaskLogsModal` 执行明细、`SnmpEventsModal` 事件详情、`DebugModal` MIB 描述、`UnknownDevicesModal` sysDescr。
验证：`npm run build`（含 vue-tsc --noEmit）通过；grep 确认全仓无 `col-center`/`index-column`/`table-center` 残留与空 class 属性；本机无 biome/oxlint 可执行文件，CSS/JS 静态检查未运行；未做浏览器端视觉验收。
版本：仅 dev_version z+1（v0.136.1→v0.136.2），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.136.3
2026121616484101
指标降采样桶落库命中已删除主机的外键报错修复（缺陷修复，z 段 +1，仅后端）：
1. 根因：`host_metrics_history.agent_id` 外键指向 `monitored_hosts(id)`，聚合器按 host_id 在内存保留分桶与失败重试队列。主机行被删除（手动删除 Agent、设备删除经 device_id 级联清理、同机删除后以新 id 重注册）后，残留桶的落库永久命中 SQLSTATE 23503；`requeue_failed` 每拍把批次推回重试队列，队列永不排空，`reclaim_idle` 又因 retry 非空无法回收，于是每 30s 重复 ERROR「违反外键约束 host_metrics_history_agent_id_fkey」并把该主机状态永久钉在内存。
2. 修复：`metrics_aggregator/write.rs` 新增 `is_host_missing`（23503 判定）；`flush_cutoff` 命中后丢弃整机内存状态（buckets/inflight/retry）并记 warn `log.agent.metrics_host_removed`（host_id 与桶数），其余失败仍走原有有界退避重试；同步更新 `reclaim_idle` 与模块文档注释，明确删除主机的残留状态由 flush 自愈，不依赖删除方逐点通知。
3. i18n：中英各新增 `log.agent.metrics_host_removed` 日志键。
验证：cargo fmt --all 通过；cargo clippy --release --workspace --all-targets -- -D warnings 输出 Finished 且无警告；cargo test -p foims-collect-service --lib metrics_aggregator 15 项通过（新增 23503 / 23505 / 非数据库错误的外键判定单测）。未连接真实 PostgreSQL 复现删除主机后的 flush 行为，未部署、未重启服务。
版本：仅 dev_version z+1（v0.136.2→v0.136.3），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.136.4
20261216165351
定时任务内置任务名称汉化（前端展示，z 段 +1）：
1. 新增 `frontend/src/utils/taskName.ts`：`taskDisplayName(name)` 把内置任务的稳定身份 `system_<task_type>`（后端 `task_catalog::system_task_seeds` 播种，不可改名）按既有 `scheduled_tasks.task_types.*` 词条翻译，词条缺失或用户自定义任务名称原样返回；不新增 i18n 键，避免同一类型出现两套译名。
2. `ScheduledTasksTab.vue` 名称列与 `TaskLogsModal.vue` 日志行统一改用该函数；日志行只有 `task_name`、无 `is_system` 标记，故按名称前缀判断。传给日志查询接口的 `task_name` 仍是原始身份值，未受影响。
3. 编辑弹窗的名称输入框保持原始身份值（系统内置任务只读），不参与翻译。
验证：`npm run typecheck`、`npm run build`（含 vue-tsc --noEmit）通过；未做浏览器端视觉验收，未运行 biome/oxlint。
版本：仅 dev_version z+1（v0.136.3→v0.136.4），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.136.5
20261216170122
定时任务来源标识从名称列移入类型列、编辑弹窗名称同步翻译（前端展示，z 段 +1）：
1. 来源标识改由类型列承载：`ScheduledTasksTab.vue` 删除名称列后的 `task-system-badge` 徽章，新增 `typeText` 按 `is_system` 输出 `scheduled_tasks.type_system`（系统内置 · 类型）/ `type_custom`（自定义 · 类型），系统内置任务在类型单元格挂 `type_system_tip` 提示；名称列只显示任务名称，用户自定义名称仍原样展示。
2. i18n：`scheduled_tasks.system_badge` 删除、`system_badge_tip` 更名 `type_system_tip`，中英各新增 `type_system`/`type_custom` 两条带 `{{type}}` 占位的词条（zh/en 键集双向一致）。
3. 编辑弹窗名称框接入 `taskDisplayName`：`ScheduledTaskModal.vue` 新增可写 computed `nameField`，内置任务只读展示译名、提交仍用原始身份 `system_<task_type>`，避免把译名写回身份；用户任务不受影响。
4. `styles/pages/system.css` 删除已无引用的 `.task-system-badge` 规则（含注释）。
验证：`npm run build`（含 vue-tsc --noEmit）通过；zh/en 词条键集递归比对无单边差异；grep 确认全仓无 `system_badge`/`task-system-badge` 残留；未做浏览器端视觉验收，未运行 biome/oxlint。
版本：仅 dev_version z+1（v0.136.4→v0.136.5），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.136.6
20261216170400
定时任务类型列只表达来源（前端展示，z 段 +1）：
1. 类型列收敛为来源二分：`ScheduledTasksTab.vue` 单元格改为按 `is_system` 输出 `scheduled_tasks.type_system`（系统内置）/ `type_custom`（自定义），不再拼接具体任务类型描述（内置任务的名称列已是同一译名，追加描述纯属冗余）；系统内置行仍保留 `type_system_tip` 悬浮说明。
2. 同步删除本文件内因此不再被引用的 `typeLabel` 函数与上一版新增的 `typeText` 包装，模板直接内联三元取词条。
3. i18n：`type_system`/`type_custom` 去掉 `{{type}}` 占位，改为纯来源词（中英同步）；`scheduled_tasks.task_types.*` 词条改为仅编辑弹窗类型下拉与名称翻译使用。
验证：`npm run build`（含 vue-tsc --noEmit）通过；未做浏览器端视觉验收，未运行 biome/oxlint。
版本：仅 dev_version z+1（v0.136.5→v0.136.6），根 Cargo.toml、各 crate Cargo.toml 与 frontend/package.json 均不联动。

v0.137.0
20261217110801
定时任务编辑弹窗类型统一为来源二分、执行器类型创建后不可变（前后端混合，y 段 +1）：
1. `ScheduledTaskModal.vue`：编辑时「类型」改为只读展示 `scheduled_tasks.type_system`/`type_custom`（与列表类型列同口径），仅创建保留执行器类型下拉（创建时必须选择任务动作）；`applyTypeDefaults` 去除编辑守卫（仅创建路径可达），提交载荷按创建/更新分流（更新不再携带 task_type）。
2. 后端 `ScheduledTaskUpdate` 移除 task_type 字段（破坏性变更，不留兼容层）：`update_scheduled_task` 删除 type_changed/effective_type/类型校验分支，system 身份锁仅剩名称，UPDATE SQL 参数位相应收敛。
3. 死代码清理：`task_catalog.rs` 移除仅测试可达的 `TaskTypeScope::AllRegistered`（`validate_task_type` 直接校验 USER_CREATABLE_TYPES，测试同步收敛）；列表排序白名单删除 task_type 分支（列表已不展示、不排序该列）。
4. i18n：`server.task.system_identity_locked` 改为仅名称锁定口径（zh/en 同步）；重新生成 TS 类型（ScheduledTaskUpdate），还原无关的 UserCreate.ts 既有漂移（上次合并遗留，非本次改动）。
验证：cargo fmt、cargo clippy --release --workspace --all-targets -D warnings、foims lib system 模块 44 项单测、npm run typecheck、npm run build、oxlint（改动文件）均通过；biome 独立二进制不在当前环境未运行，未做浏览器端视觉验收。
版本：y 段 +1（v0.136.6→v0.137.0），根 Cargo.toml 0.33.73→0.33.74、frontend/package.json 0.7.0→0.7.1 联动；foims-models 0.2.36→0.2.37（公开载荷结构变更）。
