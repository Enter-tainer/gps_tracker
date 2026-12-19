# Android 对等移植记录：master 6704085（OLED 屏幕亮度 BLE 控制）

基线：`82846a7`。参考提交：`6704085 feat(display): OLED auto-brightness, pre-sleep dim, BLE control & Sun/Photo twilight page (#72)`。
范围：仅移植 **客户端（Android）协议与 UI 对等**；固件端 OLED 自动亮度、息屏前渐暗、SSD1315 寄存器驱动与 Sun/Photo 晨昏页面属于 firmware-only，不在 App 范围内，未改动固件/Rust/网络依赖。

## 协议（mux-v2 RPC）

- `DeviceCapabilities.DISPLAY_BRIGHTNESS = 1 shl 7`（bit7）；`labels()` 追加 `"OLED 调光"`，原有 bit0–bit6 标签与顺序不变。
- `RpcOp.GET_BRIGHTNESS = 0x0E`：空 payload → `[mode:u8]`（`0=Auto, 1=Dim, 2=Normal, 3=Bright`）。
- `RpcOp.SET_BRIGHTNESS = 0x0F`：`[mode:u8]` → `[mode:u8]` 或 `ERR(INVALID_ARG)`。
- `HelloInfo.isDisplayBrightness` 读取 caps bit7。
- `DisplayBrightnessMode` 枚举（code/title/shortTitle/hint）与 iOS 文案一致：

| code | title | shortTitle | hint |
| --- | --- | --- | --- |
| 0 | 自动调光 | 自动 | 依日出日落自动切换夜间低亮/白天标准 · 息屏前 10 秒渐暗 |
| 1 | 低亮 (Dim) | 低 | 固定低亮（夜间不刺眼） · 息屏前 10 秒渐暗 |
| 2 | 标准 (Normal) | 中 | 固定标准亮度（室内省电均衡） · 息屏前 10 秒渐暗 |
| 3 | 高亮 (Bright) | 高 | 固定最高亮度（户外强光可视） · 息屏前 10 秒渐暗 |

## Android 改动

- `android/app/src/main/java/moe/mgt/traceveil/core/ble/BleModels.kt`
  - 新增能力位 `DISPLAY_BRIGHTNESS`、`"OLED 调光"` 标签、`DisplayBrightnessMode`、RPC opcode、`HelloInfo.isDisplayBrightness`。
- `android/app/src/main/java/moe/mgt/traceveil/core/ble/BleMuxCodec.kt`
  - 纯 JVM 可测的 `encodeDisplayBrightnessPayload`、`parseDisplayBrightnessPayload`、`parseDisplayBrightnessApplied`。
  - `GET` 响应必须首个字节为合法 `0..3`，否则抛 `BleMuxException("GET_BRIGHTNESS payload NB")`（对齐 iOS `malformedFrame`）；`SET` 响应缺失或非法时回退到请求模式（对齐 iOS `?? mode`）。
- `android/app/src/main/java/moe/mgt/traceveil/core/ble/BleManager.kt`
  - 新增 `displayBrightness: StateFlow<DisplayBrightnessMode?>`（初值 `null`）。
  - 新增 `getDisplayBrightness(): DisplayBrightnessMode` 与 `setDisplayBrightness(mode): DisplayBrightnessMode`；设置成功后更新状态并以 `OK` 级别记录 `已切换屏幕亮度: <title>`。
  - `resetTransportState`（断开/连接重建）清空 `_displayBrightness = null`。
  - 握手 `hello()` 成功后，若 `info.isDisplayBrightness` 为真则调用 `getDisplayBrightness()` 并记录 INFO 日志 `当前屏幕亮度: <title>`；失败被 `runCatching` 吞掉，不影响连接（对齐 iOS `try?`）。
- `android/app/src/main/java/moe/mgt/traceveil/ui/dashboard/DashboardLogic.kt` + `DashboardContent.kt`
  - 在「设备控制」卡片中，仅当 `hello.isDisplayBrightness == true` 时显示 `屏幕亮度 (OLED)` 分区（位于导航模式与 Keep-Alive 之间，各自 `SoftDivider` 分隔）。
  - 标题行：随当前模式切换的 Rounded Material 图标（Auto=`BrightnessAuto`、Dim=`NightsStay`、Normal=`BrightnessMedium`、Bright=`BrightnessHigh`）+ 标题 + 当前模式标题胶囊（amber 强调色，沿用 Keep-Alive 计数胶囊的圆角/半透明底样式）。
  - 四个等宽按钮（顺序 自动/低/中/高，对应 `BRIGHTNESS_BUTTON_ORDER`），高 40dp、圆角 13dp，沿用 ProfileSection 的选中/禁用配色：选中 amber + `contentOnAmber()`，`busyAction != nil` 时所有按钮禁用置灰。360dp 宽度下内容区约 296dp，四个等宽按钮约 68dp/个，图标 15dp + 4dp 间距 + 12sp 单行短标签，均可读不截断。
  - 每个按钮附加中文 `contentDescription = "屏幕亮度：<title>"`，图标本身对读屏隐藏。
  - 点击非当前模式触发 `runControl("切换亮度…")`：成功 toast 风格反馈 `屏幕亮度已切换为<applied.title>`，异常走既有错误反馈/haptic；调用 `ble.setDisplayBrightness(mode)` 采用设备返回的 applied 模式。当前模式由 `ble.displayBrightness` 驱动，下方显示当前模式 hint（`bodySmall 11.5sp/16sp` 次要文字）。
  - `DashboardLogic` 新增 `BRIGHTNESS_BUTTON_ORDER` 与 `displayBrightnessSuccessMessage()`，供 UI 与单测共用。

## 测试与验证

- 新增 `android/app/src/test/java/moe/mgt/traceveil/core/ble/DisplayBrightnessTest.kt`（8 个用例）：枚举文案/顺序/解析、opcode 数值、capability bit7/标签与旧标签兼容、HELLO payload bit7 解码、GET payload 校验与非法响应异常、SET payload/回退逻辑、RPC 帧编码（`[0x00,0x0E,seq]` / `[0x00,0x0F,seq,mode]`）。
- 新增 `android/app/src/test/java/moe/mgt/traceveil/ui/dashboard/DashboardBrightnessTest.kt`（2 个用例）：按钮顺序/短标签、成功文案。
- 命令与结果（工作目录 `android/`）：
  - `.\gradlew.bat :app:compileDebugKotlin --console=plain` → `BUILD SUCCESSFUL`。
  - `.\gradlew.bat :app:testDebugUnitTest --rerun --tests "moe.mgt.traceveil.core.ble.*" --tests "moe.mgt.traceveil.ui.dashboard.*" --console=plain` → `BUILD SUCCESSFUL`；`DisplayBrightnessTest` 8/8、`DashboardBrightnessTest` 2/2、既有 `DashboardLogicTest` 15/15，全部 0 failures / 0 errors / 0 skipped（合计 25）。

## 偏差与限制

- 未改固件、未连接任何真实 BLE 设备或物理手机，未写追踪器；未在模拟器上做实机 UI/真机亮度切换验证，仅完成编译与 JVM 单测。
- 图标采用 Material Rounded 映射（iOS SF Symbols 无逐一对应关系），标题/短标签/hint/顺序与 iOS 对齐。
- iOS 自动亮度/息屏渐暗等实际显示行为由固件实现；App 仅提供模式查询/切换与状态展示。缺少 bit7 的旧固件隐藏分区且不发起 `0x0E/0x0F` 请求。
- 未修改其他文档、Gradle 配置或依赖。
