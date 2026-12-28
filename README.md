# F-OIMS — Organization Infrastructure Management System

F-OIMS（组织基础设施管理系统）基于 Rust 与 Vue 3，为网络管理员提供组织人员、IP 地址、交换机、机房/机柜/工位、线缆链路、网络拓扑和主机指标的统一管理。

简体中文 | [English](README_EN.md)

> 本 README 负责安装、升级与快速入口；逐模块操作说明见[用户手册](docs/document.md)。

## 核心能力

- **组织与空间**：多级组织树、组织模板、员工台账；房间、机柜、U 位、配线架、工位及责任人管理。
- **网络资源**：IPv4/IPv6 双栈网段、网络区域、网关与 DNS、IP/MAC/端口观测、自动分配与状态判活。
- **设备与链路**：SNMP v1/v2c/v3 采集端口、MAC/ARP、LLDP/CDP、VLAN、LAG、PoE、STP、硬件实体、传感器与链路质量；IPMI 带外监控；网口—配线架—出口点线缆链路。
- **可视化**：工位 SVG 布局、机柜 U 位视图、全局拓扑、LLDP/CDP 自动发现与链路候选。
- **主机监控**：Agent、SNMP、IPMI 三类来源统一展示；实时快照、历史曲线、阈值告警、SNMP Trap/Inform 与观测事件。
- **认证与审计**：本地账号、LDAP、OIDC SSO、邮箱验证码与 TOTP 2FA；双令牌、限流、应用层 fail2ban、操作/登录/运行日志及 syslog 外发。
- **系统运维**：SMTP 与 Webhook 通知、CSV 导入导出、数据库 SQL 备份、配置备份恢复、定时任务、X.509 证书和 systemd 服务管理。
- **国际化**：简体中文与 English，前后端词条同步切换。

## 架构与网络边界

