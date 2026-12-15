# Fokus · Android 阅读器

个人使用的 RSS 阅读器。打开首页先看标题，右滑选择订阅源，感兴趣再进详情。客户端采用 **Rust + Slint**，与网页版共用现有 Miniflux 账号。

**交接基线 · 2026-12-16**　服务端已部署，客户端设计已确认（[设置页](docs/12-Settings-Design.md)、[详情页](docs/13-Detail-Design.md)），Android 实现已起步：[app/](app/README.md) 已有可构建的首页模拟数据切片和 arm64/x86_64 调试 APK。**尚未在模拟器或真机上运行验证**，由用户接手测试；工程状态以 [开发计划](docs/10-Development-Plan.md) 为准。

公开仓库：<https://github.com/BoredDream/Fokus>。

公开仓库已脱敏：`deploy/`、文档与样稿中的服务器地址、SSH 账户、管理员用户名和反馈邮箱使用示例/占位值；真实运维信息与反馈收件邮箱保存在本地私有文件（`.local/` 目录，已忽略，不入库）。

## 接手从这里开始

1. 读 [AGENTS.md](AGENTS.md)、[产品需求](docs/01-PRD.md) 和 [技术规格](docs/03-Technical-Spec.md)，确定本次工作的边界。
2. 对照 [首页与侧栏参考图](docs/04-Design-System.md) 看已选的「右侧小图」；设置页见 [12 设置页设计](docs/12-Settings-Design.md) 与[可交互原型](design/prototype/settings.html)，详情页见 [13 详情页设计](docs/13-Detail-Design.md) 与[可交互原型](design/prototype/detail.html)。其他待定项见 [决策记录](docs/decisions/README.md)。
3. 依据用户此轮任务进入 [开发计划](docs/10-Development-Plan.md) 对应阶段，用 [验收清单](docs/11-Acceptance-Criteria.md) 记录结果。设置页与详情页设计已确认，用户已要求开始实现；工程验证（D08）与 D03–D07 的设计留白按实际推进。

## 文档索引

| 工作 | 主文档 | 配套材料 |
| --- | --- | --- |
| 明确产品范围 | [01 产品需求 PRD](docs/01-PRD.md) | [决策记录和留白](docs/decisions/README.md) |
| 构建 Android 客户端 | [app/README](app/README.md) | [首页模拟切片](app/ui/app.slint)、[构建脚本](app/scripts/build-android.ps1)、[实现记录](docs/10-Development-Plan.md) |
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
- **待定**　由接手的 Agent 在涉及该项时与用户沟通。没有指定答案的地方保持开放。

## 给下一位 Agent 的交接语

> 你在 Fokus 项目目录中接手 Android 客户端。先阅读根目录 AGENTS.md 和 README.md，按本次任务查阅 PRD、Spec、设置页/详情页设计和参考图。Rust + Slint、右侧小图、右滑订阅源、三个底栏入口，以及设置页（[12](docs/12-Settings-Design.md)、D01）与详情页（[13](docs/13-Detail-Design.md)、D02）的设计已经确定。实现已起步：`app/` 是 Android 工程，当前只有首页模拟数据切片，编译与 APK 打包已验证，运行验证由用户进行；下一步按 [开发计划](docs/10-Development-Plan.md) 补齐交互、侧栏、详情与网络。已确认部分沿用 12/13，新增或改动先和我讨论；D03–D08 的留白按待定记录处理。已有服务端保持原状。
