#!/bin/sh
set -e

NGINXCONF=/etc/nginx/nginx.conf
cd /home/oi-io/foims

echo 编译后端
cargo build --release

echo 构建前端
(cd frontend && npm run build)

echo 安装到生产目录

echo 删除旧版静态资源
sudo rm -rf /usr/share/foims/web

echo 删除旧版程序
sudo rm -f /usr/bin/foims

sudo cp -f target/release/foims /usr/bin/foims
sudo cp -f target/release/foims-nginx-apply /usr/bin/foims-nginx-apply
sudo chmod 755 /usr/bin/foims /usr/bin/foims-nginx-apply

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
sudo cp -f deploy/nginx/foims-dev.conf /etc/nginx/conf.d/foims-dev.conf

echo 拷贝配置文件到 /etc/foims/config.toml
sudo mkdir -p /etc/foims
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
sudo cp -f deploy/services/foims.service /etc/systemd/system/foims.service
sudo cp -f deploy/services/foims-nginx-apply.service /etc/systemd/system/foims-nginx-apply.service
sudo install -D -m 644 deploy/polkit/foims.rules /usr/share/polkit-1/rules.d/foims.rules
sudo systemctl daemon-reload


echo 重启服务
sudo systemctl restart foims
sudo systemctl status foims

sudo systemctl restart nginx
sudo systemctl status nginx

exit
