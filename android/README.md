# Traceveil Android

Traceveil 的原生 Android 客户端（Kotlin + Jetpack Compose，包名 `moe.mgt.traceveil`）。
`minSdk` 为 26，`compileSdk` / `targetSdk` 为 37。

## 环境要求

- JDK 17（Temurin；`build.gradle.kts` 中 `jvmToolchain(17)`、`sourceCompatibility` / `targetCompatibility` 均为 17）
- Android SDK：
  - Platform `platforms;android-37.0`（API 37.0）
  - Build Tools `build-tools;36.0.0`
  - Platform Tools `platform-tools`
- Gradle 由仓库自带的 Wrapper 管理（Gradle 9.3.1），无需单独安装
- 本地通过 Android Studio 或 `ANDROID_HOME` / `local.properties` 中的 `sdk.dir` 指定 SDK 位置

## 常用命令

在 `android/` 目录下运行：

```bash
cd android

# 单元测试（JVM，无需模拟器或真机）
./gradlew :app:testDebugUnitTest --stacktrace

# Android Lint（错误会使任务失败）
./gradlew :app:lintDebug --stacktrace

# 构建调试 APK
./gradlew :app:assembleDebug --stacktrace
```

若 `gradlew` 没有可执行权限，先运行 `chmod +x gradlew`，或改用 `sh ./gradlew <任务>`。

### 产物位置

| 产物 | 路径（相对 `android/`） |
| --- | --- |
| 调试 APK | `app/build/outputs/apk/debug/app-debug.apk` |
| 单元测试 HTML 报告 | `app/build/reports/tests/testDebugUnitTest/index.html` |
| 单元测试 JUnit XML | `app/build/test-results/testDebugUnitTest/` |
| Android Lint 报告 | `app/build/reports/lint-results-debug.html`（另有 `.xml` / `.txt`） |

默认调试包只包含 `arm64-v8a`，适合真机。仅当需要 x86_64 模拟器验证时使用
`./gradlew -PemulatorX64=true :app:assembleDebug`；CI 使用默认的 `assembleDebug`，不构建 x86_64 包。

## 持续集成

`.github/workflows/android.yml`（Android CI）在以下情况运行：

- `push` 到 `master` / `main`，且改动涉及 `android/**` 或该工作流文件
- 任意针对 `android/**` 或该工作流文件的 `pull_request`
- 手动 `workflow_dispatch`

CI 在 `ubuntu-24.04` 上使用 JDK 17、Android SDK（`android-37.0`、Build Tools 36.0.0）和 Gradle 缓存，依次执行：

1. `:app:testDebugUnitTest` 单元测试
2. `:app:lintDebug` Android Lint（作为代码质量门禁，存在 Lint error 即失败）
3. `:app:assembleDebug` 构建调试 APK

三个步骤互不阻断：某一步失败后，其余步骤仍会执行并给出结果，但整个 job 最终保持失败状态。
工作流的权限仅为 `contents: read`。

| Artifact | 内容 | 上传条件 |
| --- | --- | --- |
| `android-unit-test-reports` | 单元测试 HTML 报告与 JUnit XML | 每次运行（`always()`），不存在时忽略 |
| `android-lint-report` | Lint 的 HTML / XML / TXT 报告 | 每次运行（`always()`），不存在时忽略 |
| `android-debug-apk` | `app-debug.apk` | 仅在全部步骤成功时上传；缺失则报错 |

Artifact 保留 14 天。PR 上新的推送会取消同一 PR 仍在运行的旧 Android CI，`master` / `main` 的推送不会互相取消。

## 地图预览快照

- 全屏地图与实时地图弹层使用 MapLibre + OpenFreeMap；Files 的本机/同步轨迹缩略图和设备页实时小地图的底图不再依赖 OSM 栅格瓦片，而是通过 MapLibre 13.8 的 headless `MapSnapshotter` 渲染同一套 OpenFreeMap 样式（`STYLE` 跟随设置，含卫星底图）。
- `ui/preview/MapPreviewSnapshotter` 把渲染完成的静态位图按「样式 + 相机中心/缩放 + 视口尺寸 + 屏幕密度」缓存：内存 LRU 16 MB，磁盘 PNG LRU 32 MB（21 天过期，位于应用 `cacheDir/map_previews_v1`）。同一预览再次出现时直接读取位图，不再保留地图实例。
- 轨迹、定位点、EPE 精度圈和移动方向箭头由 `MapPreviewProjection` 按同一 Web-Mercator 相机投影实时叠加；加载中显示中性骨架，离线且无缓存时显示真实轨迹/定位叠层与「离线 · 无地图底图」提示，不伪造路网或轨迹。
- 底图署名：普通样式 `© OpenFreeMap · OpenMapTiles / © OpenStreetMap contributors`，卫星样式 `© Esri World Imagery · OpenFreeMap / © OpenStreetMap contributors`。

## 预编译原生库（`libgpsl0_ffi.so`）

`android/app/src/main/jniLibs/` 下随仓库提交了两个预编译共享库：

| ABI | 路径 | 用途 |
| --- | --- | --- |
| `arm64-v8a` | `jniLibs/arm64-v8a/libgpsl0_ffi.so` | 真机 APK |
| `x86_64` | `jniLibs/x86_64/libgpsl0_ffi.so` | 仅 `-PemulatorX64=true` 的模拟器调试包 |

它们是由本仓库 `gpsl0/gpsl0-ffi` Rust 源码编译的 JNI 动态库（Android 端通过 JNA 调用，负责 GPZ 编解码、ETL/统计以及雾/行政区的原生渲染）。Android Gradle 构建不调用 Cargo/NDK，因此需要把产物放进 `jniLibs` 才能组装出可运行的 APK；`x86_64` 只是为模拟器验证保留，CI 的默认 `assembleDebug` 只用 `arm64-v8a`。

重新生成（需 Rust 的 `aarch64-linux-android` / `x86_64-linux-android` target 与 Android NDK，命令在仓库根目录执行）：

```powershell
rustup target add aarch64-linux-android x86_64-linux-android
pwsh -NoProfile -File scripts/build-android-rust.ps1 -SkipHost
# 省略 -SkipHost 会同时构建 JVM 单测用的 host 库；也可用 -NdkHome 显式指定 NDK
```

脚本用 `scripts/android-linker*.cmd` 作为链接器；编译时通过 `--remap-path-prefix` 去掉本机用户名/工具链/仓库路径，再用 NDK 的 `llvm-strip --strip-unneeded` 去除调试信息与不必要符号，并校验产物不含本机路径。仅当字节变化时才覆盖 `jniLibs`。

当前产物（Rust 1.97.0 / NDK 26.3.11579264）：

- `arm64-v8a/libgpsl0_ffi.so`：595,320 B，SHA-256 `EF6D9BAE242CED859B72B9CD08AD8B562F0D13DDF876F6B0D75C9914053BEBDF`
- `x86_64/libgpsl0_ffi.so`：683,144 B，SHA-256 `9F0A200C3B7992F20D957ACE6B311F0C67DE9AC55EF50C8A7451E3458F1B9C85`

共享 Rust FFI 为了 iOS 兼容仍保留一个历史坐标纠偏位置参数；Android 的 `FogRendererHandle` / `RegionRendererHandle` 固定传 `0`（原始 WGS-84），Kotlin 业务层不暴露该选项。
