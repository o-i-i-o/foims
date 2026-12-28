#!/bin/sh
set -e

cd ~/foims

echo 编译后端
cargo build --release

echo 构建前端
(cd frontend && npm run build)

echo 安装到生产目录
echo 创建工作目录验证
sudo mkdir -p /etc/foims/nginx
sudo mkdir -p /etc/ssl/foims-ca  /etc/ssl/foims-certs  /etc/ssl/foims-import-cas  /etc/ssl/foims-import-certs

echo 删除旧版静态资源
sudo rm -rf /usr/share/foims/web

echo 删除旧版程序
sudo rm -f /usr/bin/foims
sudo rm -f /usr/bin/foims-nginx-apply

echo 处理新的可执行文件
sudo cp -f target/release/foims /usr/bin/foims
sudo chmod 755 /usr/bin/foims

sudo mkdir -p /usr/share/foims/web
sudo cp -rf frontend/dist/. /usr/share/foims/web/

echo 配置静态资源文件目录权限
sudo find /usr/share/foims/web -type d -exec chmod 755 {} +
sudo find /usr/share/foims/web -type f -exec chmod 644 {} +

# 数据库备份目录：初始化向导与定时备份任务的唯一落点，必须归服务用户所有
# 且可写（属主为 root 时向导备份会因 chmod EPERM 失败）
echo 创建数据库备份目录
sudo install -d -o foims -g foims -m 750 /usr/share/foims/backups

echo 更新Nginx配置文件
sudo rm -f /etc/nginx/conf.d/foims-dev.conf
sudo rm -f /etc/nginx/conf.d/foims.conf
sudo install -d -o foims -g foims -m 755 /etc/foims/nginx

# 统一使用生产 HTTPS 配置；nginx 启动前必须已有默认证书（与包安装 postinst 同口径幂等生成）
FOIMS_CERT=/etc/ssl/foims-certs/default_cert.pem
FOIMS_KEY=/etc/ssl/foims-certs/default_cert.key
if [ ! -f "$FOIMS_CERT" ] || [ ! -f "$FOIMS_KEY" ] \
    || ! sudo openssl x509 -checkend 86400 -noout -in "$FOIMS_CERT" >/dev/null 2>&1; then
    sudo openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -keyout "$FOIMS_KEY" -out "$FOIMS_CERT" -days 3650 \
        -subj "/O=FOIMS/CN=$(hostname)" \
        -addext "subjectAltName=DNS:$(hostname),DNS:localhost,IP:127.0.0.1,IP:::1"
    sudo chmod 644 "$FOIMS_CERT"
    sudo chmod 600 "$FOIMS_KEY"
fi

sudo install -m 644 -o foims -g foims deploy/nginx/foims.conf /etc/foims/nginx/foims.conf
if [ -f /etc/nginx/nginx.conf ] && ! grep -Eq '^[[:space:]]*include[[:space:]]+/etc/foims/nginx/foims\.conf;' /etc/nginx/nginx.conf; then
    TMP_CONF=$(mktemp)
    if awk -v inc='include /etc/foims/nginx/foims.conf;' '
        !inserted {
            line = $0
            sub(/^[[:space:]]+/, "", line)
            sub(/[[:space:]]+$/, "", line)
            if (line == "http {" || line == "http{") {
                print
                print "    " inc
                inserted = 1
                next
            }
        }
        { print }
        END { exit inserted ? 0 : 1 }
    ' /etc/nginx/nginx.conf > "$TMP_CONF"; then
        sudo tee /etc/nginx/nginx.conf < "$TMP_CONF" >/dev/null
        rm -f "$TMP_CONF"
    else
        rm -f "$TMP_CONF"
        echo "错误：无法在 /etc/nginx/nginx.conf 的 http 块写入 FOIMS include" >&2
        exit 1
    fi
fi

echo 拷贝配置文件到 /etc/foims/config.toml

# 开发配置可能含本机数据库凭据；覆盖前保留一份带时间戳的现场副本，
# 避免部署脚本一次执行即不可恢复地覆盖运维配置。
if sudo test -f /etc/foims/config.toml; then
    BACKUP="/etc/foims/config.toml.bak.$(date +%Y%m%d%H%M%S)"
    sudo cp -p /etc/foims/config.toml "$BACKUP"
    echo "原配置已备份到 $BACKUP"
fi
sudo install -m 640 -o foims -g foims config.toml /etc/foims/config.toml

echo 修改配置文件中 socket 属组与 nginx worker 用户主组一致
# 从 nginx.conf 提取 user 指令的第一个字段；缺省回退 Debian 的 www-data。
NGINX_USER=$(sudo sed -n 's/^[[:space:]]*user[[:space:]]\+\([^[:space:];]\+\).*/\1/p' /etc/nginx/nginx.conf | head -n1)
if [ -z "$NGINX_USER" ] || ! getent passwd "$NGINX_USER" >/dev/null 2>&1; then
    NGINX_USER=www-data
fi
NGINX_GROUP=$(id -gn "$NGINX_USER")

# 只替换 [server.listen] 段中的 uds_group，避免误改其他同名键。
sudo sed -i "/^\[server\.listen\]/,/^\[/ s|^uds_group[[:space:]]*=.*|uds_group = \"$NGINX_GROUP\"|" /etc/foims/config.toml
sudo install -d -m 755 /etc/systemd/system/foims.service.d
printf '[Service]\nSupplementaryGroups=%s\n' "$NGINX_GROUP" | sudo tee /etc/systemd/system/foims.service.d/uds-group.conf >/dev/null

echo 更新foims服务文件
sudo rm -f /etc/systemd/system/foims.service
sudo rm -f /etc/systemd/system/foims-nginx-apply.service
sudo cp -f deploy/services/foims.service /etc/systemd/system/foims.service
sudo install -D -m 644 deploy/polkit/foims.rules /usr/share/polkit-1/rules.d/foims.rules
sudo systemctl daemon-reload


echo 重启服务
sudo systemctl restart foims
sudo systemctl status foims

sudo systemctl restart nginx
sudo systemctl status nginx

exit