| 组件 | 说明 |
| --- | --- |
| 后端 | Rust workspace，Axum 0.8；以 h2c 监听 Unix Domain Socket，默认 `/run/foims/api.sock`，不直接暴露 TCP API |
| 前端 | Vue 3 + Vite，MPA 三入口：`index.html`（登录）、`init_index.html`（初始化）、`main.html`（主应用）；由 nginx 托管 |
| 数据库 | PostgreSQL 16+，SQLx 异步访问 |
| Agent | 独立仓库 [foims-agent](https://github.com/o-i-i-o/foims-agent)，负责主机指标采集；主仓只包含服务端接收、组包与管理代码 |
| nginx | TLS、HTTP/2、可选 HTTP/3、安全响应头、静态资源与 API 反向代理 |

需要单独放行的 UDP 端口：

- **9100**：Agent 指标上报（HTTP/3 + mTLS，实际监听地址/端口可在「系统管理 → 数据管理 → Agent 服务」调整）。
- **162**：SNMP Trap/Inform 接收；也可配置为 1025–65534 的非特权端口。修改后同步调整防火墙。

## 安装

### 方式一：安装包部署（推荐）

1. 从 [Releases](https://github.com/o-i-i-o/foims/releases) 下载与系统架构匹配的主程序包：
   - Debian/Ubuntu：`foims_<版本>_amd64.deb` 或 `..._arm64.deb`
   - RHEL 系：`foims-<版本>-1.x86_64.rpm` 或 `...aarch64.rpm`
2. 准备 PostgreSQL 16+ 与 nginx。安装包会检查对应服务单元或运行中的进程，但不强制由包管理器安装它们。
3. 安装软件包。包脚本会创建 `foims` 系统用户、目录和默认自签名证书，对齐 nginx 的 UDS 属组，并注册、启动服务。
4. 按[初始化流程](#初始化)完成建库/导入与管理员创建。

```bash
# Debian / Ubuntu
sudo dpkg -i foims_*_amd64.deb

# RHEL 系
sudo rpm -ivh foims-*.x86_64.rpm

sudo systemctl status foims nginx
```

安装后的关键路径：

| 路径 | 用途 |
| --- | --- |
| `/etc/foims/config.toml` | 生产配置（安装包保留本地修改） |
| `/usr/bin/foims` | 后端程序 |
| `/usr/share/foims/web/` | 前端构建产物，入口 HTML 直接位于该目录 |
| `/usr/share/foims/backups/` | 定时任务与向导产生的数据库备份 |
| `/var/log/foims/` | 后端日志 |
| `/etc/ssl/foims-ca/`、`/etc/ssl/foims-certs/` | 站点 CA、服务端与 Agent 证书物料 |
| `/usr/share/foims/scripts/init-pgsql.sh` | 数据库与账号初始化辅助脚本 |

升级时安装新版本包即可。**升级前先备份数据库**；若版本说明要求执行 `upgrade/` 下的 SQL，应先完成数据库迁移再启动新程序。不要用仓库中的示例配置覆盖现有 `/etc/foims/config.toml`。

### 方式二：源码构建与手动部署

构建依赖：

- Rust：**1.94 或更高**（当前依赖的最低 rust-version 为 1.94；推荐使用 stable 最新版）。
- Node.js：**22.12 或更高**，或 20.19+；推荐 Node.js 24，CI 使用 Node.js 24。
- PostgreSQL：16+。
- nginx：建议 1.28.1+，需支持 h2c 上游；HTTP/3 需另行编译 QUIC 支持。
- 系统：Linux amd64/arm64；Debian 11+、Ubuntu 24.04+ 或同等发行版。
- 构建工具：C 编译器、`pkg-config`；完整打包还需要 `dpkg-deb`、`rpmbuild`、`zip`。

```bash
git clone https://github.com/o-i-i-o/foims.git
cd foims
cargo build --release
(cd frontend && npm ci && npm run build)
```

手动部署不能只复制二进制，至少还需：

```bash
sudo useradd --system --home /nonexistent --shell /usr/sbin/nologin foims
sudo install -d -o foims -g foims /etc/foims /etc/foims/nginx /var/log/foims \
  /usr/share/foims/web /usr/share/foims/backups \
  /etc/ssl/foims-ca /etc/ssl/foims-certs \
  /etc/ssl/foims-import-certs /etc/ssl/foims-import-cas

sudo install -m 0755 target/release/foims /usr/bin/foims
sudo install -m 0644 -o foims -g foims deploy/nginx/foims.conf /etc/foims/nginx/foims.conf
sudo cp -a frontend/dist/. /usr/share/foims/web/
sudo cp config.toml.example /etc/foims/config.toml
sudo chown foims:foims /etc/foims/config.toml
sudo chmod 0640 /etc/foims/config.toml
```

随后：

1. 保留 `[jwt].secret` 的示例占位符即可：首次启动会为当前部署生成随机密钥并写回配置；也可通过 `FOIMS_JWT_SECRET` 显式提供。已有自定义密钥不会自动轮换。
2. 准备 PostgreSQL 数据库与账号，并确认 `[server.listen]` 的 UDS 路径和属组。
3. 对照 [deploy/services/foims.service](deploy/services/foims.service) 检查运行用户、路径与安全限制；文末命令会复制并注册该单元。
4. 站点配置正文为 `/etc/foims/nginx/foims.conf`（属主 `foims`，证书管理页运行期直接改写），参考 [deploy/nginx/foims.conf](deploy/nginx/foims.conf) 配置 TLS 与 UDS；在 `/etc/nginx/nginx.conf` 的 `http {}` 块内加入 `include /etc/foims/nginx/foims.conf;`。手动准备证书，或先使用 `openssl` 生成临时自签名证书。
5. 校准 `foims.service` 中的 `User`、`Group`、`SupplementaryGroups` 和 `ReadWritePaths`，确保服务账户能读取配置/证书、写日志与备份。仓库内单元已启用 `ProtectSystem=strict`，并在 `ReadWritePaths` 中放行 `/etc/ssl/foims-ca`、`/etc/ssl/foims-certs`、`/etc/ssl/foims-import-certs`、`/etc/ssl/foims-import-cas`；自行改写时须保留这四项，且确认四个目录都已按上文创建，否则服务会因挂载命名空间初始化失败而无法启动。
6. 执行 `nginx -t`，然后启动服务：

```bash
sudo cp deploy/services/foims.service /etc/systemd/system/foims.service
sudo systemctl daemon-reload
sudo systemctl enable --now foims
sudo nginx -t && sudo systemctl reload nginx
```

也可使用 `bash scripts/build-pkgs.sh` 构建 deb/rpm/zip 发布产物，再通过包管理器安装，以减少手工权限遗漏。

### 准备 PostgreSQL

数据库需要预先存在。可使用辅助脚本创建用户和数据库：

```bash
sudo PG_PASSWORD='替换为强密码' bash /usr/share/foims/scripts/init-pgsql.sh
```

可选环境变量：`PG_USER`（默认 `foims`）、`PG_DATABASE`（默认 `foims`）、`PG_HOST`（默认 `localhost`）、`PG_PORT`（默认 `5432`）。角色名和库名仅允许字母、数字、下划线；密码不会回显或写入配置。本机模式下脚本通过 `postgres` 系统账号执行建库并授予库主权限与 `CREATEDB`；远程模式只给出提示，需由 DBA 预先建库授权。脚本不修改 `config.toml`，随后在初始化向导第 2 步输入连接信息，连接测试通过后由服务统一、原子写回。

也可手动执行等效 SQL：

```sql
CREATE USER foims WITH PASSWORD '替换为强密码' CREATEDB;
CREATE DATABASE foims OWNER foims;
```

初始化向导的连接测试要求：目标数据库可连接，账号是库主或超级用户，并具有 `CREATEDB`。业务运行期不需要持续使用超级用户。

### 初始化

1. 确认 `/etc/foims/config.toml`（开发运行时为 `./config.toml`）中 `[init].enabled = true`。
2. 访问 `https://<服务器地址>/init_index.html`。使用默认自签名证书时，浏览器会提示不受信任，可在核对证书后继续，或换成正式证书。
3. 按向导完成 PostgreSQL 检查、连接配置、新建表或导入 SQL、创建管理员。
4. 在第 3、4 步点击“获取验证码”，然后查看后端日志中的 **16 位控制台验证码**：

   ```bash
   sudo journalctl -u foims -f
   # 日志文件位于 /var/log/foims/ 时也可直接查看对应日志
   ```

   验证码有效期 15 分钟，且成功使用一次后立即失效；每次获取新码会使旧码失效。
5. 初始化完成后服务会自动重启。若以开发方式直接运行且无法由 systemd 重启，按页面提示手动重启进程。确认 `init.enabled` 已被置为 `false` 后回到登录页。

> **初始化访问限制**：nginx 示例与后端均只允许回环来源，后端还要求 Host 为 localhost/127.0.0.1/::1。推荐在服务器本机浏览器操作，或使用 SSH 本地端口转发，例如将服务器 443 转发到本机 8443 后访问 `https://127.0.0.1:8443/init_index.html`。只在 nginx 的 `/api/init` 中追加远程 `allow` 不能完成放行；切勿因此关闭后端校验。初始化结束后应确认入口不可再被普通访问。

### 开发调试

后端开发运行时优先读取 `./config.toml`；UDS 绑定及属组设置可能需要 root 或相应 capabilities：

```bash
cp config.toml.example config.toml
cargo run
```

前端 dev server：

```bash
cd frontend
npm ci
npm run dev        # http://localhost:5173
```

Vite 将 `/api` 代理到本机 nginx 的 `https://127.0.0.1`（`secure: false` 以适配自签证书）。开发与生产统一使用 [deploy/nginx/foims.conf](deploy/nginx/foims.conf)（80 端口跳转 443 HTTPS），部署脚本 `da-scripts/pak.sh` 同样安装该配置。Vite 开发入口为 `http://localhost:5173`；生产页面由 nginx 在 HTTPS 下托管 `frontend/dist/`。

## 配置

配置按以下顺序查找：

1. `/etc/foims/config.toml`：生产与 systemd 服务唯一落点。
2. `./config.toml`：仅供开发目录中直接运行二进制。

完整字段、默认值和校验范围见 [config.toml.example](config.toml.example)。注意：

- 数据库密码、JWT 密钥、Agent 注册令牌、SNMP/IPMI 凭据等敏感值不会通过管理 API 明文回显。
- **SNMP Trap、Agent 接收服务、通知、LDAP/OIDC、限流等运行配置已数据库化**：在网页“系统管理”中保存后生效或热重载，不要继续向 TOML 添加旧段；TOML 只在全新部署首次启动时一次性导入。
- 修改 `[jwt]`、数据库连接等启动期配置后，可能需要重启 `foims`；页面会给出重启提示。
- `public_url` 用于外部访问地址与 Agent 上报地址推导，应填写浏览器/Agent 实际可达的完整来源，例如 `https://foims.example.com`。
- 防火墙只需开放 nginx 的 80/443，以及确需使用的 Agent/Trap UDP 端口；不要把 UDS 或数据库暴露到不受信网络。

## 快速开始

1. **组织**：在“组织管理”建立组织树和员工；需要统一层级时先维护组织模板。
2. **网络**：在“资源管理 → 网络区域”建立区域，再添加 IPv4/IPv6 网段；网关必须属于对应 CIDR。
3. **空间**：按实际房型创建房间，再添加机柜、U 位、配线架或工位，并关联组织、网段和责任人。
4. **设备**：在“设备”页添加交换机/服务器等设备，配置管理 IP、组织、位置和 SNMP/IPMI 凭据；先测试连接，再同步端口与台账。
5. **IP 与链路**：在“设备详情（IP）”查看观测地址、拉取 MAC、自动分配可用 IP；在“线路”维护网口—配线架—出口点连接。
6. **可视化**：绘制工位/机柜布局，或在全局拓扑中基于 LLDP/CDP 发现链路；拖动后的布局通常会自动保存，机柜布局也可手动保存。
7. **监控**：安装 Agent 或启用 SNMP/IPMI 轮询，在“主机监控”查看实时状态、历史曲线、SNMP 事件与未知设备。
8. **告警与通知**：在主机监控页配置阈值和抖动抑制，在“系统管理 → 通知配置”配置 SMTP、邮件订阅人与 Webhook 目标。
9. **运维**：在“定时任务”启用备份、日志清理、MAC 同步、IP 状态判活和密码到期禁用；下载并验证数据库备份，定期检查操作与登录日志。

角色可见性和详细约束见[用户手册](docs/document.md)的“角色与权限”和各模块章节。

## 验证与开发命令

```bash
cargo fmt
cargo clippy --release --workspace --all-targets -- -D warnings
cargo test --workspace

cd frontend
npm run typecheck
npm run build
npm run selfcheck:viz
npx --yes @biomejs/biome@2.6.8 check frontend
npx --yes oxlint@1.94.0
```

后端 API 载荷变化后运行 `bash da-scripts/gen-ts-types.sh`，并提交重新生成的类型；不要手改 `frontend/src/types/api/generated/`。版本号与升级 SQL 规则见 [docs/dev_version.md](docs/dev_version.md) 和 [AGENTS.md](AGENTS.md)。

## 文档

- **[用户手册](docs/document.md)**：初始化、各模块操作、角色权限、监控告警、备份恢复与常见问题。
- [代码风格规范](docs/code-style.md)：前后端唯一权威开发规范。
- [CSS 规范](docs/CSS-style.md)。
- [版本记录](docs/dev_version.md)。
- [部署样例](deploy/)：nginx、systemd、fail2ban。
- [数据库升级脚本](upgrade/)：按当前大版本选择，执行前阅读对应 SQL 与版本记录。
- [协作与构建说明](AGENTS.md)。

## License

本项目采用 [GPL-3.0-or-later 许可证](LICENSE)。

Copyright (c) 2025-2026 oi-io <boss@oi-io.cc>

本项目为自由软件，可依据自由软件基金会发布的 GNU GPL v3（或更新版本）许可证重新发布或修改，详见 [LICENSE](LICENSE)。

## Third-Party Components

主要开源组件包括 Axum、SQLx、Tokio、ldap3、openidconnect、async-snmp、rcgen 与 x509-parser。完整组件清单见 [NOTICE](NOTICE)，许可证全文见 [third-party-licenses/](third-party-licenses/)。

## Author

**oi-io** — [boss@oi-io.cc](mailto:boss@oi-io.cc)

## 贡献

欢迎提交 Issue 和 Pull Request。提交前请阅读 [docs/code-style.md](docs/code-style.md)，完成上述格式、lint、类型检查与必要测试，并按规则更新版本记录。

## 支持

- 提交 GitHub Issue；
- QQ 群：1107983881；
- 邮箱：boss@oi-io.cc；
- 提供有偿部署服务，可邮件联系。

如果此程序对您有帮助，可通过仓库 Releases 或作者邮箱了解捐赠方式。

---

**FOIMS — 让组织基础设施管理更清晰、可靠。**
