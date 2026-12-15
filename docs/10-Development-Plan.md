# 10 · 接手与开发计划

[文档索引](../README.md) · [技术规格](03-Technical-Spec.md) · [验收清单](11-Acceptance-Criteria.md)

## 当前交接点

已完成产品方向、技术边界、**设置页设计首轮确认**（2026-12-15，D01）与**详情页设计确认**（D02）。设置页见 [12 设置页设计](12-Settings-Design.md)与 [settings.html](../design/prototype/settings.html)；详情页见 [13 详情页设计](13-Detail-Design.md)与 [detail.html](../design/prototype/detail.html)。

实现已完成第二轮（2026-12-16）：Android 工程位于 [app/](../app/README.md)，已接入真实 Miniflux 与全部主要页面（首次连接、首页/单源/收藏、侧栏、六类详情、已读/收藏写回、缓存/离线、通知、设置全部子页、RSSHub/分类/OPML、分享/浏览器/邮件/应用内播放器）。宿主单元测试与 Android 目标编译通过，arm64 release 测试包构建成功；**尚未在模拟器或真机上运行验证**，由用户接手运行测试。详细记录见下节与 [app/README](../app/README.md)。

用户已明确：本轮只负责编译打包，模拟器/真机运行测试由用户进行。实现期间继续与用户确认尚未决定的设计：D03 收藏页组织/排序/取消行为、D04 侧栏搜索与来源分组、D05 内容识别与缩略图、D06 首次连接、D07 离线与写入失败、D08 平台验证。设置页/详情页中与这些专题相交的部分已记录在 [12](12-Settings-Design.md)、[13](13-Detail-Design.md) 和[待定项](decisions/README.md)；不要把这些设计条目当作已实现的工程结果，也不要从样稿反推未确认的行为。

## 首次实现记录（2026-12-16）

- **工程**：`app/`（Rust cdylib 库 + `android_main`，Slint 编译 `.slint`）；`src/lib.rs` 装配窗口，`src/mock.rs` 为 7 条模拟首页数据，`ui/app.slint` 为首页/列表行/图标/底栏，`ui/fonts/` 打包 Noto Sans SC，`ui/assets/` 为演示来源图标与两张缩略图。
- **工具链**：Rust/cargo 1.98.1（默认 `x86_64-pc-windows-gnu`）；Slint/slint-build `=1.19.1`；cargo-apk2 1.6.0；Android SDK `C:\Users\admin\AppData\Local\Android\Sdk`（platform `android-35`、build-tools 35.0.0/36.0.0）；NDK **r30**（`C:\Android\ndk\android-ndk-r30`，30.0.16248370）；JDK 17。**NDK r27c 不够**：Slint 1.19.1 的预编译 Skia 需 r30+，r27c 可编译但启动会缺 `__ndk1` 符号；因此安装了 r30。
- **环境注意**：本机 `ANDROID_HOME` 原为 `C:\Android`（只有 NDK，不是 SDK 根）；[构建脚本](../app/scripts/build-android.ps1) 会自动挑选含 `platforms/android-35` 的 SDK，并选择 r30+ NDK。`x86_64-linux-android` target 已补装。
- **构建命令**：`pwsh app/scripts/build-android.ps1 -Abi arm64`（或 `-Abi x86_64`）；产物 `app/target/{debug,release}/apk/fokus.apk`，另复制到本地 `dist/`（已忽略，不入库）。
- **已验证**：`cargo apk2 build` 成功；`aapt2 dump badging/xmltree` 核对包名 `com.fokus.reader`、应用名 Fokus、`minSdk 26`、`targetSdk 35`、`android.app.NativeActivity`、图标资源与原生库；x86_64 与 arm64 debug APK 均已生成（约 250 MB，含符号与三份字体）；另生成 arm64 release 测试包（约 30 MB，`[profile.release] strip = "symbols"`，用本机 `~/.android/debug.keystore` 临时签名，`apksigner verify` 通过；仅本地测试，不是正式发布签名）。产物副本在本地 `dist/`（已忽略）。
- **未验证**：APK 安装、启动、中文显示、布局、滚动、返回键、深色/安全区、真机兼容；Miniflux 接入；菜单/搜索/底栏切换/侧栏/详情/已读/收藏/设置。模拟器 API 35 x86_64 系统镜像与 AVD `fokus_api35` 已在本机准备，但应用未启动验证（用户接手）。
- **待决定**：Slint 许可路线（GPL-3.0-only / Royalty-free / Software license，发布前必须确定）；release 正式签名；最低 Android 版本真机范围；网络/持久化/播放器实现。

