# 02 · 客户端架构

[文档索引](../README.md) · [技术规格](03-Technical-Spec.md) · [服务端部署](../deploy/README.md)

## 已确定的系统边界

```text
Android
  Slint UI  ↔  Rust
                │
                │  HTTPS · /v1/ · X-Auth-Token
                ▼
Server
  Nginx :8443  →  Miniflux  ↔  PostgreSQL
                    ├── RSSHub
                    └── RSS / Atom
```

RSSHub 把部分平台内容转成订阅源。Miniflux 统一抓取订阅源，经 PostgreSQL 保存数据，向手机提供条目、已读和收藏接口。网页版与手机操作同一份数据。手机只对接 Miniflux，阅读原文或加载外部媒体走独立的无凭据请求。

现有 Miniflux 承担 Go 服务端角色。Fokus 无需新增后端或在手机运行 Go 进程。客户端只以 Android 为交付平台。

## Rust 与 Slint 的分工建议

| 边界 | 负责的工作 | 对外提供 |
| --- | --- | --- |
| Slint 界面 | 顶部栏、列表行、侧栏、底栏与页面呈现 | 传回点击、滑动、返回等事件，事件携带稳定标识 |
| Rust 应用状态 | 当前页、选中的源、详情上下文、加载与写入状态 | 当前页面需要的行数据和可执行动作 |
| Rust 内容处理 | 解析来源字段，提取标题、署名、时间和可用媒体 | [列表与详情使用的内容](09-Content-Rendering.md) |
| Rust 数据访问 | Miniflux 请求、响应映射、身份隔离和同步 | 按条目标识共享的状态及按查询区分的列表 |
| Android 适配 | 对接生命周期、凭据保护、系统分享与外部链接等平台能力 | 只暴露实际用到的系统操作 |

这些边界可以先放在同一个 Rust 工程内。是否拆成多个 crate、引入持久存储或 JNI 桥接，由验证结果决定。避免让 UI 组件持有令牌、执行网络请求或自行解析 HTML。

## 一次操作怎样流转

用户从首页打开条目。Slint 将条目标识交给 Rust，Rust 记录来源列表和位置并组装可阅读内容；内容成功展示后才发出已读意图；正文加载失败或无正文时保持原状态。应用更新该条目的共享状态并调用 Miniflux。即使用户立即返回，响应仍归属于同一个条目。首页、单源页和收藏页读取同一状态。分享通过 Android 系统分享面板发送标题与原文链接；详情阅读体验见 [13 详情页设计](13-Detail-Design.md)。

## 设置与本地状态

外观、阅读偏好、通知、同步与缓存策略以及阅读位置保存在本机，不写入 Miniflux 的用户设置；网页与手机只共享已读和收藏。账号令牌独立于普通偏好保管，只发往配置好的 HTTPS 服务地址，更换前先通过 `GET /v1/me` 验证。

订阅源管理、单源刷新、分类和 OPML 由 Miniflux API 完成，手机不直接抓取源站；RSSHub 预设按当前部署的内部地址映射，见 [12 设置](12-Settings-Design.md)。反馈通过系统邮件应用发往已确认的收件地址，不接入 Fokus 后端。

这些偏好要作用于 Slint 的所有页面（包括深色主题与字号）；Android 后台同步、通知权限和系统邮件入口属于平台适配，验证归 D07、D08。

## Android 工程验证入口

[Slint Android 指南](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/)与 [Rust Android 入口文档](https://docs.slint.dev/latest/docs/rust/slint/android/)描述了基于 `NativeActivity` 或其子类、Rust `cdylib` 和 `android_main` 的接入方式。后续按实际选用的 Slint 版本验证。记录中文字体、滚动、返回手势、前后台恢复和真机渲染结果，再收敛 [D08](decisions/README.md)。
