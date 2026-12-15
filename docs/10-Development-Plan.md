# 10 · 接手与开发计划

[文档索引](../README.md) · [技术规格](03-Technical-Spec.md) · [验收清单](11-Acceptance-Criteria.md)

## 当前交接点

已完成产品方向、技术边界、**设置页设计首轮确认**（2026-12-15，D01）与**详情页设计确认**（D02）。设置页见 [12 设置页设计](12-Settings-Design.md)与 [settings.html](../design/prototype/settings.html)；详情页见 [13 详情页设计](13-Detail-Design.md)与 [detail.html](../design/prototype/detail.html)。

实现已起步（2026-12-16）：Android 工程位于 [app/](../app/README.md)，当前是**首页模拟数据切片**（顶栏、右侧小图列表、已读样式、底栏；无网络请求）。已用 Rust 1.98.1 + Slint 1.19.1 + cargo-apk2 1.6.0 构建 arm64 与 x86_64 debug APK，清单/资源/签名检查通过；**尚未在模拟器或真机上启动验证**，由用户接手运行测试。详细记录见下节。

用户已明确：本轮只负责编译打包，模拟器/真机运行测试由用户进行。实现期间继续与用户确认尚未决定的设计：D03 收藏页组织/排序/取消行为、D04 侧栏搜索与来源分组、D05 内容识别与缩略图、D06 首次连接、D07 离线与写入失败、D08 平台验证。设置页/详情页中与这些专题相交的部分已记录在 [12](12-Settings-Design.md)、[13](13-Detail-Design.md) 和[待定项](decisions/README.md)；不要把这些设计条目当作已实现的工程结果，也不要从样稿反推未确认的行为。

## 首次实现记录（2026-12-16）

- **工程**：`app/`（Rust cdylib 库 + `android_main`，Slint 编译 `.slint`）；`src/lib.rs` 装配窗口，`src/mock.rs` 为 7 条模拟首页数据，`ui/app.slint` 为首页/列表行/图标/底栏，`ui/fonts/` 打包 Noto Sans SC，`ui/assets/` 为演示来源图标与两张缩略图。
- **工具链**：Rust/cargo 1.98.1（默认 `x86_64-pc-windows-gnu`）；Slint/slint-build `=1.19.1`；cargo-apk2 1.6.0；Android SDK `C:\Users\admin\AppData\Local\Android\Sdk`（platform `android-35`、build-tools 35.0.0/36.0.0）；NDK **r30**（`C:\Android\ndk\android-ndk-r30`，30.0.16248370）；JDK 17。**NDK r27c 不够**：Slint 1.19.1 的预编译 Skia 需 r30+，r27c 可编译但启动会缺 `__ndk1` 符号；因此安装了 r30。
- **环境注意**：本机 `ANDROID_HOME` 原为 `C:\Android`（只有 NDK，不是 SDK 根）；[构建脚本](../app/scripts/build-android.ps1) 会自动挑选含 `platforms/android-35` 的 SDK，并选择 r30+ NDK。`x86_64-linux-android` target 已补装。
- **构建命令**：`pwsh app/scripts/build-android.ps1 -Abi arm64`（或 `-Abi x86_64`）；产物 `app/target/{debug,release}/apk/fokus.apk`，另复制到本地 `dist/`（已忽略，不入库）。
- **已验证**：`cargo apk2 build` 成功；`aapt2 dump badging/xmltree` 核对包名 `com.fokus.reader`、应用名 Fokus、`minSdk 26`、`targetSdk 35`、`android.app.NativeActivity`、图标资源与原生库；x86_64 与 arm64 debug APK 均已生成（约 250 MB，含符号与三份字体）；另生成 arm64 release 测试包（约 30 MB，`[profile.release] strip = "symbols"`，用本机 `~/.android/debug.keystore` 临时签名，`apksigner verify` 通过；仅本地测试，不是正式发布签名）。产物副本在本地 `dist/`（已忽略）。
- **未验证**：APK 安装、启动、中文显示、布局、滚动、返回键、深色/安全区、真机兼容；Miniflux 接入；菜单/搜索/底栏切换/侧栏/详情/已读/收藏/设置。模拟器 API 35 x86_64 系统镜像与 AVD `fokus_api35` 已在本机准备，但应用未启动验证（用户接手）。
- **待决定**：Slint 许可路线（GPL-3.0-only / Royalty-free / Software license，发布前必须确定）；release 正式签名；最低 Android 版本真机范围；网络/持久化/播放器实现。

## 后续实施建议

用户安排开发后，可按以下顺序推进。每步都能单独验证，未定项只影响直接依赖它的工作。

| 阶段 | 工作 | 可交付、可复核的结果 |
| --- | --- | --- |
| 1 · Android 可行性 | 验证 Rust + Slint 构建、安装、中文渲染、滚动和系统返回 | 构建已验证（arm64/x86_64 APK，2026-12-16）；安装/运行/中文/滚动/返回待用户实机验证；补 D08 |
| 2 · 首页与侧栏 | 使用模拟数据还原右侧小图版、纯文字行、已读行和选源流程 | 首页模拟切片已实现（构建通过，未运行验证）；侧栏尚未开始；与[参考图](04-Design-System.md)对照待运行后记录 |
| 3 · 只读接入 | 分离凭据和连接状态，通过 Miniflux 读取账号、来源和文章 | 脱敏联调结果，覆盖混合列表、单源列表、空数据与 401。首次配置依赖 D06 |
| 4 · 详情和已读 | 按 [13 详情页设计](13-Detail-Design.md)与[内容样本](09-Content-Rendering.md)实现并验证 D02、D05：长文/短动态/图集/视频/外链摘要、失败与已读边界、分享和原文 | 展示多种来源，在测试数据上验证 R06；失败/无正文不误标已读；返回后文章仍在 |
| 5 · 收藏与同步 | 按 D03 接入收藏，按 D07 验证写入失败、重试与跨端更新 | 测试账号下网页和手机结果一致，已读和收藏互不覆盖 |
| 6 · 设置与整体验收 | 按 D01 与 [12 设置页设计](12-Settings-Design.md) 落地账号、外观、阅读偏好、通知、订阅源管理、同步/离线、OPML 与关于；复核导航、字体、深色和异常状态 | 设置逐项验收（见 [11 验收清单](11-Acceptance-Criteria.md)），列明仍未确认或未验证的部分 |

## 交付记录

优先使用本地模拟数据测试异常和乱序响应。真实联调区分只读请求与会改变用户数据的操作。测试已读和收藏时使用专用测试数据。每次交接注明涉及的 R / D 编号、文件、可复现步骤、实际结果和剩余问题。记录真实可用的构建命令；客户端工程已建立于 `app/`，构建与依赖见 [app/README](../app/README.md)。构建成功、安装成功、运行验证需分开记录，不要互相替代。