## 第二轮实现记录（完整功能，2026-12-16）

用户明确要求“把 Android 客户端全部实现”，不再把 mock 首页或切片当作交付。本轮按 D01、D02 与 [12](12-Settings-Design.md)、[13](13-Detail-Design.md) 补齐真实功能；D03–D07 未定部分采用保守的**实现侧默认**（见下与 [app/README](../app/README.md)），不视为已确认规则。

- **工程结构**：`app/src/lib.rs` 装配 8 个模块；`model.rs` 安全 DTO；`miniflux.rs` 完整客户端（37 个宿主测试）；`content.rs` HTML 解析与六类分类（48 个测试）；`settings.rs` + `storage.rs`（账号隔离、原子写、缓存与位置）；`images.rs` 图片/图标缓存与占位图（24 个测试）；`platform.rs` JNI 桥接（数据目录、Intent、剪贴板、WiFi、通知、系统深浅色、设备型号、播放器启动）；`app_ui.rs` controller（Slint 回调、后台线程、同步/通知/详情/设置/搜索）；`java/com/fokus/reader/PlayerActivity.java` 应用内 `VideoView` 播放器。UI 拆分为 `theme/types/icons/forms/list/sidebar/connect/detail/settings/search/app.slint`。
- **Miniflux 接入**：HTTPS 地址 + Token 首次连接（`GET /v1/me` 校验后保存）；首页/单源/收藏分页 30 条、来源与计数、分类、条目详情；已读/收藏写回；订阅源增删改/刷新；分类增删改；OPML 导入/导出；feed icon；401/网络/证书/超时/5xx 错误分类；重定向不跟随；令牌不泄漏。
- **Android TLS 关键决策**：`reqwest` 的 `rustls` feature 自带 `rustls-platform-verifier`，在 Android 上需要 Gradle AAR/JNI 运行时，cargo-apk2 无 Gradle。经核查 reqwest 0.13.5 支持 `tls_certs_only`，故引入 `webpki-root-certs`（Mozilla 根）并显式配置，绕过平台 verifier；生产服务器为 Let's Encrypt IP 证书（链到 ISRG Root X1），宿主只读探测（无效令牌）得到 401 且证书校验通过。自签名/私有 CA 当前不受信任；后续若需要可加自定义根策略。
- **详情与已读边界**：内容成功展示（`has_readable_content`）后才本地标记并提交 `mark_read`；加载失败/空正文保持原状态，重试成功补标；系统浏览器打开即标已读；仅滚动列表不标。图片失败按块重试；图集编号图注；视频链接/可播放分流与失败回退浏览器；分享=标题+原文链接；收藏与已读独立提交。
- **设置（D01）**：全部一级/子页落地：账号与连接、阅读偏好、通知（汇总/每篇、范围、DND 30 分钟步进、权限/系统设置入口）、订阅源管理（编辑/刷新/移除确认/RSS/Atom/RSSHub 三预设+自定义路由）、分类（新建/改名/删除，仅空分类）、同步（手动+前台自动+仅 Wi-Fi）、离线与缓存（统计/上限/清除确认）、OPML（导出分享/粘贴导入确认）、关于（隐私/许可/反馈邮件）。危险操作均二次确认；表单失败保留输入。
- **平台能力**：系统分享、默认浏览器、邮件、剪贴板、WiFi 状态、通知通道/权限、系统深浅色、设备型号（仅反馈正文）、应用内 `PlayerActivity`（显式 Intent，失败用 fallback 打开浏览器）。
- **搜索/位置/收藏默认**：搜索为当前已加载列表的标题/作者/来源过滤（D04 待定）；阅读位置按范围（all/starred/feed:id）记录上次打开条目+相对屏幕位置，启动/切源恢复（D04 待定）；收藏页展示全部收藏，返回时移除已取消项（D03 待定）。
- **后台/通知默认**：前台 20 秒 ticker 检查间隔（15/30/60/180 分钟）并触发后台同步；仅所有来源范围、已有旧列表、通知开启、权限允许且不在 DND 时提醒；汇总/每篇；不处理 Android 后台限制/Doze，无 WorkManager。OPML 导入先粘贴 XML，文件选择器未接入。
- **验证**：`cargo test --lib` 宿主 149 项全部通过；`cargo check --lib --target x86_64-linux-android` 通过；`cargo apk2 build --target aarch64-linux-android --lib --release` 通过并生成 `dist/fokus-0.1.0-arm64-release-test.apk`（约 34.2 MB，debug keystore 临时签名，SHA-256 `4799425BC8A145CC998A22EE7C4B201E254D9E6B244A23BF3F68DF52EEE65D3E`）；`aapt2` 核对包名/权限/API/原生库与 **launchable-activity 为 `android.app.NativeActivity`**、`PlayerActivity` 为非导出第二 Activity；`apksigner` v2/v3 验证通过；字体通过 `import` 嵌入，Java 播放器在 DEX 中，`assets/` 含许可清单与 OFL，`.so` 含本地注入的反馈邮箱（未入库）。**未运行模拟器/真机**；以下验收状态均为“已实现、未运行验证”，除明确标注的宿主测试/只读 TLS 探测。
- **构建期发现并修复的问题**：① cargo-apk2 的 `activity.meta_data`/`intent_filter` 会挂到最后一个 activity；首次构建因把 `PlayerActivity` 放在 `NativeActivity` 之后，启动入口误指向无参数的播放器（启动即退出）。已调整顺序，`aapt2 dump badging` 确认 launchable-activity 回到 `NativeActivity`。② Java 源默认按 GBK 读取导致中文字面量编译失败；改为 Java Unicode 转义（源码纯 ASCII），javac 通过。③ 见上 TLS 方案、字体嵌入、release 签名与 OPML 文件选择等限制。
- **仍未完成/待确认**：D03–D07 用户确认；T05 播放器用系统 `VideoView` + MediaController，已加顶栏标题/返回/原文/倍速，但 iframe 平台源仍无法在 VideoView 解码（失败回详情，原文可开浏览器），倍速兼容性与自动开始播放时机待真机确认；OPML 文件选择；后台可靠同步/通知深链；通知权限请求线程真机表现；自签名/私有 CA 支持；Slint 许可路线与正式 release 签名；所有真机平台行为。

