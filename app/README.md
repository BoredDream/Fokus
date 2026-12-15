# Fokus Android 客户端

Rust + Slint 的 Android 客户端，连接现有 Miniflux 账号。当前版本已覆盖首次连接、首页/单源/收藏、订阅源侧栏、六类详情、已读/收藏写回、本地缓存与离线回退、设置全部子页、系统分享/浏览器/邮件/应用内播放器/通知。设计依据见 [设置页](../docs/12-Settings-Design.md)（D01）、[详情页](../docs/13-Detail-Design.md)（D02）与 [首页参考](../docs/04-Design-System.md)。

**验证状态（2026-12-16）**：宿主单元测试通过；Android arm64 release 测试包构建成功；**尚未在模拟器或真机上运行验证**，由用户安装测试。构建成功不等于运行通过；逐项验收见 [11 验收清单](../docs/11-Acceptance-Criteria.md)。

## 已实现功能

- **首次连接 / 账号**：HTTPS 服务地址 + Miniflux API 令牌；先用 `GET /v1/me` 验证再保存；错误分类（401、网络、超时、证书、URL）；连接状态（检查中/已连接/失败/凭据失效）；检查连接、更换令牌（验证且账号一致才替换）、退出登录（清除本机令牌与该账号缓存/位置，保留设备偏好）。
- **首页与侧栏**：真实条目列表（右侧小图/纯文字、已读弱化、视频/图集角标、来源图标）；顶栏菜单/字标/搜索；底栏首页/收藏/设置；右滑或菜单打开侧栏；按分类分组的订阅源、未读数、当前选中态；切源/首页/收藏重新拉取，过期响应不覆盖新结果。
- **详情（D02）**：长文、短动态、图集（纵向大图 + 编号图注）、视频（可播放→应用内 VideoView 全屏播放器；仅链接→浏览器）、外链摘要、空正文与加载失败；加载失败/无正文不标已读，重试成功后补标；图片失败可按块重试并保留其余内容；顶栏返回/来源/收藏/分享/原文；失败与缺链接状态不出现死按钮。
- **已读与收藏**：成功展示可读内容后提交 `mark_read`；浏览器打开即标已读；仅滚动列表不标；详情星标与已读独立提交、互不覆盖；写失败提示并回滚收藏；401 切到凭据失效状态。
- **收藏页**：显示 Miniflux 收藏条目，取消收藏后返回列表移除；排序与组织方式仍按 D03 待确认，当前沿用 Miniflux 返回顺序。
- **设置（D01）**：一级页账号卡/外观（主题、两档字号、实时预览、恢复默认）/分组入口；账号与连接、阅读偏好、新文章通知、订阅源管理、编辑订阅源、添加订阅（RSS/Atom、RSSHub 预设与自定义路由）、管理分类、同步与刷新、离线与缓存、导入与导出、关于/隐私/许可/反馈；危险操作均有确认。
- **订阅源与分类**：按分类分组展示；编辑名称/分类；单源刷新（`PUT /v1/feeds/{id}/refresh`）；移除（二次确认，说明级联删除与已收藏文章）；RSS/Atom 添加；RSSHub 预设 `/sspai/index`、`/ithome/it`、`/36kr/newsflashes` 与自定义 `/` 路由，内部基础地址 `http://rsshub:1200` 不展示；分类新建/改名/删除（仅空分类、至少保留一个）；表单失败保留输入。
- **同步与离线**：手动立即同步；前台自动同步（按 15/30/60/180 分钟，仅 Wi-Fi 可选）；缓存最近列表、正文快照、缩略图、图集图片、图标；缓存上限（200 MB/500 MB/1 GB/不限）与占用统计；清除缓存确认；离线开关影响断网回退；退出登录按账号隔离清理。
- **通知**：默认关闭；汇总/每篇、全部/指定源、免打扰时段（30 分钟步进、跨午夜）；系统权限状态与设置入口；同步发现新文章时按设置发送本地通知（仅在所有来源范围、已有旧列表且权限允许时；前台同步线程）。
- **OPML**：导出 `GET /v1/export` 后调起系统分享，失败回退剪贴板；导入 `POST /v1/import` 原始 XML（当前为粘贴文本方式，文件选择器未接入）；导入前确认、导入后刷新、文本提示部分失败可能保留。
- **关于与反馈**：隐私说明、许可证摘要、版本；反馈用系统邮件 intent 打开写信页（不自动发送）；无邮件应用时复制反馈正文兜底；真实收件邮箱仅通过本地构建注入，公开默认 `feedback@example.com`。
- **平台能力**：应用内 `PlayerActivity`（VideoView + 系统 MediaController 的播放/暂停/拖动/进度/时长 + 顶栏标题/返回/原文/倍速；播放失败提示并返回详情，原文按钮在浏览器打开）；系统分享/浏览器/邮件/剪贴板；Wi-Fi 状态；通知通道与权限；系统深浅色跟随；设备型号（仅反馈正文）。
- **内容解析**：`content.rs` 将 Miniflux HTML 解析为安全块（段落/标题/引用/列表/代码/图片/视频），六类分类（article/short/gallery/video/link_only/empty），图注、相对 URL、懒加载图、YouTube/Vimeo/Bilibili 等视频识别与封面派生；HTML 仅提取文本/安全 URL，不保留脚本/样式。
- **图片缓存**：仅接受 PNG/JPEG（内容嗅探 + 完整解码，8 MiB/8192 px 上限）；外部图与 feed 图标原子落盘、失败占位图；无凭据、无 Referer；过期清理。
- **TLS**：`reqwest` 的 rustls 后端使用 `webpki-root-certs` 内置 Mozilla 根证书并调用 `tls_certs_only`，不依赖 `rustls-platform-verifier` 的 Android AAR/JNI 运行时。生产服务器为 Let's Encrypt IP 证书（链到 ISRG Root X1），已用只读无效令牌请求验证 TLS 校验通过并得到 401；自签名/用户自装 CA 服务器当前不被信任。

