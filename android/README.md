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
