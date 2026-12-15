# Fokus · Android 阅读器

个人使用的 RSS 阅读器。打开首页先看标题，右滑选择订阅源，感兴趣再进详情。客户端采用 **Rust + Slint**，与网页版共用现有 Miniflux 账号。

**交接基线 · 2026-12-15**　服务端已部署，客户端处在设计阶段，当前目录还没有 Android 工程、构建命令或 APK。本文档记录的是要做的产品和已验证的服务端条件；设置页设计已确认（[12 设置页设计](docs/12-Settings-Design.md)）。

公开仓库：<https://github.com/BoredDream/Fokus>。

公开仓库已脱敏：`deploy/`、文档与样稿中的服务器地址、SSH 账户、管理员用户名和反馈邮箱使用示例/占位值；真实运维信息与反馈收件邮箱保存在本地私有文件（`.local/` 目录，已忽略，不入库）。

## 接手从这里开始

1. 读 [AGENTS.md](AGENTS.md)、[产品需求](docs/01-PRD.md) 和 [技术规格](docs/03-Technical-Spec.md)，确定本次工作的边界。
2. 对照 [首页与侧栏参考图](docs/04-Design-System.md) 看已选的「右侧小图」；设置页见 [12 设置页设计](docs/12-Settings-Design.md) 与[可交互原型](design/prototype/settings.html)。详情与其他待定项见 [决策记录](docs/decisions/README.md)。
3. 依据用户此轮任务进入 [开发计划](docs/10-Development-Plan.md) 对应阶段，用 [验收清单](docs/11-Acceptance-Criteria.md) 记录结果。产品设计交接本身不启动开发；设置页设计已完成首轮确认，详情页（D02）是下一项优先讨论的设计。

## 文档索引

| 工作 | 主文档 | 配套材料 |
| --- | --- | --- |
| 明确产品范围 | [01 产品需求 PRD](docs/01-PRD.md) | [决策记录和留白](docs/decisions/README.md) |
| 组织客户端代码 | [02 架构](docs/02-Architecture.md) | [03 技术规格 Spec](docs/03-Technical-Spec.md) |
| 还原首页和侧栏 | [04 视觉参考](docs/04-Design-System.md) | [05 交互规格](docs/05-Interaction-Spec.md) |
| 设计设置页 | [12 设置页设计](docs/12-Settings-Design.md) | [可交互原型](design/prototype/settings.html)、[参考图](design/screens/settings/)、[D01](docs/decisions/README.md) |
| 管理本地数据 | [06 逻辑数据模型](docs/06-Database-Schema.md) | [08 同步策略](docs/08-Sync-Strategy.md) |
| 接入服务 | [07 Miniflux API](docs/07-API-Spec.md) | [已有部署与运维](deploy/README.md) |
| 解析多种来源 | [09 内容与渲染](docs/09-Content-Rendering.md) | [待定的详情体验](docs/decisions/README.md) |
| 分步实施和验证 | [10 开发计划](docs/10-Development-Plan.md) | [11 验收清单](docs/11-Acceptance-Criteria.md) |

## 如何判断一条要求是否已定

- **已确认**　用户选定的方向，以 PRD 的 R01–R09 和 [12 设置页设计](docs/12-Settings-Design.md) 为准。
- **部署事实**　来自现有配置及前次部署验证，变更时回查 `deploy/`。
- **设计参考或工程建议**　帮助还原视觉或验证技术可行性，允许根据真机结果调整。
- **待定**　由接手的 Agent 在涉及该项时与用户沟通。没有指定答案的地方保持开放。

## 给下一位 Agent 的交接语

> 你在 Fokus 项目目录中接手 Android 客户端。先阅读根目录 AGENTS.md 和 README.md，按本次任务查阅 PRD、Spec、设置页设计和参考图。Rust + Slint、右侧小图、右滑订阅源、三个底栏入口以及设置页设计（[12](docs/12-Settings-Design.md)、D01）已经确定。详情页要兼顾多种内容，是下一项优先讨论的设计；设置页已确认部分沿用 12，新增或改动先和我讨论。只讨论尚未决定的部分。已有服务端保持原状。