## 尚未完成 / 已知边界

- **运行验证尚未进行**：安装、启动、字体渲染、深色、安全区、滚动/返回、真实账号读取/写入、分享/浏览器/邮件/播放器/通知/文件选择均待用户真机验证。D08 里列出的平台待验证项仍未关闭。
- **D03 收藏**：组织、排序、取消收藏后的行为未定；当前为全部收藏列表 + 返回时移除已取消项。
- **D04 首页/侧栏**：搜索目前仅在当前已加载列表中按标题/作者/来源本地过滤（不请求服务端历史）；侧栏按分类分组并展示未读数；阅读位置基本实现为「上次打开条目的相对位置 + 各范围分别记忆」，新内容插入/跨启动的细节与 D04 正式结论待确认。
- **D05 内容识别**：分类阈值与媒体启发式按样稿与常见源实现，真机真实订阅命中率未验证；行内链接只保留文本，不提供行内点击；仅支持白名单视频 iframe。
- **D06 首次连接**：已实现 HTTPS + 令牌页面与校验；首次连接交互细节仍可按用户意见调整。
- **D07 本地数据**：已读/收藏写失败只提示，不排队重试；离线开关当前主要控制断网回退，已缓存图片和列表仍可能保留；后台自动同步依赖进程存活（前台线程定时器），Android Doze/厂商限制未验证；通知无深链、无后台 WorkManager。
- **播放器**：`PlayerActivity` 使用系统 `VideoView`，可播放直接媒体/HLS；YouTube/Bilibili 等网页 iframe 无法在 VideoView 解码，失败后提示并回到详情（原文按钮仍可打开浏览器），不自动切到浏览器。标题来自文章标题；进度/时长/播放暂停/拖动由系统 MediaController 提供；倍速用 `MediaPlayer.setPlaybackParams`（部分流/ROM 可能拒绝，界面保留当前倍速）；待真机验证后决定是否换成 ExoPlayer 或更完整的自绘控制栏。打开播放器后会自动开始播放（进入详情页本身不会自动播放）。
- **OPML 文件选择**：导入目前粘贴 XML 文本；Android 文件选择器与 Activity Result 尚未接入，导出通过系统分享/剪贴板而非保存到指定文件。
- **通知权限请求线程**：`requestPermissions` 在 Slint 回调线程调用，真机 ROM 若要求主线程需改为 Java 主线程转发；权限结果返回后需重新进入设置页刷新状态。
- **许可与签名**：Slint 许可路线（GPL-3.0-only / Royalty-free / Software license）与正式 release 签名尚未决定；当前 release 测试包用本机 debug keystore 临时签名，不能用于正式发布。完整依赖许可清单见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)（同时随 APK assets 打包；Slint 许可待定）。
- **内容搜索/迁移**：所有数据来自单一 Miniflux 账号；不支持多账号切换（先退出再连接）；不支持自动更新。
- **多附件**：Miniflux 2.3.6 的 `enclosures` 数组目前只保留首个；正文图片/图集仍正常解析。

## 目录

