# 07 · Miniflux 接入规格

[文档索引](../README.md) · [部署说明](../deploy/README.md) · [同步策略](08-Sync-Strategy.md)

## 当前部署

交接基线来自 [Compose 配置](../deploy/compose.yaml)、[Nginx 入口](../deploy/https/fokus-api.conf)与已有部署记录。本轮整理文档未连接线上账号或复测服务可用性。

> 公开版已脱敏：服务地址使用 RFC 5737 示例地址 `203.0.113.10`，部署目录与 SSH 账户使用示例值；真实地址、SSH 账户与管理员用户名保存在本地私有配置中，不进入公开仓库。脱敏不改变线上配置，真实值见项目本地的 `.local/private-handover.md`。

| 项目 | 约定 |
| --- | --- |
| 服务地址 | [https://203.0.113.10:8443](https://203.0.113.10:8443/) |
| 服务组成 | Miniflux 2.3.6、PostgreSQL 18.7、RSSHub |
| 网页 | 浏览器访问根路径，使用账号密码和会话 Cookie |
| Android | 基地址加下表完整路径，`/v1/` 只拼接一次。每次使用 `X-Auth-Token` 请求头 |
| 订阅源 | 原生 RSS、Atom 和 RSSHub 地址由 Miniflux 抓取。`http://rsshub:1200/` 是服务器容器内部地址 |

现有代理会移除 API 请求中的 Cookie 和 Authorization 头。网页会话不会为 Android API 授权。公网未开放 `/v1/api-keys` 和健康检查路径。连通性验证使用 `GET /v1/me`。此前部署记录中，有效令牌访问此接口与订阅源列表均返回 200。

## 客户端所需接口

以下路径依据 [Miniflux API 文档](https://miniflux.app/docs/api.html) 和 [2.3.6 路由定义](https://github.com/miniflux/v2/blob/2.3.6/internal/api/api.go)。示例中的 ID 和分页大小仅供演示。

| 用途 | 请求 | 读取或提交内容 |
| --- | --- | --- |
| 确认连接 | `GET /v1/me` | 当前账号对象，以 `id` 建立账号范围 |
| 获取订阅源 | `GET /v1/feeds` | 订阅源数组。侧栏与设置页使用 ID、名称与分类；**响应含源站认证字段，见下方注意** |
| 读取分类，按需 | `GET /v1/categories` | 分类数组；`?counts=true` 时附带 `feed_count`、`total_unread` |
| 首页混合列表 | `GET /v1/entries?limit=30&offset=0` | 读取 `total`、`entries`。默认不加 `status=unread` |
| 单源列表 | `GET /v1/feeds/7/entries?limit=30&offset=0` | 仅源 7 的条目，结果结构同上 |
| 收藏列表 | `GET /v1/entries?starred=true&limit=30&offset=0` | 收藏范围同时容纳已读和未读条目 |
| 读取单条 | `GET /v1/entries/42` | 单条对象。列表已有可用正文时可直接复用 |
| 更新状态 | `PUT /v1/entries` | 以 JSON 提交条目 ID 和相应目标字段。成功后按无响应体处理 |

### 写入示例

下面是三次独立请求的请求体，使用 `Content-Type: application/json`。示例只涉及虚构条目 42。

详情内容成功展示后设为已读；正文加载失败或无正文时不提交，保持原状态（见 [13 详情页设计](13-Detail-Design.md)）。

```json
{"entry_ids":[42],"status":"read"}
```

设为收藏。

```json
{"entry_ids":[42],"starred":true}
```

取消收藏。

```json
{"entry_ids":[42],"starred":false}
```

[2.3.6 更新字段](https://github.com/miniflux/v2/blob/2.3.6/internal/model/entry.go)与[对应版本官方客户端](https://pkg.go.dev/miniflux.app/v2@v2.3.6/client)支持显式提交收藏目标值。序列化时保留 `false`，未操作的字段省略。重试时避免反转式收藏操作。`/save` 是发送到外部服务的动作，不能用作本应用的收藏。

## 设置页涉及的接口（2.3.6 源码核实）

以下能力用于 [12 设置页设计](12-Settings-Design.md)中的账号、订阅源、同步与数据功能。本轮按 Miniflux 2.3.6 的源码核对，未对部署实例执行订阅写入、删除或 OPML 导入实测；实现前在专用测试账号验证。入口源码、字段与校验见：[api.go](https://github.com/miniflux/v2/blob/2.3.6/internal/api/api.go)、[feed_handlers.go](https://github.com/miniflux/v2/blob/2.3.6/internal/api/feed_handlers.go)、[category_handlers.go](https://github.com/miniflux/v2/blob/2.3.6/internal/api/category_handlers.go)、[opml_handlers.go](https://github.com/miniflux/v2/blob/2.3.6/internal/api/opml_handlers.go)、[feed.go](https://github.com/miniflux/v2/blob/2.3.6/internal/model/feed.go)、[user.go](https://github.com/miniflux/v2/blob/2.3.6/internal/model/user.go)。

| 用途 | 请求 | 行为与限制 |
| --- | --- | --- |
| 订阅源未读数 | `GET /v1/feeds/counters` | 返回 `reads` / `unreads` 两个映射（键为 feed ID）。`GET /v1/feeds` 本身没有未读计数 |
| 添加订阅源 | `POST /v1/feeds`，JSON：`{"feed_url":"https://…","category_id":1}` | `feed_url` 必填且为绝对 `http(s)` 地址；`category_id` 省略或 0 时使用用户按标题排序的第一个分类；不接收 `title`、`site_url`、`fetch_interval`。**在请求内同步抓取**，成功返回 201 `{"feed_id":N}`；校验失败/重复返回 400，抓取或解析失败、重定向后重复返回 500 |
| 修改订阅源 | `PUT /v1/feeds/{feedID}`，JSON 局部字段：`{"title":"…","category_id":2}` | 可改 `title`、`category_id` 等；名称/地址传空返回 400，分类必须存在；成功返回 201 和完整 Feed。**不会触发抓取** |
| 删除订阅源 | `DELETE /v1/feeds/{feedID}` | 成功 204；不存在/不属于当前账号 404；**级联删除该源的条目与附件，包括已收藏文章** |
| 刷新单个订阅源 | `PUT /v1/feeds/{feedID}/refresh` | 同步执行 Miniflux 抓取，成功 204，抓取/解析失败 500；可带 `?force=true` 绕过缓存。手机端需要等待态与失败提示 |
| 刷新全部订阅源（不由手机强制调用） | `PUT /v1/feeds/refresh` | 异步入队 204；只处理未禁用、`next_check_at` 已到期且错误次数未超限的源，**不保证立即刷新全部**。设置页据此不提供「刷新全部」 |
| 分类 | `GET /v1/categories?counts=true`；`POST /v1/categories`；`PUT /v1/categories/{categoryID}`；`DELETE /v1/categories/{categoryID}` | 标题必填且不区分大小写唯一；创建/修改成功 201 返回 Category。**删除会级联删除该分类下的源与条目**，因此客户端只允许删除空分类并至少保留一个分类 |
| 导出 OPML | `GET /v1/export` | 返回 200 与原始 OPML 2.0 XML（`text/xml; charset=utf-8`），无附件头；包含全部源（含禁用）与分类，不包含条目、已读、收藏、账号设置或源站认证信息 |
| 导入 OPML | `POST /v1/import` | 请求体**直接是 OPML XML**，不是 multipart。成功 201 `{"message":"Feeds imported successfully"}`；已存在 `feed_url` 跳过，分类按标题复用或自动创建，**请求内不抓取**；非法 XML/配置错误通常 500，无分类 400；**非事务**，中途失败时已创建的部分保留 |
| 读取当前账号 | `GET /v1/me` | 返回 `id`、`username`、`is_admin`、`theme`、`language` 等；**没有头像、昵称或邮箱**。设置页只把 `id`、`username` 用于账号卡片与作用域 |

**注意**

- `GET /v1/feeds` 与单源响应包含源站认证字段 `cookie`、`username`、`password`（通常为空）。客户端不得把它们展示、写入日志、缓存或导出。
- Miniflux 的用户设置是可读写的固定字段（`PUT /v1/users/{userID}`），但没有通用键值存储；Fokus 的设置只保存在本机，**不调用该接口写入网页版偏好**。
- 2.3.6 没有 `fetch_interval` 或按源抓取间隔 API；`next_check_at` 只读。全局抓取节奏由服务端调度与源站缓存头决定。
- 2.3.6 的 API 源码未使用 409；重复源/分类在预检阶段返回 400，并发唯一约束竞争可能返回 500。429 可能来自反向代理限流，客户应放慢重试。错误体统一为 `{"error_message":"…"}`，以状态码为准。
- 应用层请求体上限默认 15 MiB；添加/单源刷新是同步抓取，默认抓取超时 20 秒、远端响应上限 15 MiB。OPML 导入受同一请求体上限影响。
- 更换令牌先以新令牌请求 `GET /v1/me`；令牌不进入 URL、日志、截图或导出。部署未开放 `/v1/api-keys` 与健康检查路径；令牌由用户在网页版或部署侧配置。
- 上述路径是否全部被当前 Nginx 入口放行、反向代理是否另有限流或请求体限制，尚未在线验证；沿用既有 `/v1/` 白名单与 25 r/s 限制，见 [Nginx 配置](../deploy/https/fokus-api.conf)。

## 凭据和故障边界

- 连接时校验证书与主机身份。只把令牌发往配置好的 HTTPS 服务地址和 API 路径。限制自动重定向，外部原文、媒体和图标下载使用独立无凭据通道。
- 令牌由用户在设备端配置。禁止进入 URL、日志、示例、截图、代码或安装包。录入与更换体验见 [D06](decisions/README.md)。
- 401 表示缺少或无效凭据，停止重复请求。404 先区分条目不存在、路径拼接错误和入口限制。429 需放慢请求。超时或 5xx 按[同步策略](08-Sync-Strategy.md)处理。
- 证书校验失败应终止请求。联调记录仅保留脱敏的请求类型、状态码与错误类别。
- 设置写入（订阅/分类/OPML）只能使用专用或测试账号验证；删除订阅、删除分类会级联删除条目，不要在个人真实订阅上做破坏性测试。
