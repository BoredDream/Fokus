# Fokus · Android 阅读器

个人使用的 RSS 阅读器。打开首页先看标题，右滑选择订阅源，感兴趣再进详情。客户端采用 **Rust + Slint**，与网页版共用现有 Miniflux 账号。

**实现状态 · 2026-12-16**　Android 客户端已完成真实 Miniflux 接入与主要页面：首次连接、首页/单源/收藏、订阅源侧栏、六类详情、已读与收藏写回、本地缓存与离线回退、设置全部子页（账号与连接、外观、阅读偏好、通知、订阅源/分类/RSSHub、同步、离线与缓存、OPML、关于/反馈），以及系统分享、浏览器、邮件、应用内视频播放器与通知。宿主单元测试与 Android 编译已通过，arm64 release 测试包已构建；**尚未在模拟器或真机上运行验证**，由用户接手测试。运行结果、未验证项与已知缺口见 [app/README](app/README.md) 和 [11 验收清单](docs/11-Acceptance-Criteria.md)。

公开仓库：<https://github.com/BoredDream/Fokus>。

公开仓库已脱敏：`deploy/`、文档与样稿中的服务器地址、SSH 账户、管理员用户名和反馈邮箱使用示例/占位值；真实运维信息与反馈收件邮箱保存在本地私有文件（`.local/` 目录，已忽略，不入库）。本地构建可用 `FOKUS_FEEDBACK_EMAIL` 注入真实反馈邮箱，公开默认值始终为 `feedback@example.com`。

## 接手从这里开始

1. 读 [AGENTS.md](AGENTS.md)、[产品需求](docs/01-PRD.md) 和 [技术规格](docs/03-Technical-Spec.md)，确定本次工作的边界。
2. 看 [首页与侧栏参考图](docs/04-Design-System.md)、设置页 [12](docs/12-Settings-Design.md)（[原型](design/prototype/settings.html)）、详情页 [13](docs/13-Detail-Design.md)（[原型](design/prototype/detail.html)）。D03–D08 的留白见[决策记录](docs/decisions/README.md)。
3. 客户端结构、构建、已知边界见 [app/README](app/README.md)；第二轮实现记录见 [10 开发计划](docs/10-Development-Plan.md)；逐项验收状态见 [11](docs/11-Acceptance-Criteria.md)。
4. 运行验证由用户进行：安装 `dist/fokus-0.1.0-arm64-release-test.apk`，按 [11](docs/11-Acceptance-Criteria.md) 的 R / S / T 清单逐项测试。遇到启动、布局、滚动、返回键、TLS 或 intent 问题时，按用户反馈再修。

## 文档索引

| 工作 | 主文档 | 配套材料 |
| --- | --- | --- |
| 明确产品范围 | [01 产品需求 PRD](docs/01-PRD.md) | [决策记录和留白](docs/decisions/README.md) |
| 构建 Android 客户端 | [app/README](app/README.md) | [构建脚本](app/scripts/build-android.ps1)、[实现记录](docs/10-Development-Plan.md) |
| 组织客户端代码 | [02 架构](docs/02-Architecture.md) | [03 技术规格 Spec](docs/03-Technical-Spec.md) |
| 还原首页和侧栏 | [04 视觉参考](docs/04-Design-System.md) | [05 交互规格](docs/05-Interaction-Spec.md) |
| 设计设置页 | [12 设置页设计](docs/12-Settings-Design.md) | [可交互原型](design/prototype/settings.html)、[参考图](design/screens/settings/)、[D01](docs/decisions/README.md) |
| 设计详情页 | [13 详情页设计](docs/13-Detail-Design.md) | [可交互原型](design/prototype/detail.html)、[参考图](design/screens/detail/)、[D02](docs/decisions/README.md) |
| 管理本地数据 | [06 逻辑数据模型](docs/06-Database-Schema.md) | [08 同步策略](docs/08-Sync-Strategy.md) |
| 接入服务 | [07 Miniflux API](docs/07-API-Spec.md) | [已有部署与运维](deploy/README.md) |
| 解析多种来源 | [09 内容与渲染](docs/09-Content-Rendering.md) | [待定的详情体验](docs/decisions/README.md) |
| 分步实施和验证 | [10 开发计划](docs/10-Development-Plan.md) | [11 验收清单](docs/11-Acceptance-Criteria.md) |

## 如何判断一条要求是否已定

- **已确认**　用户选定的方向，以 PRD 的 R01–R09、[12 设置页设计](docs/12-Settings-Design.md) 和 [13 详情页设计](docs/13-Detail-Design.md) 为准。
- **部署事实**　来自现有配置及前次部署验证，变更时回查 `deploy/`。
- **设计参考或工程建议**　帮助还原视觉或验证技术可行性，允许根据真机结果调整。
- **实现侧默认（待确认）**　D03–D07 中用户尚未定稿的部分，本轮为交付可运行客户端先采用了保守默认（见 [决策记录](docs/decisions/README.md) 与 [app/README](app/README.md) 的「已知边界」）；真机反馈或用户确认后再调整，不视为已定规则。
- **待定**　由接手的 Agent 在涉及该项时与用户沟通。

## 给下一位 Agent 的交接语

> 你在 Fokus 项目目录中接手 Android 客户端。先阅读根目录 AGENTS.md 和 README.md，按本次任务查阅 PRD、Spec、设置页/详情页设计和参考图。Rust + Slint、右侧小图、右滑订阅源、三个底栏入口，以及设置页（[12](docs/12-Settings-Design.md)、D01）与详情页（[13](docs/13-Detail-Design.md)、D02）的设计已经确定。客户端已实现真实 Miniflux 接入、全部主要页面与设置子页，宿主测试与 Android 编译通过，**运行验证尚未进行**，由用户测试；不要将编译成功写成运行通过。先处理用户真机反馈，再按 [决策记录](docs/decisions/README.md) 与 D03–D08 的留白继续；服务端保持原状。真实凭据与反馈邮箱只在 `.local/private-handover.md`，不要入库。
