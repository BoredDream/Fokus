# Fokus Android 客户端（实现中）

Rust + Slint 的 Android 客户端。当前是**第一个可构建的切片**：Android 工程骨架 + 首页列表（模拟数据），对应 [04 视觉参考](../docs/04-Design-System.md) 与 [home.png](../design/screens/home.png)。

## 当前已实现

- 可构建/可安装的 APK：包名 `com.fokus.reader`（暂定），应用名 Fokus，`minSdk 26`，`targetSdk 35`；已产出 `x86_64`（模拟器）与 `arm64`（真机）debug 版本，以及一个 **arm64 release 测试包**（约 30 MB，使用本机 debug keystore 临时签名，仅用于本地安装测试）；清单、原生库与签名由 `aapt2`/`apksigner` 校验，**尚未在模拟器或真机上启动验证**。
- 首页（模拟数据，非 Miniflux）：顶栏（菜单、Fokus.、搜索）、右侧小图列表、已读/未读样式、来源图标、视频/图集角标、底栏（首页/收藏/设置）与安全区适配。
- 中文字体打包 Noto Sans SC（Regular / Medium / Bold，OFL 许可在 `ui/fonts/OFL.txt`）；不再依赖系统字体回退。
- 图标用 Slint `Path` 绘制；演示图片/来源图标来自已有样稿素材。

## 尚未实现

- 菜单/搜索/底栏/文章点击目前只发出回调，没有页面切换；**侧栏、详情页、收藏页、设置页尚未开始**。
- 没有 Miniflux 网络请求、登录/连接（D06）、持久化、同步、通知、离线、分享、播放器、设置。
- 没有 release 签名与许可路线决定（Slint 许可为 GPL-3.0-only / Royalty-free / Software license 三选一，发布前需与用户确认）。
- 首次 APK 为 debug 构建，体积约 255 MB（未裁剪的 Slint/Skia + 三份中文字体）；不代表 release 体积。

## 目录

```text
app/
├─ Cargo.toml              # crate、Slint/cargo-apk2 配置
├─ build.rs                # 编译 ui/app.slint
├─ src/lib.rs              # android_main、窗口装配
├─ src/mock.rs             # 首页模拟数据（7 条，与样稿一致）
├─ ui/app.slint            # 首页、列表行、图标与底栏
├─ ui/fonts/               # Noto Sans SC + OFL.txt
├─ ui/assets/              # 来源图标、两张演示缩略图
├─ android-res/mipmap-*/   # 应用图标
├─ scripts/build-android.ps1
└─ target/                 # 构建产物（忽略）
```

## 工具链（本机已验证）

| 项 | 版本/路径 |
| --- | --- |
| Rust / cargo | 1.98.1；默认工具链 `stable-x86_64-pc-windows-gnu` |
| Rust Android target | `x86_64-linux-android`（模拟器）、`aarch64-linux-android`（真机） |
| Slint / slint-build | `=1.19.1`（Cargo.lock 锁定） |
| cargo-apk2 | 1.6.0（`cargo install cargo-apk2`） |
| Android SDK | `C:\Users\admin\AppData\Local\Android\Sdk`；platforms `android-35`；build-tools `35.0.0`/`36.0.0` |
| NDK | `C:\Android\ndk\android-ndk-r30`（r30）；**必须 r30+**，r27c 会启动崩溃 |
| JDK | 17（`C:\Program Files\Microsoft\jdk-17.0.20.101-hotspot`） |
| 模拟器 | Android Emulator 37.2.12 + WHPX；系统镜像 `system-images;android-35;google_apis;x86_64` 已解压；AVD `fokus_api35`（pixel_3）已创建。**应用未在模拟器上运行验证**；本轮由用户接手运行测试。 |

> 注意：本机 `ANDROID_HOME` 原值 `C:\Android` 不是 SDK 根（只有 NDK）。构建脚本会跳过无效根并优先使用含 `platforms/android-35` 的 SDK；也可显式传 `-AndroidSdk` / `-AndroidNdk`。

## 构建

```powershell
# 在仓库根目录
pwsh app/scripts/build-android.ps1                 # 默认 x86_64 debug
pwsh app/scripts/build-android.ps1 -Abi arm64      # 真机 arm64
pwsh app/scripts/build-android.ps1 -Run -Abi x86_64 # 构建、安装并启动（需已连接模拟器/设备）
```

等价的手工命令（PowerShell）：

```powershell
$env:ANDROID_HOME = 'C:\Users\admin\AppData\Local\Android\Sdk'
$env:ANDROID_SDK_ROOT = $env:ANDROID_HOME
$env:ANDROID_NDK_HOME = 'C:\Android\ndk\android-ndk-r30'
$env:ANDROID_NDK_ROOT = $env:ANDROID_NDK_HOME
Set-Location app
cargo apk2 build --target x86_64-linux-android --lib
# 产物：app/target/debug/apk/fokus.apk
```

首次构建会编译 Slint/Skia 全量依赖；本机实测约 1 分钟出 APK（依赖已缓存后）。

## 已产出的 APK（本地 `dist/`，已忽略不入库）

| 文件 | ABI / 类型 | 大小（约） | 用途 |
| --- | --- | --- | --- |
| `dist/fokus-0.1.0-arm64-release-test.apk` | arm64 / release | 30 MB | **手机优先装这个**；已 strip，使用本机 debug keystore 临时签名，仅本地测试，不能用于正式发布 |
| `dist/fokus-0.1.0-debug-arm64.apk` | arm64 / debug | 250 MB | 手机调试用；含符号 |
| `dist/fokus-0.1.0-debug-x86_64.apk` | x86_64 / debug | 255 MB | x86_64 模拟器用 |

安装（手机开启 USB 调试后）：`adb install -r dist\fokus-0.1.0-arm64-release-test.apk`，或把 APK 传到手机后点击安装。首次安装若与后续签名不同，需要先卸载旧包。

release 测试包的签名命令使用了环境变量 `CARGO_APK_RELEASE_KEYSTORE` / `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`，指向本机 `~/.android/debug.keystore`；正式 release 签名与 Slint 许可路线尚未决定，不属本轮。

## 模拟器

- 本机已安装 x86_64 API 35 系统镜像并创建 AVD `fokus_api35`；启动模拟器后 `adb devices` 应出现 `emulator-5554`，`cargo apk2 run --target x86_64-linux-android --lib` 会安装并启动。
- **首次启动/运行验证尚未执行**；目前只验证到 APK 构建成功、清单正确、签名完成。运行问题（启动崩溃、系统栏、字体、滚动、返回键）由用户测试后反馈，再据 logcat 修复。

## 已知边界与后续

- 首页数据与图片均为模拟素材，不含真实账号、订阅或令牌；公开仓库不包含真实服务器地址/凭据。
- 手机端未连接真机；模拟器也未运行应用，因此目前属于**只完成编译打包、未做运行验证**的状态。真机直接安装 `dist/fokus-0.1.0-debug-arm64.apk`（或 release 测试包）即可开始验证。
- Debug APK 约 250 MB（含完整符号与三份中文字体）；release 测试包约 30 MB 但仍用 debug key 签名。正式分发前需要正式 release 签名、版本/许可路线（Slint GPL-3.0-only / Royalty-free / Software license 三选一）与真机验证。
- 详情、已读、侧栏、网络、设置等按 [开发计划](../docs/10-Development-Plan.md) 推进；实现记录与验证结果同步到 [D08](../docs/decisions/README.md) 和 [验收清单](../docs/11-Acceptance-Criteria.md)。
