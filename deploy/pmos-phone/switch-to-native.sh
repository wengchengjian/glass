#!/bin/sh
# 把手机节点从 docker 容器切到原生 systemd 服务（需 root 执行）。
# 由 deploy/pmos-phone/README.md 记录，回滚种子是 glass-host.service.docker。
set -e

echo '== 1/5 安装 chromium + 中文字体 =='
apk add --no-cache chromium font-noto-cjk

echo '== 2/5 保留 docker 单元作为回滚种子 =='
cp /etc/systemd/system/glass-host.service /etc/systemd/system/glass-host.service.docker

echo '== 3/5 安装原生单元 =='
install -m 0644 /opt/glass/deploy/pmos-phone/glass-host.native.service /etc/systemd/system/glass-host.service
systemctl daemon-reload
systemctl cat glass-host | head -12

echo '== 4/5 重启（停掉 docker compose，起原生进程）=='
systemctl restart glass-host
sleep 6

echo '== 5/5 结果 =='
systemctl is-active glass-host
journalctl -u glass-host -n 25 --no-pager
echo '== docker 残留 =='
docker ps --format '{{.Names}} {{.Status}}' 2>/dev/null | head -5 || true