```text
app/
├─ Cargo.toml / Cargo.lock        # crate、依赖、cargo-apk2 配置、权限、PlayerActivity
├─ build.rs                       # 仅 Android 编译 ui/app.slint；支持 FOKUS_FEEDBACK_EMAIL 注入
├─ src/
│  ├─ lib.rs                      # 模块装配、android_main（先 platform::init，再 slint::android::init）
│  ├─ app_ui.rs                   # controller：状态、Slint 回调、网络线程、同步/通知/详情/设置/搜索
│  ├─ model.rs                    # User/Category/Feed/Entry/Enclosure/Scope 等安全模型
│  ├─ miniflux.rs                 # 完整 Miniflux 客户端（HTTPS/TLS、超时、错误分类、OPML、icon）
│  ├─ content.rs                  # HTML → 安全块、六类分类、缩略图/标题行数/时间标签
│  ├─ settings.rs                 # D01 默认值、字号、DND、归一化与迁移
│  ├─ storage.rs                  # 按账号隔离的连接/令牌/设置/缓存/阅读位置（原子写）
│  ├─ images.rs                   # 图片/图标缓存、占位图、上限清理
│  └─ platform.rs                 # JNI：数据目录、Intent、剪贴板、WiFi、通知、深浅色、设备型号、播放器
├─ java/com/fokus/reader/PlayerActivity.java  # 应用内全屏 VideoView 播放器
├─ ui/
│  ├─ app.slint                   # 根窗口、屏幕路由（0 连接/1 首页/2 收藏/3 设置/4 详情/5 搜索）、返回键、Toast
│  ├─ theme.slint / types.slint   # 深浅色板、字号、Slint 数据结构
│  ├─ icons.slint / forms.slint   # 33 个 Path 图标、输入与按钮控件
│  ├─ list.slint / sidebar.slint  # 文章列表、底栏、侧栏
│  ├─ connect.slint / detail.slint / search.slint / settings.slint
│  └─ fonts/                      # Noto Sans SC Regular/Medium/Bold + OFL.txt（随 app.slint 导入嵌入）
├─ android-res/mipmap-*/          # 应用图标
├─ assets/                        # 随 APK 打包的第三方许可/字体说明
├─ scripts/build-android.ps1
└─ target/                        # 构建产物（忽略）
```

## 工具链（本机已验证）

| 项 | 版本/路径 |
| --- | --- |
| Rust / cargo | 1.98.1；默认工具链 `stable-x86_64-pc-windows-gnu` |
| Rust Android target | `x86_64-linux-android`（模拟器）、`aarch64-linux-android`（真机） |
| Slint / slint-build | `=1.19.1`（Cargo.lock 锁定） |
| cargo-apk2 | 1.6.0 |
| Android SDK | `C:\Users\admin\AppData\Local\Android\Sdk`；platform `android-35`；build-tools 35/36 |
| NDK | `C:\Android\ndk\android-ndk-r30`（r30）；**必须 r30+**，r27c 会启动崩溃 |
| JDK | 17（编译 `PlayerActivity.java`；`javac` 需在 PATH） |
| 模拟器 | Android Emulator + API 35 x86_64 镜像、AVD `fokus_api35` 已准备；**未用于运行验证** |

> 本机 `ANDROID_HOME` 原值 `C:\Android` 不是 SDK 根（只有 NDK）。构建脚本会自动挑选含 `platforms/android-35` 的 SDK 与 r30+ NDK，也可显式传 `-AndroidSdk` / `-AndroidNdk`。

## 构建

```powershell
# 在仓库根目录
pwsh app/scripts/build-android.ps1                 # 默认 x86_64 debug
pwsh app/scripts/build-android.ps1 -Abi arm64      # 真机 arm64 debug
pwsh app/scripts/build-android.ps1 -Abi arm64 -Release  # arm64 release 测试包（需签名环境变量，见下）
```

Release 测试包用本机 debug keystore 临时签名（不是正式发布）：

```powershell
$env:CARGO_APK_RELEASE_KEYSTORE = Join-Path $env:USERPROFILE '.android\debug.keystore'
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD = 'android'
pwsh app/scripts/build-android.ps1 -Abi arm64 -Release
```

可选：本地注入真实反馈邮箱（不写入仓库；公开默认 `feedback@example.com`）：

```powershell
$env:FOKUS_FEEDBACK_EMAIL = '<本地私有收件邮箱>'
pwsh app/scripts/build-android.ps1 -Abi arm64 -Release
```

产物：`app/target/{debug,release}/apk/fokus.apk`。构建脚本会打印 SDK/NDK/ABI/模式和反馈邮箱是否注入（不打印地址值）。

等价手工命令：

```powershell
$env:ANDROID_HOME = 'C:\Users\admin\AppData\Local\Android\Sdk'
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
$env:ANDROID_NDK_HOME = 'C:\Android\ndk\android-ndk-r30'
$env:ANDROID_NDK_ROOT = $env:ANDROID_NDK_HOME
Set-Location app
cargo apk2 build --target x86_64-linux-android --lib
```

