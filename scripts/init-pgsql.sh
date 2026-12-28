#!/bin/bash
# FOIMS PostgreSQL 角色与数据库初始化脚本。
#
# 仅负责本机 PostgreSQL 的角色、数据库与授权；不修改 config.toml。
# 连接五要素由初始化向导的“连接测试”验证通过后，经 foims-init 原子写盘，
# 避免 shell sed 与 TOML 转义规则不一致。
#
# 用法：
#   sudo PG_PASSWORD='...' bash scripts/init-pgsql.sh
# 可选：PG_USER / PG_DATABASE / PG_HOST / PG_PORT。
# PG_HOST 非 localhost/127.0.0.1/::1 时不执行本机建库，由远程 DBA 预建。

set -euo pipefail
# 即便调用方误开 xtrace，也不得回显密码或展开后的敏感 SQL。
set +x

PG_USER="${PG_USER:-foims}"
PG_PASSWORD="${PG_PASSWORD:-}"
PG_DATABASE="${PG_DATABASE:-foims}"
PG_HOST="${PG_HOST:-localhost}"
PG_PORT="${PG_PORT:-5432}"

fail() {
    printf '错误: %s\n' "$1" >&2
    exit 1
}

usage() {
    cat <<'EOF'
用法: PG_PASSWORD=your_password bash scripts/init-pgsql.sh

可选环境变量:
  PG_USER      数据库角色名（默认 foims，最长 63 字符，不含换行）
  PG_PASSWORD  数据库密码（必需，1-256 字符，不含 CR/LF）
  PG_DATABASE  数据库名（默认 foims，最长 63 字符，不含换行）
  PG_HOST      localhost、127.0.0.1、::1 视为本机；其他值仅提示远程预建
  PG_PORT      PostgreSQL 端口（默认 5432）
EOF
}

if [ -z "$PG_PASSWORD" ]; then
    usage >&2
    fail "请设置 PG_PASSWORD"
fi

# 环境变量不能包含 NUL；这里拒绝 CR/LF，避免破坏 psql 输入与命令参数。
validate_identifier() {
    local label="$1"
    local value="$2"
    # PostgreSQL 标识符上限按字节计算，不能按 Unicode 字符数判断。
    local LC_ALL=C
    [ -n "$value" ] || fail "$label 不能为空"
    [ "${#value}" -le 63 ] || fail "$label 最长 63 字节"
    case "$value" in
        *[!A-Za-z0-9_]*) fail "$label 仅允许字母、数字和下划线" ;;
    esac
}

validate_identifier "PG_USER" "$PG_USER"
validate_identifier "PG_DATABASE" "$PG_DATABASE"
if [ "${#PG_PASSWORD}" -gt 256 ] || [[ "$PG_PASSWORD" == *$'\n'* || "$PG_PASSWORD" == *$'\r'* ]]; then
    fail "PG_PASSWORD 最长 256 字符且不得包含 CR/LF"
fi
case "$PG_PORT" in
    ''|*[!0-9]*) fail "PG_PORT 必须是 1-65535 的数字" ;;
esac
if [ "$PG_PORT" -lt 1 ] || [ "$PG_PORT" -gt 65535 ]; then
    fail "PG_PORT 必须是 1-65535 的数字"
fi

# 允许向导中粘贴的 [::1] 形式；仅用于就绪探测和本机/远程判断。
PG_HOST="${PG_HOST#[}"
PG_HOST="${PG_HOST%]}"
case "$PG_HOST" in
    ''|*[!A-Za-z0-9._:-]*) fail "PG_HOST 含非法字符" ;;
esac
[ "${#PG_HOST}" -le 255 ] || fail "PG_HOST 最长 255 字符"

printf '%s\n' "=== FOIMS PostgreSQL 初始化 ==="
printf '角色: %s\n数据库: %s\n目标: %s:%s\n' \
    "$PG_USER" "$PG_DATABASE" "$PG_HOST" "$PG_PORT"

is_local_host=0
case "$PG_HOST" in
    localhost|127.0.0.1|::1) is_local_host=1 ;;
esac

if [ "$is_local_host" -eq 0 ]; then
    cat <<'EOF'
远程数据库模式：本脚本不连接远程服务器，也不会创建角色或数据库。
请由 DBA 预建数据库和角色，并确保账号是库所有者且具有 CREATEDB 权限。
随后在初始化向导第 2 步填写连接信息，由连接测试统一验证并保存配置。
EOF
    exit 0
fi

command -v psql >/dev/null 2>&1 || fail "未找到 psql，请先安装 PostgreSQL 客户端"
command -v pg_isready >/dev/null 2>&1 || fail "未找到 pg_isready，请先安装 PostgreSQL 客户端"
command -v base64 >/dev/null 2>&1 || fail "未找到 base64 命令"

run_privileged() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        fail "需要 root 或 sudo 权限，以 postgres 系统账号执行本机管理 SQL"
    fi
}

# 清除调用方的 PG* 环境，避免误连其他实例或把口令传给 postgres 进程。
run_postgres_psql() {
    local database="$1"
    shift
    local -a cleaner=(env -u PGHOST -u PGPORT -u PGUSER -u PGPASSWORD -u PGDATABASE -u PGPASSFILE)
    if [ "$(id -u)" -eq 0 ]; then
        if command -v runuser >/dev/null 2>&1; then
            runuser -u postgres -- "${cleaner[@]}" psql -X -v ON_ERROR_STOP=1 -p "$PG_PORT" -d "$database" "$@"
        elif command -v sudo >/dev/null 2>&1; then
            sudo -u postgres -- "${cleaner[@]}" psql -X -v ON_ERROR_STOP=1 -p "$PG_PORT" -d "$database" "$@"
        else
            fail "root 环境缺少 runuser/sudo，无法切换到 postgres 系统账号"
        fi
    else
        command -v sudo >/dev/null 2>&1 || fail "非 root 执行需要 sudo"
        sudo -u postgres -- "${cleaner[@]}" psql -X -v ON_ERROR_STOP=1 -p "$PG_PORT" -d "$database" "$@"
    fi
}