## 后续实施建议

用户安排开发后，可按以下顺序推进。每步都能单独验证，未定项只影响直接依赖它的工作。

| 阶段 | 工作 | 可交付、可复核的结果 |
| --- | --- | --- |
| 1 · Android 可行性 | 验证 Rust + Slint 构建、安装、中文渲染、滚动和系统返回 | 构建已验证（arm64/x86_64 APK，2026-12-16）；安装/运行/中文/滚动/返回待用户实机验证；补 D08 |
| 2 · 首页与侧栏 | 首页/单源/收藏、右侧小图、纯文字行、已读行、侧栏与计数 | 已实现（真实数据；未运行验证）；与[参考图](04-Design-System.md)对照待运行后记录 |
| 3 · 只读接入 | 分离凭据和连接状态，通过 Miniflux 读取账号、来源和文章 | 已实现；宿主 mock 测试通过；生产 TLS 只读探测（无效令牌 401）通过；真实有效令牌与真实账号读取未验证（D06 首连已实现） |
| 4 · 详情和已读 | 按 [13](13-Detail-Design.md)实现长文/短动态/图集/视频/外链摘要、失败与已读边界、分享和原文 | 已实现；宿主内容解析测试通过；`PlayerActivity` 为系统 VideoView（T05 完整控件未全部实现）；真机未验证 |
| 5 · 收藏与同步 | 收藏、已读写回、自动/手动同步、失败提示 | 已实现基础；写失败不排队重试（D07 待定）；D03 组织方式未定；真机未验证 |
| 6 · 设置与整体验收 | D01 全部一级/子页、通知、订阅源/分类/RSSHub、同步、离线缓存、OPML、关于/反馈 | 已实现；宿主测试与构建通过；真机未验证；OPML 文件选择器与播放器增强见 app/README |

## 交付记录

优先使用本地模拟数据测试异常和乱序响应。真实联调区分只读请求与会改变用户数据的操作。测试已读和收藏时使用专用测试数据。每次交接注明涉及的 R / D 编号、文件、可复现步骤、实际结果和剩余问题。记录真实可用的构建命令；客户端工程已建立于 `app/`，构建与依赖见 [app/README](../app/README.md)。构建成功、安装成功、运行验证需分开记录，不要互相替代。
