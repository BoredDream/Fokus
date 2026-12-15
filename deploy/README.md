# Fokus 阅读服务

> 本目录是**脱敏后的部署说明**。`203.0.113.10` 是 RFC 5737 文档地址，`deploy` 是示例 SSH 账户，`/srv/fokus` 是示例部署目录，`admin` 是示例管理员用户名；真实值不随公开仓库提供。部署结构、镜像与命令仅用于说明，不要按本目录中的示例地址操作真实服务器。

服务位于服务器的 `/srv/fokus`。Miniflux 2.3.6 管理订阅和阅读状态，PostgreSQL 18.7 将数据保存在 `fokus_miniflux-data` 卷中，RSSHub 负责生成订阅源。Compose 固定了三个 Linux amd64 镜像的摘要。容器异常退出后会自动重启。

## 登录 Miniflux

在 Chrome 中直接打开 [Miniflux](https://203.0.113.10:8443/)，使用用户名 `admin` 和账号密码登录。网页访问不需要 SSH 隧道。

首次登录时，可在自己的 PowerShell 终端查看初始密码。

```powershell
ssh deploy@203.0.113.10 "sudo cat /srv/fokus/secrets/admin_password"
```

建议首次登录后在设置中修改密码。初始密码文件不会随之更新。登录表单按来源 IP 限流，网页会话使用 HTTPS Cookie。

## 添加订阅

在 Miniflux 的添加订阅页面里填写订阅地址。以下地址由服务器在 Compose 网络内访问。

| 来源 | 订阅地址 |
| --- | --- |
| 少数派 | `http://rsshub:1200/sspai/index` |
| IT之家 | `http://rsshub:1200/ithome/it` |
| 36 氪快讯 | `http://rsshub:1200/36kr/newsflashes` |

原生 RSS 或 Atom 链接可直接添加。Miniflux 允许抓取内网地址以连接 RSSHub，仅供可信用户使用。Miniflux 和 RSSHub 的容器端口仅绑定服务器回环地址。数据库仅连接独立的 Docker 内部网络。

## Android 客户端连接

公网服务地址为 `https://203.0.113.10:8443`，API 路径以 `/v1/` 开头。客户端每次请求都应使用 `X-Auth-Token` 请求头。使用系统证书校验，避免将令牌放入 URL、日志、源码或 APK。仅在连接这个 HTTPS 地址时发送令牌。

私下在自己的终端查看专用令牌。它对应 Miniflux 中的 `Fokus Android`，可以登录网页后在设置中撤销。撤销后需重新配置客户端，服务器上的初始令牌文件不会自动更新。

```powershell
ssh deploy@203.0.113.10 "sudo cat /srv/fokus/secrets/android_api_token"
```

网页与安卓客户端使用同一个账号，认证方式独立。有效令牌请求 `GET /v1/me` 和 `GET /v1/feeds` 可得到 HTTP 200。即使浏览器已登录，未提供令牌或令牌无效时，这两个接口仍返回 401。公网不开放 `/v1/api-keys` 管理接口。

## HTTPS 维护

服务器 `/srv/fokus/https` 下的配置由宿主机 Nginx 和 systemd 使用。默认 HTTP 站点包含 `acme-location.conf`，`/etc/nginx/sites-enabled/fokus-api.conf` 链接到此目录的同名文件。现有 443 站点独立运行。保留 80 端口的 ACME 验证路径和 8443 端口的 HTTPS 入站规则。

证书和密钥由独立的 Certbot 容器管理，数据位于 `/var/lib/fokus-acme`。定时器每 8 小时检查续期，证书发生变化时会校验 Nginx 配置并平滑重载。下面的命令可在服务器检查定时器、最近执行记录和模拟续期结果。

```sh
systemctl list-timers fokus-cert.timer
sudo journalctl -u fokus-cert.service -n 20 --no-pager
sudo /srv/fokus/https/certbot.sh renew --cert-name fokus-ip --dry-run --no-random-sleep-on-renew
```

## 查看运行状态

在服务器上执行以下命令。

```sh
cd /srv/fokus
sudo docker compose ps
curl -fsS http://127.0.0.1:8080/healthcheck
curl -fsS http://127.0.0.1:1200/healthz
sudo docker compose logs --tail=50 miniflux db rsshub
```

## 备份数据库

在服务器上按需执行。备份包含订阅内容和账户数据，请妥善保存。

```sh
cd /srv/fokus
umask 077
backup="$HOME/miniflux-$(date +%Y%m%d-%H%M%S).dump"
sudo docker compose exec -T db pg_dump -U postgres -Fc miniflux > "$backup" &&
  sudo docker compose exec -T db pg_restore -l < "$backup" > /dev/null
```

## 部署文件

`first-run.sh` 仅供空白环境初始化数据库和管理员，`init-db.sh` 由 PostgreSQL 首次建库时调用。当前服务器已完成初始化。日常启动使用 `cd /srv/fokus && sudo docker compose up -d --wait`。保留服务器上的 `secrets/` 目录和数据库卷，避免使用会删除数据卷的 `docker compose down -v`。
