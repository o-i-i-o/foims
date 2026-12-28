# 本文件为开发用版本号控制规则和版本变更独立文本记录

# 开发版本号格式为vxx.yy.zz，
- 除按规则归零外，每次只修改一个段
- xx变更时，yy归零，zz归零；yy变化时，xx不变，zz归零
- z 每次 修复bug、小幅度优化性能、小功能增加 则z+1，z>99则y+1，z归零
- y 每次 增加功能、增加crate、代码大面积重构、性能大幅提升 则y+1，z归零
- x 大版本更新由项目负责人手动触发
- 未做git提交，版本号保持不变
- 首个0省略 06.06.10 > 6.6.10

# 前端和crate版本各自递增
- 某crate版本变更主Cargo.toml的版本都要关联变更（本次修改只涉及crate a则修改crate a 和lib的版本号，crate b版本号不变）
- 前端自切换 Vue 3 + Vite 工程起由 frontend/package.json 的 version 字段承载版本号，复用本文件同一套 x/y/z 判级机制，不涉及后端代码的修改不再 bump 根 Cargo.toml；Vite 内容指纹（assets/ 哈希文件名）仅承担构建产物缓存命名

### 重要！本文件只作为版本记录，禁止智能体全量引用本文档造成上下文超限制
版本摘要
- 认证修复与 HTTPS 统一：删除 HTTP 开发配置 `foims-dev.conf`，`pak.sh`、Vite 代理与现场 nginx 统一走 `foims.conf` HTTPS（消除 HTTP 下 `Secure` Cookie 被拒存导致登录后立即退出，密码找回 `public_url` 示例补全 `https://`）；前端会话失效改为立即跳转并将原因持久化到登录页标题下方首屏可见位置展示，refresh 区分凭证失效与网络/5xx 临时故障，logout 归入公共端点；后端改密在事务行锁内校验旧密码，`is_secure_from_parts` 仅对可信回环/UDS 来源采信 `X-Forwarded-Proto`。
