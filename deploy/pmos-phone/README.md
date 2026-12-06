# 手机节点（K40S / Nura edge）

`glass-host` 现在是 aarch64 **静态 musl** 二进制，运行时零依赖；容器只在早期迁移
worker 时代有意义（pmOS 是 musl，而 patchright/playwright 只发 manylinux/glibc wheel，
所以当时必须套 Debian 容器）。

切到原生 systemd 服务后，容器只剩一个用途——从 Debian 装 chromium；而宿主机
（Alpine 系）自带 `chromium`、`chromium-headless-shell`、`font-noto-cjk`，
`/dev/shm` 也有 2.7G tmpfs（容器里反而只给了 1G）。

## 切换（需要 root，一次性）

```sh
apk add chromium font-noto-cjk

# 留一条回滚路：原 docker 单元的副本，systemd 不会加载 *.service.docker
cp /etc/systemd/system/glass-host.service /etc/systemd/system/glass-host.service.docker

install -m 0644 /opt/glass/deploy/pmos-phone/glass-host.native.service \
    /etc/systemd/system/glass-host.service
systemctl daemon-reload
systemctl restart glass-host

journalctl -u glass-host -n 30 --no-pager
```

服务起来后，master 上应看到 `phone-munch-w0` 重新 online，`machine_id` 仍是
`d03f5d38b0be5fa4`（由 `GLASS_MACHINE_ID=phone-munch` 固定，别丢这个环境变量，
否则机器身份会变、总览会把它当成另一台机器）。

顺带确认一次需要浏览器的抓取路径，这是从 Debian chromium 换到
Alpine chromium 唯一真正要复测的点。

## 回滚

```sh
cp /etc/systemd/system/glass-host.service.docker /etc/systemd/system/glass-host.service
systemctl daemon-reload && systemctl restart glass-host
```

## 为什么不再用容器

- 二进制静态链接，没有 glibc/musl 冲突可绕。
- 发布从「重建镜像 / 换二进制 + `kill -TERM 1` 让 compose 重启」变成
  `scp` + `systemctl restart`。
- 手机少一个 docker daemon 和一层 overlayfs，内存与启动都省。
- `deploy/pmos-phone/glass-host.openrc` 是同一套思路的 OpenRC 版本，本机跑
  systemd，用不到它。