# 服务名在 Debian/Ubuntu 与 RHEL 系分别可能是 postgresql 或 postgresql-N。
if ! pg_isready -h "$PG_HOST" -p "$PG_PORT" >/dev/null 2>&1; then
    command -v systemctl >/dev/null 2>&1 || fail "PostgreSQL 未运行，且 systemctl 不可用；请手动启动后重试"
    unit="$(systemctl list-unit-files --type=service --no-legend --no-pager 2>/dev/null \
        | awk '$1 ~ /^postgresql(\.service|@.*\.service|-[0-9]+\.service)$/ {print $1}' \
        | sort \
        | awk '$0 == "postgresql.service" {print; found=1} !found && first == "" {first=$0} END {if (!found) print first}')"
    [ -n "$unit" ] || fail "PostgreSQL 未运行，且未找到 postgresql 服务单元；请手动启动后重试"
    printf '启动 PostgreSQL 服务: %s\n' "$unit"
    run_privileged systemctl start "$unit"
    ready=0
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        if pg_isready -h "$PG_HOST" -p "$PG_PORT" >/dev/null 2>&1; then
            ready=1
            break
        fi
        sleep 1
    done
    [ "$ready" -eq 1 ] || fail "PostgreSQL 服务已尝试启动，但 ${PG_HOST}:${PG_PORT} 仍未接受连接"
fi

# 密码只以 Base64 文本进入标准输入，避免原文出现在 SQL 或 psql/sudo 的
# 命令行。角色/库名已在入口限制为字母、数字、下划线，SQL 中仍统一使用
# format('%I') 引用，密码使用 format('%L') 生成安全字符串字面量。
USER_B64="$(printf '%s' "$PG_USER" | base64 -w0)"
PASSWORD_B64="$(printf '%s' "$PG_PASSWORD" | base64 -w0)"
DATABASE_B64="$(printf '%s' "$PG_DATABASE" | base64 -w0)"

printf '%s\n' "创建/更新角色与数据库（授权可能需要 postgres 系统账号密码）..."
run_postgres_psql postgres <<SQL
\\set user_b64 '$USER_B64'
\\set password_b64 '$PASSWORD_B64'
\\set database_b64 '$DATABASE_B64'
CREATE TEMP TABLE foims_input (role_name text, database_name text, password text);
INSERT INTO foims_input VALUES (
    convert_from(decode(:'user_b64', 'base64'), 'UTF8'),
    convert_from(decode(:'database_b64', 'base64'), 'UTF8'),
    convert_from(decode(:'password_b64', 'base64'), 'UTF8')
);
SELECT format('CREATE ROLE %I LOGIN PASSWORD %L CREATEDB', role_name, password)
FROM foims_input
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = role_name)\gexec
SELECT format('ALTER ROLE %I WITH LOGIN PASSWORD %L CREATEDB', role_name, password)
FROM foims_input
WHERE EXISTS (SELECT 1 FROM pg_roles WHERE rolname = role_name)\gexec
SELECT format('CREATE DATABASE %I OWNER %I', database_name, role_name)
FROM foims_input
WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = database_name)\gexec
SELECT format('REVOKE ALL ON DATABASE %I FROM PUBLIC', database_name) FROM foims_input\gexec
SQL

# 第二次连接目标库授权；临时表不跨 psql 会话，因此只传角色名。
run_postgres_psql "$PG_DATABASE" <<SQL
\\set user_b64 '$USER_B64'
CREATE TEMP TABLE foims_input (role_name text);
INSERT INTO foims_input VALUES (convert_from(decode(:'user_b64', 'base64'), 'UTF8'));
SELECT format('GRANT CONNECT, TEMPORARY, CREATE ON DATABASE %I TO %I', current_database(), role_name) FROM foims_input\gexec
SELECT format('GRANT ALL ON SCHEMA public TO %I', role_name) FROM foims_input\gexec
SELECT format('DO \$do\$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_database d JOIN pg_roles r ON r.rolname = %L WHERE d.datname = current_database() AND (pg_get_userbyid(d.datdba) = %L OR r.rolsuper)) THEN RAISE EXCEPTION ''FOIMS role is not the database owner or a superuser; transfer ownership first''; END IF; END \$do\$', role_name, role_name) FROM foims_input\gexec
SELECT format('GRANT ALL PRIVILEGES ON ALL TABLES IN SCHEMA public TO %I', role_name) FROM foims_input\gexec
SELECT format('GRANT ALL PRIVILEGES ON ALL SEQUENCES IN SCHEMA public TO %I', role_name) FROM foims_input\gexec
SELECT format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public GRANT ALL ON TABLES TO %I', role_name, role_name) FROM foims_input\gexec
SELECT format('ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA public GRANT ALL ON SEQUENCES TO %I', role_name, role_name) FROM foims_input\gexec
SQL

cat <<EOF
PostgreSQL 角色、数据库与授权已准备完成。
下一步：在初始化向导第 2 步填写以下连接信息并点击“连接测试”：
  主机: $PG_HOST
  端口: $PG_PORT
  数据库: $PG_DATABASE
  用户名: $PG_USER
密码仅在向导页面输入；测试通过后由服务写入 /etc/foims/config.toml。
EOF