Java 播放器由 cargo-apk2 在 `cargo apk2 build` 时用 JDK 17 编译进 DEX；`cargo check` 不会编译 Java。

## 测试

```powershell
Set-Location app
cargo test --lib                 # 宿主单元测试（纯模块；不依赖 Android/模拟器）
cargo check --lib --target x86_64-linux-android   # Android 目标编译检查
```

- 宿主测试覆盖：Miniflux 客户端（auth/UA、各端点、错误映射、重定向不跟随、OPML、feed icon、token 不泄漏）、内容解析/六类分类/图注/安全 URL、设置默认值与容错、账号隔离存储/原子写/缓存清理、图片缓存/占位图/并发。
- Android 目标编译验证 Slint UI + controller + JNI 模块编译；`cargo apk2 build` 额外验证 Java 编译、资源、清单、DEX 与打包/签名。
- **没有 UI 自动化或设备运行测试**；真机行为由用户验证。
- 曾用宿主一次性探测（未入库）确认：`MinifluxClient` 用内置 Mozilla 根证书对生产服务器校验通过，无效令牌得到 401；真实有效令牌未在本机使用。

## 本地数据与隐私

- 数据目录：`AndroidApp.internal_data_path()/fokus`；设置 `settings.json`，连接 `connection.json`，令牌独立 `token`（Unix 0600），缓存/图片/阅读位置按账号隔离。
- 令牌只放进 `X-Auth-Token`；不进 URL、日志、错误、OPML、反馈、缓存或 UI 文本；源站 `cookie/username/password` 字段不被反序列化。
- 外部图片/视频/原文走无 Miniflux 凭据的通道；图片仅接受 PNG/JPEG。
- 公开仓库不含真实服务器地址、反馈邮箱、令牌或密钥；本地私有配置在 `.local/private-handover.md`（忽略）。
- 反馈邮件收件人：公开默认 `feedback@example.com`；本地构建可注入真实收件箱，APK 内会包含该地址，但仓库源码/文档始终为占位。
- 详情分享内容 = 标题 + 原文链接（无链接时标题 + 来源）；不附带令牌、正文、订阅或阅读记录。

## 已知边界与后续（按优先级）

1. **真机首测**：拿到用户反馈后按 [11 验收清单](../docs/11-Acceptance-Criteria.md) 逐项修复；重点关注启动崩溃（JNI/字体/播放器 Activity）、HTTPS 证书、返回键、键盘遮挡、滚动位置、图片加载与深色。
2. **D03–D07 用户确认**：收藏组织/排序、搜索与侧栏细节、内容识别阈值、首次连接体验、离线/写入失败策略。当前实现是保守默认，不应当作定稿。
3. **TLS 信任范围**：当前只信任 Mozilla 根；若用户需要自签名/私有 CA 或更多系统根，需要增加配置/信任策略并更新隐私说明与验收。
4. **播放器增强**：T05 完整控件（标题/进度/时长/倍速/原视频）与 iframe 源支持（可考虑 ExoPlayer/Media3 或保持失败回退浏览器）；需真机验证。
5. **OPML 文件选择**：接入系统文件选择器（Activity Result）或保留粘贴 + 分享方式并在文档写清。
6. **后台通知/同步**：当前为前台线程定时器；若要后台可靠执行，需 WorkManager/前台服务与权限流程，按 D07/D08 决定。
7. **许可与发布**：Slint 许可路线、正式 release keystore、版本号；完整依赖清单见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
8. **性能**：列表/详情渲染目前同步构建模型；大列表、图集多图、弱网下可按真机反馈优化（分批图片更新、虚拟列表等）。

## 构建产物

构建后本地副本放在仓库根 `dist/`（已忽略，不入库）。文件名与大小以实际构建输出为准；旧版 mock 首页的 APK 已在同一位置被新包覆盖前不再提供。

| 文件 | ABI / 类型 | 大小 | 用途 |
| --- | --- | --- | --- |
| `dist/fokus-0.1.0-arm64-release-test.apk` | arm64 / release | 约 34 MB | **手机装这个**；debug keystore 临时签名，仅本地测试；含内嵌字体、Java 播放器、许可清单 assets；SHA-256 `4799425BC8A145CC998A22EE7C4B201E254D9E6B244A23BF3F68DF52EEE65D3E` |

debug APK 可用 `pwsh app/scripts/build-android.ps1 -Abi arm64`（或 `-Abi x86_64`）按需构建，体积约 250 MB，含符号，未随本轮交付。旧版 mock 首页的 debug/release APK 已从 `dist/` 移除，避免与当前实现混淆。

## 第三方许可

见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)；字体许可见 `ui/fonts/OFL.txt`。Slint 许可路线待用户确定（D08）。构建产物也会把 `assets/` 下的许可说明打包进 APK。
