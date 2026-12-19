# Traceveil iOS 界面与交互对等规格（Android · Jetpack Compose / Material 3 Expressive）

> 分析范围：`tree-239c08dd90f5d843` 的 `recon` 任务；工作区 `C:\Users\mgt\Desktop\proj\gps_tracker\.agents\worktrees\feat\android-traceveil`，分支 `feat/android-traceveil`。
> 依据：完整阅读 `ios/Traceveil/TraceveilApp.swift`、`Views/RootTabView.swift`、`Views/Components/*.swift` 及 `Views/` 下全部 10 个视图文件；为核对动作语义、颜色与离线行为，补读 `Core/BleManager.swift`、`BleMux.swift`、`CloudAuthManager.swift`、`CloudSyncStore.swift`、`CoordTransform.swift`、`EpoCodec.swift`、`FindMyKeyStore.swift`、`LocalTrackStore.swift`、`NmeaParser.swift`、`RustEtlBridge.swift`。
> 引用约定：文中 `ios/Traceveil/...swift:12-34` 均指分支内相对路径与 1-based 闭区间的源码行号；`Core` 引用只用于解释视图调用的真实行为。

---

## 0. 先看结论：最容易做错的 12 件事

1. **只有 4 个根 Tab，顺序固定**：设备(0) → 探索(1) → 同步(2) → 工具(3)。`同步` 实际是文件/轨迹管理页 `FilesView`，不是云端同步仪表盘；Cloudflare Access 登录在 `工具` 页。`ios/Traceveil/Views/RootTabView.swift:16-48`
2. **GNSS 信号页不是独立 Tab，也不在 Tools 里**。它嵌在「设备」Tab 的 `DeviceHubView`，由顶部「概览 / GNSS 信号」分段控件切换。`ios/Traceveil/Views/DeviceHubView.swift:7-41`
3. **「同步」→「本机离线」卡片可以跳到「探索」回放**：回调把 `StoredTrackRecord` 写入 Root 的 `pendingLocalReplay` 并 `selectedTab = 1`；探索页在 `onAppear`/`onChange` 中消费一次并清空。`RootTabView.swift:34-37`、`ExploreMapView.swift:327-340`
4. **未登录时探索页并不空白**：地图、迷雾/足迹/轨迹切换与抽屉仍可用；只是抽屉头部换成登录引导，长按空查询报未登录，且没有云轨迹可列。点「去登录」才 `selectedTab = 3`。`ExploreMapView.swift:24-28,652-703,1257-1275`
5. **探索页默认是「迷雾」模式 + mini 抽屉 + 8× 回放速度**；三 Detent 抽屉不是普通可折叠 BottomSheet，有固定 mini/medium/expanded 高度、橡皮筋拖拽与列表渐显。`ExploreMapView.swift:119-132,640-676,1278-1386`
6. **「设备 Flash」和「本机离线」是两个数据源**；下载成功后自动切到「本机离线」，保存在设备的轨迹默认标记为未入库；已入库后可再次「重新入库」。`FilesView.swift:11-17,114-119,432-448`
7. **删除类动作几乎都没有二次确认**：设备文件右滑直接删、本机缓存菜单直接删、退出云端登录直接退出；**唯一确认弹窗**是 Find My 写入设备的新密钥确认。`FilesView.swift:224-230,294-307`、`ToolsView.swift:52-61,147-152`
8. **A-GNSS 卡片在断开连接时也显示**，但此时走 EPO 版式且按钮全部禁用；L76K/CASIC 专用版式只在「已连接且不具备 LC76G EPO 能力」时出现。`DashboardView.swift:47-59`、`DeviceHubView.swift:75-77,129-170`
9. **坐标纠偏只影响显示**：GPZ / GPX / GPSL0 原始数据始终 WGS-84；默认 `auto` 仅中国粗框内做 WGS84→GCJ-02；`forceOn` 忽略边界强制转；`off` 原始显示。`CoordTransform.swift:6-7,105-124`
10. **离线不等于完整离线底图**：源码明确离线缓存的是云端 bootstrap（轨迹元数据/统计/行政区）、`global-fog.bin`、轨迹 gpsl0 以及 Z0–Z10 行政区 MVT；普通底图由 MapKit 自带缓存策略控制，iOS 代码没有底图离线包。Android 需要额外决定底图离线方案。`CloudSyncStore.swift:83-105,121-141,517-584`、`FogMapRepresentable.swift:565-593`
11. **主题并非全动态色**：五个品牌色是源码硬编码 RGB；卡片表面与文字主次色是 iOS 动态语义色，没有在仓库里固定 hex。Android 应保留固定品牌色 + 自定义明/暗 surface token，不要用 Material You 动态取色替换掉品牌色。
12. **工具页只有三张卡**：云端同步、Apple Find My、蓝牙通信日志。设备唤醒 / Keep-Alive / 导航 Profile / A-GNSS 都不在 Tools Tab。`ToolsView.swift:16-25`

---

## 1. 应用外壳与全局状态

### 1.1 App 入口与依赖

- `TraceveilApp` 创建并注入 4 个 `@StateObject`：`BleManager`、`LocalTrackStore`、`CloudAuthManager`、`CloudSyncStore(auth:)`；唯一窗口直接挂 `RootTabView`。无登录门禁、无引导页、无启动时路由判断。`ios/Traceveil/TraceveilApp.swift:3-24`
- 应用显示名 `Traceveil`，开发区域 `zh_CN`；iPhone 仅竖屏，iPad 支持竖屏+左右横屏；`UIFileSharingEnabled` 与 `LSSupportsOpeningDocumentsInPlace` 为真（下载到 Documents 的原始文件/GPX 可在系统「文件」访问）。`ios/Traceveil/Info.plist:4-8,25-28,48-57`
- 无自定义 URL Scheme / 深链路由；云 OAuth 的 `http://localhost:<port>/callback` 由应用内 loopback socket 接收，不经过系统深链。

### 1.2 四个根 Tab

| tag | 标题 | SF Symbol | 根视图 | 备注 |
|---:|---|---|---|---|
| 0 | 设备 | `antenna.radiowaves.left.and.right` | `DeviceHubView(showDevicePicker:)` | 默认选中 tab；内部再分「概览 / GNSS 信号」 |
| 1 | 探索 | `map.fill` | `ExploreMapView(showDevicePicker:pendingLocalReplay:onNavigateToCloudLogin:)` | 地图全屏 + 浮层控件 + 底部抽屉 |
| 2 | 同步 | `arrow.triangle.2.circlepath.circle.fill` | `FilesView(showDevicePicker:onPreviewInExplore:)` | 标题「同步与轨迹」 |
| 3 | 工具 | `wrench.and.screwdriver.fill` | `ToolsView(showDevicePicker:)` | 标题「工具与云端」 |

来源：`RootTabView.swift:10-48`。TabView 全局 tint 为 `TVTheme.sky`（`:49`）。**无数字角标**；`同步` 图标是圆圈内双箭头，不要误当作普通 `sync`。

### 1.3 全局 Sheet

- `RootTabView` 持有 `showDevicePicker`，4 个页面共用同一 Bool；设备页与 GNSS 页右上角的 `ConnectionPillButton`、Files 顶部按钮、Explore 顶部 BLE 药丸、Tools 顶部按钮都可把它置真。
- Sheet 内容 `DevicePickerSheet()`，使用 `.presentationDetents([.medium, .large])` 与 `.presentationDragIndicator(.visible)`。`RootTabView.swift:50-54`
- Android 对应：`ModalBottomSheet(sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = false))`，保留可拖到半屏/全屏及拖拽条；或单独的 `DevicePickerDialog` 全屏/半屏自适应。

### 1.4 跨页跳转与待办回放

```
FilesView「本机离线」点预览
  → Root.pendingLocalReplay = record; selectedTab = 1
  → ExploreMapView.onAppear 或 onChange(pendingLocalReplay)
      → 清空 pendingLocalReplay（消费一次）
      → selectLocalTrack(record)（读 raw 文件、解码、fit 相机、展开播放条）

ExploreView 未登录抽屉「去登录」
  → Root.selectedTab = 3（进入 Tools 的云端同步卡）
```

依据：`RootTabView.swift:13,23-37`、`ExploreMapView.swift:327-340`、`FilesView.swift:315-333`。

### 1.5 生命周期、遥测与云端刷新

- `RootTabView.onAppear`：`ble.updateTelemetryDemand(appInForeground: scenePhase != .background, liveTabVisible: selectedTab == 0 || selectedTab == 1)`；若已登录且尚未执行过，只做一次 `cloudSync.refreshFromCloud(trackStore:)`；并 `refreshEpoCacheIfNeeded()`。`RootTabView.swift:55-65`
- `scenePhase == .active`：`updateTelemetryDemand(appInForeground:true, force:true)`、刷新 EPO、`ble.handleForegroundResumeAgnssCheck()`。`.background`：`updateTelemetryDemand(appInForeground:false)`。`.inactive` 忽略。`RootTabView.swift:66-79`
- `selectedTab` 改变：仅 `selectedTab == 0 || selectedTab == 1` 时 `liveTabVisible=true`；即只有「设备/探索」保持 1 Hz SysInfo + NMEA，同步与工具页以及后台都降为 0 以省电。`RootTabView.swift:80-82`；`BleManager.swift:520-612`。
- Explore 离开时只 `stopPlayback()`，不清除选中轨迹；返回后保留选中态/播放位置（回放进度不继续）。`ExploreMapView.swift:346-348,1251-1255`
- Android 对应：用 `LifecycleEventObserver`/`ProcessLifecycleOwner` 观察 `ON_START/ON_STOP/ON_RESUME/ON_PAUSE`，选中 Tab 用 `StateFlow`；第一次云刷新用幂等 `AtomicBoolean`/`savedStateHandle`；EPO 刷新在应用层协程调用。后台不要用 Compose 重组驱动 BLE 遥测开关。

### 1.6 视图侧持久化键（迁移时保持语义）

| 键 | 默认 | 用途 / 位置 |
|---|---|---|
| `traceveil.keepAlive.customMin` | `180` | 自定义保活分钟；`DashboardView.swift:12` |
| `traceveil.picker.showAllNus` | `false` | 设备选择器是否显示非 MGT 的 NUS 设备；`DevicePickerSheet.swift:7` |
| `traceveil.autoReconnect` | `true` | 启动/回前台自动重连；`BleManager.swift:122-124,240` |
| `traceveil.map.gcjMode` | `auto` | 纠偏模式；`ExploreMapView.swift:113`、`MapViews.swift:14,86,406` |
| `traceveil.map.style` | `standard` | 底图样式；`ExploreMapView.swift:114`、`MapViews.swift:15,87,407` |
| `traceveil.fog.style` | `dark(0)` | 精细迷雾主题；`ExploreMapView.swift:115` |
| `traceveil.fog.lodPref` | `hybrid` | 迷雾分级策略；`ExploreMapView.swift:116` |
| `traceveil.fog.opacity` | `215` | 不透明度原始值，UI 范围 80…245；`ExploreMapView.swift:117` |
| `traceveil.agnss.profile` | `3d` | EPO 推送周期；`DeviceHubView.swift:51`、`EpoCodec.swift:6-14` |
| `traceveil.agnss.autoRenew` | `true` | A-GNSS 自动续期；`BleManager.swift:125-127,241` |
| `traceveil.cloud.serverUrl` | 上次输入或已存凭据 URL，否则空 | Cloud 服务器地址；`CloudAuthManager.swift:400-429` |

Android 用 `DataStore<Preferences>` 或 `SharedPreferences` 同名键即可减少迁移认知成本；密钥类凭据不要放普通 SharedPreferences，使用 Android Keystore + 加密存储。

---

## 2. 视觉系统

### 2.1 品牌色（源码固定值）

`TVTheme` 定义在 `ios/Traceveil/Views/Components/Theme.swift:4-12`。SwiftUI 的 `Color(red:green:blue:)` 在 sRGB 下按 8-bit 渲染，下表 hex 是 `round(component × 255)` 的近似等价值，便于 Compose 使用；每列同时保留源码精确分量。

| Token | Swift 分量 (r,g,b) | 近似 Hex | Compose | 主要语义 |
|---|---|---|---|---|
| `emerald` | 0.06, 0.73, 0.51 | `#0FBA82` | `Color(0xFF0FBA82)` | 成功、在线、已登录、已入库、有效、高级 C/N0≥40、EPE 良、导航模式不强调 |
| `sky` | 0.05, 0.65, 0.91 | `#0DA6E8` | `Color(0xFF0DA6E8)` | 主品牌、Tab 选中、主按钮、链接、定位/搜索中、高亮、进度条、选中列表项 |
| `amber` | 0.96, 0.62, 0.04 | `#F59E0A` | `Color(0xFFF59E0A)` | 警告/待处理、Keep-Alive、中等 C/N0 30–39、即将过期、文件夹、基线/CEP95、倒计时 |
| `rose` | 0.96, 0.25, 0.37 | `#F5405E` | `Color(0xFFF5405E)` | 危险/删除/失败/过期、低 C/N0<30、低电量≤20%、漂移最新点、错误文本、中止按钮 |
| `indigo` | 0.39, 0.40, 0.95 | `#6366F2` | `Color(0xFF6366F2)` | A-GNSS、导航 Profile、功能强调、GPSL0/硬件 V1 标签、基线线、injecting 状态、空间查询标题 |

启动 AccentColor 资源另为 sRGB `(0.055, 0.647, 0.914)`，约 `#0EA5E9`；仅启动屏图标着色，不用于页面控件；`ios/Traceveil/Assets.xcassets/AccentColor.colorset/Contents.json:1-19`。

### 2.2 动态语义色与表面

- `surface = Color(.secondarySystemGroupedBackground)`，`groupedBg = Color(.systemGroupedBackground)`。`Theme.swift:11-12`。仓库没有硬编码其 hex；iOS 浅色约为 group `#F2F2F7` / card `#FFFFFF`，深色约为 group `#000000` / card `#1C1C1E`（系统值，供对齐观感，不是源码保证）。
- `Color.primary` / `.secondary` / `.tertiary` 用于正文、辅助说明、弱提示；透明度叠层反复出现：`primary.opacity(0.04/0.05/0.06/0.07/0.08)` 作为弱填充、`0.06/0.08` 1dp 描边、`secondary.opacity(0.18–0.38)` 图表线/拖拽柄。
- 地图浮层与抽屉使用系统材质：`.ultraThinMaterial`（顶部胶囊、图标圆钮、徽章）、`.regularMaterial`（底部抽屉、实时地图 HUD、圆角条）；它们会随壁纸/明暗模糊取色。Compose：M3 `surfaceContainer` 叠透明度，或 Android 12+ `Modifier.blur`/RenderEffect 自绘玻璃；不要硬套纯灰。
- 无 `.preferredColorScheme` 强制，跟随系统浅/深色；`TrackMiniMapPreview` 会把 `colorScheme` 编入缓存键并传给 snapshot trait。`MapViews.swift:405,414-416,482`。
- 建议 Compose `ColorScheme`：`background=groupedBg`、`surface=card`、`onSurface=primary`、`onSurfaceVariant=secondary`、`outline=onSurface.copy(alpha=.06f)`；固定 `TraceveilColors` 扩展携带上表五色和状态函数；默认关闭 `dynamicColor`。

### 2.3 状态色规则（必须逐条对齐）

| 规则 | 判定与颜色 | 源码 |
|---|---|---|
| C/N0 着色 `cn0Color(Int?)` | `nil` 或 `<=0` → `.secondary`；`>=40` → emerald；`30…39` → amber；`<30` → rose | `Theme.swift:14-19` |
| GPS 状态 `gpsStateColor` | `.trackingFixed` emerald；`.searching` sky；`.agnssProcessing` indigo；`.analyzingStillness` amber；`.idleOff` secondary；`.initializing` amber | `Theme.swift:21-30` |
| 状态文案（Core） | initializing「初始化」、searching「搜星中」、idleOff「休眠待机」、trackingFixed「定位追踪」、analyzingStillness「静止检测」、agnssProcessing「星历注入」 | `BleMux.swift:202-231` |
| RSSI 条数 | `>= -60` 4 格；`>= -72` 3 格；`>= -85` 2 格；否则 1 格。每格 3×高(5,8,11,14)、间距 2、圆角 1，亮格 emerald，暗格 secondary 25% | `TelemetryCards.swift:92-110` |
| EPE 质量色 | `nil` secondary；`<=5 m` emerald；`<=20 m` amber；`>20 m` rose | `GnssSignalView.swift:249-254` |
| EPE 质量文案 | `<=3`「极佳」；`<=8`「良好」；`<=20`「一般」；否则「漂移较大」 | `GnssSignalView.swift:261-266` |
| 区域热度色 | `>=0.75` emerald；`>=0.45` sky；`>=0.2` amber；否则 indigo | `ExploreMapView.swift:1060-1065` |
| 电量颜色 | `<=20` rose；`<=45` amber；否则 emerald | `DashboardView.swift:228-239` |
| 星座色（Core） | GPS `(0.23,0.51,0.96)`≈`#3B82F5`；BDS `(0.96,0.25,0.37)`≈`#F5405E`；GAL `(0.96,0.62,0.04)`≈`#F59E0A`；GLO `(0.06,0.73,0.51)`≈`#0FBA82`；QZSS `(0.55,0.36,0.96)`≈`#8C5CF5`；SBAS `(0.02,0.71,0.83)`≈`#05B5D4` | `NmeaParser.swift:38-47` |

### 2.4 字体层级

SwiftUI 文本样式是动态字体（随系统字号缩放）；下表「默认 pt」为 iOS 标准语义尺寸，不是仓库常量。Compose 用 `sp` 对应，沿用语义层级同时允许 `fontScale`。

| Token / 用途 | Swift 修饰 | 默认尺寸 / 字重 / 设计 | 例子 |
|---|---|---|---|
| 导航大标题 | `.navigationTitle` 默认 | Large Title 34pt bold；Sheet 用 inline（约 17pt semibold） | 「追踪器」「同步与轨迹」 |
| 仪表盘核心速度 | `.system(size: 52, weight: .bold, design: .rounded)` + `.monospacedDigit()` | 52pt bold rounded、等宽数字 | `connectedHeroCard` 速度值 `DashboardView.swift:178-190` |
| 仪表盘时钟 | `.system(size: 44, weight: .bold, design: .rounded)` + 等宽数字 | 44pt bold rounded | 无定位/无速度时回退 `--:--:--` |
| 卡片标题 | `.headline`（17pt semibold）或 `.subheadline.weight(.semibold)`（15pt） | 17/15pt semibold | 卡片、分组标题 |
| 指标值 | `.system(.title3, design: .rounded).weight(.semibold)` + 等宽数字 | 约 20pt semibold rounded | `MetricTile.value`，`TelemetryCards.swift:64-68` |
| 正文强调 | `.body.weight(.semibold)` / `.subheadline.weight(.semibold)` | 17/15pt semibold | 经纬度值 body semibold monospaced |
| 说明/次要 | `.subheadline`、`.caption`、`.caption2` | 15/12/11pt regular 或 medium，secondary | 单位、描述、时间戳 |
| 等宽技术文本 | `.monospaced()` / `.monospacedDigit()` / `design: .monospaced` | 路径、坐标、UUID、NMEA、日志、时间、数字优先等宽 | 经纬度、文件列表、Raw NMEA |
| 微型徽章 | `.system(size: 10, weight: .bold/.semibold)`、`caption2` | 9–11pt；如 `本机预览` 用 9pt bold、星座标签 10pt bold、文件标签 10pt bold | 标签、地图图例 |
| 图表标注 | `.system(size: 8.5, weight: .semibold, design: .monospaced)`、8pt caption2 | 8–10pt | 卫星 PRN、罗盘 N/E/S/W、HUD 标签 |

补充：`MetricTile` 标题 `.caption.weight(.medium)`、图标 `.caption.weight(.semibold)`；`ConnectionPillButton` `.footnote.weight(.semibold)` 并允许缩至 0.75；按钮常用 `.subheadline.weight(.semibold)` / `.caption.weight(.semibold)`。Compose 建议建 `TraceveilTypography`：`displayHero` 52sp/44sp rounded bold + `fontFeatureSettings="tnum"`，`metricValue` 20sp rounded semibold + `tnum`，`cardTitle` 15–17sp semibold，`body` 17/15sp，`caption` 12/11sp，`mono` 用 `FontFamily.Monospace`。中文无圆体时西文/数字用 rounded（可打包字体），中文回退系统黑体。

### 2.5 圆角与间距

| 元素 | 圆角 | 内边距 / 间距 | 源码 |
|---|---|---|---|
| 通用 `TVCard` | 18pt continuous，1pt `primary 6%` 描边 | padding 16，全宽左对齐 | `Theme.swift:45-64` |
| 指标 `MetricTile` | 16pt，1pt 6% 描边 | h/v 12；内部 VStack spacing 6、图标标题 HStack spacing 4 | `TelemetryCards.swift:45-88` |
| Connected Hero | 22pt，1.2pt `accent 28%` 描边 | padding 18，VStack spacing 14 | `DashboardView.swift:211-221` |
| 传输进度 Banner | 16pt，1pt sky 30% | padding 14，spacing 8 | `TelemetryCards.swift:151-159` |
| 底部总抽屉 | 22pt 连续圆角（mask） | 水平外边距 10、底部 2；顶拖拽柄 38×4.5，top 9/bottom 5 | `ExploreMapView.swift:1329-1334,1372-1384` |
| 地图 HUD 胶囊/圆钮 | Capsule / Circle；地图小控件 38×38；实时地图 40×40 圆角 12 | 顶部条水平 14、顶 8；控件间距 8 | `ExploreMapView.swift:287-315,434-494`、`MapViews.swift:168-193` |
| 地图弹层 | 16pt，宽 272，padding 16，spacing 12 | fog LOD / style / opacity / 纠偏 | `ExploreMapView.swift:496-564` |
| 地图预览 | Live 预览 14pt、高 172；Track 快照/占位 12pt | 文件卡片中预览高 122 | `MapViews.swift:71-76,431-435`、`FilesView.swift:315-333` |
| 列表行/小信息块 | 10–14pt；地图列表行 12pt；抽屉播放条 14pt；tag 小胶囊/16pt | 详情见各页 | 各视图 |

全局节奏：页面水平 16、上下 12，主 `VStack(spacing: 14)`；双列指标 grid 间距 12，三列 GNSS 摘要间距 10，文件列表项间距 12，抽屉列表间距 8。常用档位可收束为 2/4/6/8/10/12/14/16/18/22；按钮高度实际数：Hero 按钮 v-padding 12、控制主按钮高 32、Profile 行 v-padding 8、保活 preset v-padding 7、文件行小按钮高 26、Tools 主按钮高 32–34。Android 用 `dp` 圆角/间距，`sp` 字体，1pt≈1dp 对等。

### 2.6 图标语义与 Material Symbols 建议

SF Symbols → Material Symbols 仅作语义映射；线性未选中/实心选中、圆角风格尽量与 Material 3 Expressive 一致，全部配中文 `contentDescription`（装饰图标 `null`）。

| 语义 | SF Symbol（源码） | Android / Material Symbols 建议 |
|---|---|---|
| 设备/传感器 Tab | `antenna.radiowaves.left.and.right` | `sensors` |
| 探索地图 Tab | `map.fill` | `map` |
| 同步 Tab | `arrow.triangle.2.circlepath.circle.fill` | `sync`（可选 `sync_alt`） |
| 工具 Tab | `wrench.and.screwdriver.fill` | `build` / `handyman` |
| 蓝牙搜索/连接状态 | `dot.radiowaves.left.and.right`、`location.north.line.fill`、`antenna.radiowaves.left.and.right.slash` | `wifi_tethering`、`near_me`、`bluetooth_disabled` |
| 刷新/重连 | `arrow.clockwise`、`arrow.triangle.2.circlepath`、`bolt.fill` | `refresh`、`sync`、`bolt` |
| 成功/失败/关闭/展开 | `checkmark.circle.fill`、`checkmark.icloud.fill`、`exclamationmark.triangle.fill`、`xmark.circle.fill`、`xmark`、`chevron.right`、`circle` | `check_circle`、`cloud_done`、`warning`、`cancel`、`close`、`chevron_right`、`radio_button_unchecked` |
| 更多菜单 | `ellipsis.circle.fill` | `more_horiz` / `more_vert` |
| 电量/卫星/海拔/温度 | `battery.25/50/100`、`antenna.radiowaves.left.and.right`、`mountain.2.fill`、`thermometer.medium` | `battery_…`、`satellite_alt`、`landscape`、`thermostat` |
| 静止/运动/GPS 唤醒 | `moon.zzz.fill`、`figure.walk`、`sun.max.fill`、`timer`、`stop.circle.fill`、`slider.horizontal.3` | `bedtime`、`directions_walk`、`wb_sunny`、`timer`、`stop_circle`、`tune` |
| 导航模式 | `car.fill`、`figure.walk`、`airplane` | `directions_car`、`directions_walk`、`flight` |
| 云端/登录/凭据 | `icloud.and.arrow.up.fill`、`icloud.slash`、`arrow.clockwise.icloud`、`checkmark.icloud.fill`、`lock.shield.fill`、`person.crop.circle.badge.checkmark` | `cloud_upload`、`cloud_off`、`cloud_sync`、`cloud_done`、`admin_panel_settings`、`account_circle` |
| 复制/导出/分享/删除 | `doc.on.doc`、`square.and.arrow.up`、`doc`、`trash` | `content_copy`、`ios_share`/`share`、`description`、`delete` |
| 文件夹/轨迹/文件 | `folder.fill`、`point.topleft.down.curvedto.point.bottomright.up.fill`、`doc.fill`、`tray`、`externaldrive.badge.wifi` | `folder`、`route`、`draft`、`inbox`、`storage` |
| 下载/上传/入库/返回 | `arrow.down.circle.fill`、`arrow.up.circle.fill`、`arrow.up.doc`、`arrow.down.doc`、`arrow.uturn.left`、`play.circle.fill` | `download`、`upload`、`file_upload`、`file_download`、`undo`、`play_circle` |
| 地图模式/图层 | `cloud.fog.fill`、`globe.asia.australia.fill`、`slider.horizontal.3`、`arrow.up.left.and.arrow.down.right`、`location.fill`、`magnifyingglass` | `foggy`/`cloud`、`public`、`tune`、`zoom_out_map`、`my_location`、`search` |
| 回放/定位/数据 | `play.fill`、`pause.fill`、`speedometer`、`road.lanes`、`clock`、`chart.bar.fill`、`scope`、`target`、`sparkles`、`viewfinder`、`waveform.path.ecg`、`bookmark`/`bookmark.fill` | `play_arrow`、`pause`、`speed`、`route`、`schedule`、`bar_chart`、`gps_fixed`、`my_location`、`auto_awesome`、`center_focus_strong`、`monitoring`、`bookmark`/`bookmark_added` |
| Find My/日志 | `airtag.radiowaves.forward.fill`、`key.fill`、`terminal.fill` | `track_changes`/`sensors`、`key`、`terminal` |
| A-GNSS | `sparkles.tv.fill`、`bolt.horizontal.circle.fill` | `auto_awesome`、`bolt` |

星座符号（圆/菱/圆角方/三角/六边/圆+十字）是 `Canvas` 自绘，不是 SF Symbol 字体图标；Android 同样用 `Canvas` 绘制以保持色盲友好区分。`GnssSignalView.swift:694-866`。

### 2.7 动效与触感

- 触感三档：`hapticLight()` = `UIImpactFeedbackGenerator(style:.light)`；`hapticSuccess()` / `hapticError()` = `UINotificationFeedbackGenerator` 的 `.success/.error`。`Theme.swift:32-42`。几乎所有显式触发按钮先 light；异步任务成功 success、失败 error；大量系统控件（Toggle、TextField、Slider、Picker、Sheet 拖动）不额外加触感。Android 用 `LocalHapticFeedback`（`TextHandleMove`/`Confirm`/`Reject` 或 `View.performHapticFeedback(CONFIRM/REJECT)`），把业务层「轻/成功/失败」封装成可替换接口。
- 显式动画：
  - Explore 模式胶囊切换 `withAnimation(.spring(response:0.28, dampingFraction:0.82))`，并 `hapticLight()`；切到足迹且抽屉 mini 时同一动画内升到 medium。`ExploreMapView.swift:353-381`
  - 三 Detent 抽屉点击/吸附 `spring(response:0.34,dampingFraction:0.86)`；拖动时 0.22 橡皮筋；展开内容 `opacity` 由抬起 12…68pt 线性从 0→1，`allowsHitTesting(expandProgress > 0.5)`，拖动期间不卸载列表。`ExploreMapView.swift:1318-1380`
  - 选云轨迹若抽屉 expanded 则 `spring(.3,.85)` 收至 mini；选本地轨迹 `spring(.3,.86)` 收至 mini；清空间查询用默认 `withAnimation`。`ExploreMapView.swift:1114-1175,575-580`
  - 空间查询 Banner 声明 `.transition(.move(edge:.top).combined(with:.opacity))`，但出现只由状态赋值驱动（未包裹动画），移除在 `withAnimation` 内。`ExploreMapView.swift:307-310,575-580`
  - 实时地图 `recenter(animated:true)`：`withAnimation(.easeInOut(duration:0.35))` 改相机；初始/切换纠偏立即跳转。`MapViews.swift:331-345`
  - MapKit 相机命令一律 `setRegion(_:animated:true)`；同一 `MapCameraRequest.token` 只消费一次。`FogMapRepresentable.swift:7-54,831-835`
  - 回放 50 ms tick，每次 `playbackIndex += max(1, playbackSpeed)`；速度档 1×/8×/32× → 约 20/160/640 点/秒名义推进；结束停在最后一点。`ExploreMapView.swift:1221-1255`
  - TTFF 计时用 `TimelineView(.periodic(from:start, by:0.5))`，约每 0.5 s 刷新 `TTFF %.0fs…`。`GnssSignalView.swift:122-131`
- Android 建 `TraceveilMotion`：Expressive 主题下优先 `MotionScheme.expressive()`；抽屉/模式切换用 `spring(dampingRatio=.86f, stiffness=…)` 近似上值；进度/图表用原生 `Canvas` 实时跟随 State，不要为每帧重组页面。原生系统 Sheet 过渡交 `ModalBottomSheet`。

### 2.8 格式化规则（`Theme.swift:67-107`）

| 函数 | 规则（注意边界） |
|---|---|
| `distance(meters)` | `>=1000` → `%.2f km`；否则 `%.0f m` |
| `duration(UInt32 secs)` | h>0 → `%dh %02dm`（不显示秒）；否则 m>0 → `%dm %02ds`；否则 `%ds` |
| `countdown(UInt32 secs)` | h>0 → `%d:%02d:%02d`；否则 `%02d:%02d` |
| `bytes(count)` | `ByteCountFormatter` `.file` 风格（iOS：1000 进制、本地化单位，如 `1.2 MB`；Android 的 `Formatter.formatShortFileSize` 常为 1024 进制，若要求数值对等应自写十进制 formatter） |
| `speedRate(bps)` | `>=1024` → `%.1f KB/s`；否则 `%.0f B/s`；**不会升级为 MB/s** |
| `compassDirection(Float deg)` | 八方位 `N, NE, E, SE, S, SW, W, NW`；索引 `Int(((deg+22.5) mod 360)/45)` 并夹到 0…7 |

日期/时间：`sysInfo.formattedLocalTime` 为设备 UTC 时间转系统本地时区 `HH:mm:ss`；无效返回 `--:--:--`；`formattedLocalDate` `yyyy-MM-dd`，无效 `----/--/--`。仪表盘「实时 · HH:mm:ss」由 Swift `Date.formatted(date:.omitted, time:.standard)`；文件下载时间 `.abbreviated/.shortened`；Epoch 等用系统 locale。Android 对等用 `java.time` + 系统时区，格式模式显式固定，避免随机随 locale 产生不同标点。

---

## 3. 共享组件（`Views/Components/TelemetryCards.swift`）

| 组件 | 结构 / 尺寸 | 状态与动作 | 行号 |
|---|---|---|---|
| `ConnectionPillButton` | HStack spacing 6：8pt 圆点 + 文本 footnote semibold，单行最少缩至 0.75，整体着 `dotColor` | `.connected(name)` 显示设备名、点 emerald；`.scanning`「扫描中」、`.connecting`「连接中」、`.handshaking`「握手中」均 amber；`.disconnected`「连接设备」secondary。点击触发 `showDevicePicker` | 5–41 |
| `MetricTile` | 通用指标卡；见 §2.5；标题 + 图标、值、可选 detail（nil 时用空格占位保持同高，opacity 0） | 纯展示；无点击 | 45–88 |
| `RssiBars` | 4 条 3pt 宽竖条，底部对齐间距 2 | 按 `rssi` 阈值点亮 emerald；其余 secondary 25% | 92–110 |
| `TransferProgressBanner` | 圆角 16、内边距 14、spacing 8；第一行 `arrow.up.arrow.down.circle.fill` sky + `progress.label` subheadline semibold 单行 + 速率 caption 等宽 secondary + 可选「中止」caption semibold rose；第二行 Linear Progress 着色 sky；第三行 `已完成 / 总量` caption2 secondary 与右对齐 `Int(round(fraction×100))%` sky semibold | `fraction = total>0 ? min(1, done/total) : 0`；`onAbort` 可选；无内建取消确认 | 115–161 |
| `TrackMiniCanvas` | 轨迹离线占位图：留白 8，经度按中纬 `cos` 压缩，等比居中，y 轴反向；2.2pt 圆头/圆角线，颜色从左上 sky 渐变到右下 emerald；起点 sky 直径 6，终点 emerald 7；背景 `primary 4%` 圆角 12 | 点数 `<2` 直接空白；纯 Compose Canvas 可完全复刻，不依赖地图 | 165–224 |

其余共享型组件位于页面文件但跨页使用：`LiveMiniMapPreview` / `LiveTrackerMapSheet` / `TrackMiniMapPreview`（`MapViews.swift`）、`DeviceAgnssCard`（`DeviceHubView.swift`）、`SkyPlotCanvas`/`ConstellationGlyphView`（`GnssSignalView.swift`）。

---

## 4. 「设备」Tab

### 4.1 `DeviceHubView` 外壳

- `NavigationStack` 内 `VStack(spacing:0)`：顶部分段 `Picker("设备视图")`，选项仅「概览」「GNSS 信号」，默认「概览」；分段水平边距 16、上下 10、背景 groupedBg。`DeviceHubView.swift:3-32`
- 标题随子页变：概览 → `navigationTitle("追踪器")`；GNSS → `"GNSS 信号"`。右上始终 `ConnectionPillButton`。`DeviceHubView.swift:33-41`
- `subTab == .overview` 渲染 `DashboardView(embeddedInHub:true)`；否则 `GnssSignalView(sky: ble.skyModel, embeddedInHub:true)`。嵌入时两子页都不再创建自己的 NavigationStack/标题/右上按钮，也不重复注册 ConnectionPill。`DeviceHubView.swift:27-31`、`DashboardView.swift:14-35`、`GnssSignalView.swift:52-68`
- Android：`DeviceHubScreen` 用 `Scaffold(topBar=TopAppBar(title, actions={ConnectionPill}))`；内容列顶部放 `SingleChoiceSegmentedButtonRow`，下面按状态显示 `DeviceOverviewScreen` 或 `GnssSignalPane`。不要为两者各建一个底部 Tab。

### 4.2 概览滚动骨架与状态分支

`DashboardView` 整体 `ScrollView > VStack(spacing:14)`，水平 16、上下 12，背景 groupedBg。子项顺序严格：`DashboardView.swift:38-65`

1. 若 `ble.activeDownloadProgress != nil`：最顶 `TransferProgressBanner`，中止调用 `ble.abortDownload()`（**只有下载有进度 banner，没有上传进度 banner**）。
2. 若 `!ble.phase.isConnected`：`disconnectedHero` + `DeviceAgnssCard`。
3. 若已连接：`connectedHeroCard` → `telemetryGrid` → `coordinatesCard` → `quickControlsCard` → `DeviceAgnssCard` → 若 `helloInfo != nil` 则 `capabilitiesFooter`。

#### 4.2.1 未连接 Hero（`DashboardView.swift:69-125`）

- 圆形容器 78×78，sky 12% 填充 + sky 28% 1.5pt 描边，中心 `dot.radiowaves.left.and.right` 32pt medium sky。
- 标题 `.title3.bold`：`ble.phase == .disconnected ? "未连接到追踪器" : ble.phase.displayText`（扫描/连接中/握手中会显示对应带省略号的阶段文案，见 `BleManager.swift:66-74`）。
- 副标题 subheadline secondary 居中：「纯本地离线控制台 · 直接通过 CoreBluetooth 连接设备，无需网络即可查看状态、诊断信号与导出 GPX」。
- 按钮行 spacing 10：若 `ble.hasRememberedDevice`，左侧「重连」`bolt.fill`，borderedProminent sky，点击 light + `ble.reconnectLastDevice()`；右侧「扫描附近设备」`magnifyingglass`，bordered，点击 light + 打开设备选择器。两按钮等宽、v-padding 12、subheadline semibold、单行缩至 0.85。
- 即使正在 scanning/connecting，该卡片仍显示；按钮不因非 disconnected 禁用。

#### 4.2.2 已连接 Hero（`DashboardView.swift:129-222`）

- 容器：圆角 22，padding 18，表面 `TVTheme.surface`，描边 `accent.opacity(0.28)` 1.2pt，`accent = gpsStateColor(info?.gpsState ?? .initializing)`。
- 顶行：
  - GPS 状态胶囊：9pt 色点 + `gpsState.label` subheadline semibold，着 accent，胶囊底 accent 15%。
  - 若 `sysInfo`：`info.isStationary ? "静止" : "运动中"`，图标 `moon.zzz.fill` / `figure.walk`，caption medium secondary，primary 6% 胶囊。
  - 若 `ble.hardwareRevisionBadge` 非空：caption2 semibold 胶囊；V2 系列 sky / V1 系列 indigo，底色对应 12%。Core 值：有 boardV2 + lc76gEpo → `V2 · LC76G`；boardV2 无 → `V2`；否则 `V1 · L76K`。`BleManager.swift:96-110`
  - Spacer；若 `info.keepAliveRemainingS > 0`：timer 图标 + countdown，caption semibold 等宽 amber，amber 15% 胶囊。
- 主数据行基线对齐 spacing 8：
  - 若 `info.locationValid`：`max(0, speed)` 用 52pt bold rounded 等宽数字，后跟 `km/h` headline medium secondary。
  - 否则：`info?.formattedLocalTime ?? "--:--:--"` 用 44pt bold rounded 等宽数字（无单位）。
  - Spacer；右侧 VStack trailing spacing 4：有效定位时第一行 `"<罗盘八方位> <Int(course.rounded())>°"` subheadline semibold 等宽，第二行本地时间 caption 等宽 secondary；无效定位时 `formattedLocalDate ?? "等待时钟同步"` caption 等宽 secondary。
  - 若 `ble.lastSysInfoAt`：`"实时 · \(updated.formatted(date:.omitted, time:.standard))"` caption2 等宽 tertiary。
- 空值规则：`sysInfo == nil` 时 `state` 默认 initializing，主值 `--:--:--`，右侧「等待时钟同步」，不显示静止/电量等 pill。

#### 4.2.3 Telemetry Grid（`DashboardView.swift:226-267`）

`LazyVGrid` 两列等宽、水平/垂直间距 12，顺序固定：

1. **电池电量**：`batteryPercent` 转 Int；`<=20` rose、`<=45` amber、否则 emerald。图标 `<=20 → battery.25`、`<=60 → battery.50`、否则 `battery.100`。值 `"\(batPct)%"` 或 `--`；detail `"%.2f V"` 或 nil。
2. **卫星 / 精度**：图标 `antenna.radiowaves.left.and.right` sky。值 `"\(satellites) 颗"` 或 `--`；detail 优先 `skyModel.lastEpe -> "±%.1f m"`（`epe2dM`）；否则若有 `info`：`hdop < 99 ? "HDOP %.1f" : "HDOP --"`；两者都无则 nil。
3. **海拔高度**：图标 `mountain.2.fill` indigo。仅 `locationValid == true` 显示 `"%.1f m"`，否则 `--`；detail：`pressurePa` 有限且 `>1000` → `"%.1f hPa"`（`pressurePa / 100`），否则「GNSS 椭球高」。
4. **板载温度**：图标 `thermometer.medium` amber。值 `temperatureC` 有限 ? `"%.1f °C"` : `--`；detail：`isStationary == true ? "IMU 静止" : "IMU 活跃"`（info nil 时仍显示「IMU 活跃」）。

#### 4.2.4 实时坐标卡（`DashboardView.swift:271-335`）

- 标题行：`location.fill` +「实时坐标」subheadline semibold emerald；右侧仅 `locationValid` 时显示小号 bordered「复制」`doc.on.doc`。
- 复制动作：把 `"%.6f, %.6f"`（纬度, 经度，原始 WGS-84）写入剪贴板，`hapticSuccess()`，`actionFeedback = "已复制坐标 \(text)"`。注意：该反馈文本在 quickControlsCard 顶部显示（状态在父视图），不在坐标卡内。
- 有效定位：整块 `LiveMiniMapPreview` 可点，light 后 `showLiveMap=true` 弹出 `LiveTrackerMapSheet()`；下方 HStack：左 VStack 标题 caption2 secondary「纬度 LAT (WGS-84)」+ 值 `%.6f°` body semibold monospaced；右 VStack trailing「经度 LON」+ `%.6f°`。经纬度显示的是未纠偏原始值。
- 无效定位：仅 caption secondary「尚未获取有效定位（可在「信号」页查看实时卫星信噪比与天空图）」，无地图、无复制按钮。
- `showLiveMap` 是 `DashboardView` 外层的 `.sheet`，内容自带 `NavigationStack`（iOS 页面 Sheet，接近全高但不是 `fullScreenCover`）；Android 可用全屏 Dialog 或独立 route 模拟。

#### 4.2.5 设备控制卡（`DashboardView.swift:337-606`）

标题行：`bolt.circle.fill` +「设备控制」subheadline semibold sky；右侧若 `busyAction != nil` 显示小 spinner + 当前 busy 文案 caption2 secondary，否则若有 `actionFeedback` 显示 caption2 medium，颜色错误 rose / 普通 emerald，单行。

`runControl(label, work)` 统一行为（`:589-606`）：先 light，置 `busyAction=label`、清错误；异步完成后成功 `hapticSuccess()` + emerald 结果，抛错 `hapticError()` + rose `localizedDescription`；最后清空 busy。所有控制按钮在 `busyAction != nil` 时禁用。同一时刻只一个控制请求。

1. **立即唤醒 GPS**：`sun.max.fill`，borderedProminent emerald，等宽全宽高 32，subheadline semibold。`runControl("唤醒中…")` → `try await ble.triggerGpsWakeup()`，随后 `try? await ble.fetchSysInfo()`，成功文本「已唤醒 GPS」。
2. **刷新**：仅图标 `arrow.clockwise`，bordered 32×32；`runControl("刷新中…")` → `_ = try await ble.fetchSysInfo()`，成功「状态已刷新」。
3. **导航模式（仅 `helloInfo?.capabilities.contains(.trackProfile)`）**：上方 Divider，标题 `ble.trackProfile?.icon ?? "slider.horizontal.3"` +「导航模式 (Profile)」caption semibold indigo，右侧显示当前 `cur.title` caption2 semibold indigo。按钮顺序固定 **步行(.walk) → 驾车/高铁(.auto) → 飞行(.flight)**；每个按钮 icon + `shortTitle`，等宽、垂直 padding 8；选中者 indigo 底白字，未选中 `Color.primary.opacity(0.08)` 底 primary 字，均 borderedProminent 样式；选中项点击直接 return。切换调 `runControl("切换模式…") { try await ble.setTrackProfile(profile) }`，返回「已切换为\(applied.title)」；下方显示当前 `cur.hint` caption2 secondary。见 `DashboardView.swift:406-456`，Core 文案见 `BleMux.swift:67-105`：
   - 步行：title「步行」，short「步行」，icon `figure.walk`，hint「步行/徒步模式 · 严格精度门限，适合慢速移动」
   - 驾车/高铁：title「驾车 / 高铁」，short「驾车·高铁」，icon `car.fill`，hint「通用/高铁模式 · 支持最高 400 km/h，静止 60s 休眠」
   - 飞行：title「飞行」，short「飞行」，icon `airplane`，hint「航空高动态模式 · 支持 1200 km/h，放宽窗边精度且禁 ALP」
4. **Keep-Alive 强制保活**：上方 Divider。标题 `timer` +「Keep-Alive 强制保活」caption semibold，激活 amber / 未激活 secondary；右侧激活显示 amber 胶囊「剩余 \(countdown(remainingS))」caption bold 等宽，否则 caption2 secondary「未开启」。
   - 激活时出现 destructive bordered rose 全宽按钮「关闭 Keep-Alive」`stop.circle.fill`，点击 `applyKeepAlive(minutes:0)`。
   - 预设网格 3 列、水平/垂直间距 8：`30 分(30)`、`1 小时(60)`、`2 小时(120)`、`4 小时(240)`、`8 小时(480)`、`12 小时(720)`；每个是 bordered amber 胶囊/小按钮，垂直 padding 7，caption semibold。点击即以对应分钟 `applyKeepAlive`。
   - 自定义行：圆角 10、primary 4% 底、水平 10/垂直 6；`Stepper` 绑定本地持久化 `180`，范围 `15...720`、步长 15；标签「自定义 \(formatMinutesLabel(n))」caption medium 等宽 secondary；右侧 borderedProminent amber 小按钮「启用」，点击 `applyKeepAlive(minutes: UInt16(max(1,min(720, custom))))`。
   - `formatMinutesLabel`：`>=60 && %60==0` →「N 小时」；`>60` →「Nh Mm」；否则「N 分钟」。`applyKeepAlive` 的 busy 文案为「设置保活…」；Core `setGpsKeepAlive` 实际夹到最大 1092 分钟（UI 最大 720）；minutes==0 成功文本「已关闭 Keep-Alive」；开启后若返回的 `keepAliveRemainingS == 0` 抛错「设备未响应保活（请检查电量是否过低）」，否则成功「已开启保活 \(formatMinutesLabel(minutes))」。`DashboardView.swift:458-573`、`BleManager.swift:722-738`

#### 4.2.6 底部能力页脚

`capabilitiesFooter(hello)`（若 hello 存在）：HStack，左「Mux v\(protoVersion) · MTU \(attMtu)」caption2 等宽 secondary；右 `hello.capabilities.labels.joined(separator:" · ")` caption2 secondary 单行；水平 padding 6。能力标签按 Core 顺序：`Board v2`/`Board v1`、`LC76G EPO`/`L76K CASIC`、`EPOC v1`、`Find My`、`NMEA Tap`、`GPSL0`、`Profile`（仅具备的旗标出现）。`DashboardView.swift:575-587`、`BleMux.swift:44-65`

### 4.3 内嵌 A-GNSS 星历卡（`DeviceAgnssCard`，`DeviceHubView.swift:48-686`）

#### 4.3.1 版式与可见性

- 始终出现在概览底部（未连接也出现）。标题 `sparkles.tv.fill` +「A-GNSS 星历加速」headline indigo；连接时副标题按能力：
  - `isConnectedCasicV1 = phase.isConnected && !isLc76gEpoSupported` →「L76K · CASIC 实时星历」；此分支为 CASIC 版式。
  - 其余（LC76G 已连接 **或任何未连接状态**）→「LC76G · Flash EPO 星历」；此分支为 EPO 版式，未连接时按钮禁用。`DeviceHubView.swift:75-77,87-91,129-278`
- 状态胶囊优先级（顶行右侧）：`agnssTransferPhase.isActive` →「自动续期中」若 `agnssAutoRenewing` 否则「推送中」（indigo 15%）；否则若 CASIC 连接分支 → 若 `agnssInfo.state` 为 injecting/uploading 显示「注入中」indigo 15%，否则「实时按需」sky 15%；否则若有 `agnssInfo` 显示有效状态胶囊（见下表）。
- 有效状态胶囊（`validityStatus`）：injecting「写入中」indigo；failed「写入失败」rose；empty「未注入」secondary；expired「已过期」rose；partialExpired「需续期」amber；expiringSoon「即将过期」amber；valid「有效」emerald；verifiedNoTimestamp「已生效」emerald。`DeviceHubView.swift:311-330`
- 生命周期：`onAppear` 重读本地 EPO 缓存；已连接且 `agnssInfo==nil` 则刷新状态；`refreshEpoCacheIfNeeded()`。`phase` 变为已连接且无 info 时刷新；`agnssAutoRenewing` 变 false 时重读缓存；监听 `EpoCacheManager.cacheDidUpdateNotification` 重读缓存。`DeviceHubView.swift:288-308`

#### 4.3.2 进度面板（`agnssTransferPhase != .idle` 时替代 banner，唯一进度展示）

四阶段统一圆角 12、indigo 8% 底、24% 1pt 描边、padding 10、spacing 8、indigo tint。`DeviceHubView.swift:487-601`

- `.preparing(msg)`：小 spinner + `msg` subheadline semibold + 全宽不确定线性进度条。
- `.uploadingBle(done,total,speed)`：标题「阶段 1/2 · 蓝牙传输」subheadline semibold indigo，右百分比 `Int(round(frac*100))%`；确定进度条；底行左 bytes done / bytes total，右仅 speed>0 时显示 `Formatters.speedRate(speed)`（KB/s 或 B/s）。`frac = total>0 ? min(1,done/total) : 0`。
- `.writingFlash(sent,total)`：标题「阶段 2/2 · 写入芯片 Flash」；`hasProgress = total>0 && sent>0`；有进度显示右百分比 + 确定进度条，否则 mini spinner + 不确定线性条；底行 `hasProgress ? "已写入 \(sent) / \(total) 条星历记录" : "正在擦除旧星历并准备写入…"`。
- `.injectingCasic(sent,total)`：标题「阶段 2/2 · 注入 L76K 模块」；同样 hasProgress 逻辑；底行 `hasProgress ? "已发送 \(sent) / \(total) 条 CASIC 报文" : "正在唤醒 L76K 并注入星历…"`。

#### 4.3.3 CASIC 分支（L76K / V1）

- 非传输阶段时显示提示 Banner：indigo/sky 8% 底、20% 描边、圆角 12、padding 10。标题 injecting 且 `info.totalRecords>0` →「正在注入 L76K (\(sentRecords)/\(totalRecords))」；否则「V1 (L76K) 使用实时 CASIC 广播星历」，带天线图标（注入时小 spinner）。说明小字固定：「写入模块 RAM（有效约 2–4 小时，不支持 Flash 持久存储或余量查询），出发前联网一键注入即可加速冷启动」。`DeviceHubView.swift:423-457`
- 按钮行：主按钮 `bolt.horizontal.circle.fill` +「拉取并注入 CASIC 星历」，prominent indigo 全宽高 32；`isPushing` 时换 spinner +「CASIC 星历注入中…」。仅当已连接且 !busy 可用。右侧 32×32 bordered 刷新按钮 spinner/`arrow.clockwise`，accessibilityLabel「查询设备星历状态」；busy 或刷新中禁用。
- 动作 `fetchAndPushCasic()`：light；置 pushing；`ble.setAgnssPreparing("正在拉取 CASIC 实时星历与手机定位…")`；`PhoneLocationHelper.requestOneShot(timeout: 3.0)`；`CasicAgnssCodec.fetchAndPrepare(location:)`；`ble.uploadCasicAgnss(packets)`；`ble.pollCasicAgnssUntilDone(totalPackets: count, timeoutSeconds:25)`。成功 success + 「已注入 \(count) 条 CASIC 星历报文（含参考位置）」；无定位时括号改「（无定位，仅时间+星历）」。失败 error + `ble.clearAgnssTransferPhase()` +「CASIC 注入失败: …」；结束清 pushing。数据源 `https://agnss.mgt.moe/api/cached`，最多 70 包，自动插入一条 AID-INI（class 0x0B/id 0x01）参考位置/时间包。`DeviceHubView.swift:664-685`、`EpoCodec.swift:732-875`

#### 4.3.4 EPO 分支（LC76G 或未连接）

1. **自动续期星历**：圆角 12、primary 4% 底、padding h10 v8；左标题 subheadline medium + 说明 caption2 secondary：「连上设备且任一星座剩余不足 24 小时、电量 ≥ 20% 时静默推送」；右 `Toggle` 隐藏标签，indigo tint，绑定 `ble.autoRenewAgnss`。`DeviceHubView.swift:171-187`
2. **离线星历缓存行**：圆角 12 同底色/边距。图标 `cachedEpo != nil ? checkmark.icloud.fill : icloud.slash`，有缓存 emerald 否则 secondary；有缓存：主「离线星历已缓存 · \(bytes(data.count))」caption semibold；次行若 manifest `generatedAtDate` 有效「星历版本: \(abbreviated/shortened)」否则「缓存时间: \(fetchedAt abbreviated/shortened)」caption2 secondary。无缓存：主「本机暂无离线星历缓存」，次「有网时自动或手动更新到本地，断网也能推给设备」。右侧小 bordered 按钮，fetching 时 mini spinner +「更新中」，否则「更新星历」；`isBusy` 禁用。`DeviceHubView.swift:189-229`
3. **推送周期 Picker**：segmented，`EpoProfile.allCases`，绑定持久化 `selectedProfileRaw`；选项 `threeDay` title「3 天精简 (快速)」、`fourteenDay` title「长周期 (~9天)」；默认 `3d`；isBusy 禁用。`EpoCodec.swift:6-14`
4. **按钮行**：主按钮 `arrow.up.circle.fill` +「推送星历到设备」，prominent indigo 高 32；isPushing 时 spinner +（自动续期？「自动续期中…」:「星历推送中…」）；**无缓存或未连接或 busy 时禁用**。右侧刷新按钮同 CASIC。
5. **EPO 状态 Banner**（非传输阶段且已连接且有 `agnssInfo`）：`validityStatus` 决定 accent 与图标：valid/verifiedNoTimestamp emerald `checkmark.seal.fill`；expiringSoon/partialExpired amber `clock.badge.exclamationmark`；expired/failed rose `exclamationmark.triangle.fill`；injecting indigo spinner；empty secondary `moon.zzz`。显示 `headlineSummary()` + 可选 `sublineSummary()`；底色 accent 9%（empty 5%），描边 opacity 22%（empty 12%），圆角 12，padding 10。若 `hasVerifiedSets` 展示 GPS/BDS/GAL/GLO 四枚等宽小徽章（圆角 8、tint 11% 底；标签 10pt bold，数值 caption2 等宽）：各星座色，过期 rose，即将过期 amber；数值 `sets==0 → "无"`；有 remaining 用 `formatCompactRemaining`（>=24h「剩 %.1f 天」，否则「剩 N 小时」或「剩 N 分」，<=0「已过期」）；无时间戳旧固件按 sets/4 天显示。`DeviceHubView.swift:332-421,487-516`、`BleMux.swift:334-556`
6. **底部反馈**：仅当传输不活跃时显示 `epoMessage ?? ble.agnssStatusNote` caption secondary。`DeviceHubView.swift:281-285`

动作细节（`DeviceHubView.swift:603-662`）：

- `fetchEpoToCache`：light；fetching=true；`epoMessage="正在从 agnss.mgt.moe 下载星历包…"`；`EpoCacheManager.shared.fetchAndCache()`；成功更新 cachedEpo，success，消息「星历已缓存 (\(records) 条记录)，后续可完全离线推送」；失败 error，「下载失败: …」。下载端点 manifest `/api/epo/manifest`、数据 `/api/epo`，共 72B/record；缓存目录 Application Support/EpoCache（`epo_bundle.bin`、`epo_manifest.json`、`epo_meta.json`）。`EpoCodec.swift:485-636,92-93`
- `pushEpoToDevice`：取缓存、当前 profile；light；pushing=true；清消息；`ble.setAgnssPreparing("正在准备 \(profile.title) 星历与参考时间/位置…")`；`EpoCodec.selectProfile(rawData:manifest:profile:)`；手机定位 timeout 3s（可空）；构造 `PreparedEpoUpload`（参考 UTC=当前秒、可选参考经纬度/海拔、选中 payload/记录数/系统分布/manifest）；`ble.uploadEpo(prepared)`；`ble.pollAgnssUntilSettled(timeoutSeconds:60)`；若 settled 且 `.verifiedOk` → success +「写入校验完成 · \(settled.headlineSummary())」；若 `.failed` → error +「LC76G 写入校验失败 (错误码 \(lastError))」；否则 success +「已下发至设备，请稍后点刷新确认结果」。catch → 清 phase、error、`推送失败: …`。结束 pushing=false。
- 刷新按钮 `refreshAgnssStatus(userInitiated:true)`：light；`ble.getAgnssInfo()`；成功 success；若 `info.isCasic`，消息为「L76K 正在注入 CASIC 星历 (sent/total)」或「L76K 就绪（CASIC 实时模式，不支持剩余时长查询）」；否则「已刷新：\(headlineSummary())」；失败 error +「查询设备星历状态失败: …」。自动刷新不设 `epoMessage`。`DeviceHubView.swift:459-485`

Android 对应：把 A-GNSS 状态机抽成 `AgnssViewModel`/Repository，状态 `Idle | Preparing | UploadingBle | WritingFlash | InjectingCasic` 与 `AgnssInfo` 映射为密封类；不要用多个独立布尔 spinner（源码注释明确取代冲突的多 banner）。推送流程需 `LocationManager` / `FusedLocationProviderClient` 获取一次性粗略位置，权限被拒/超时按空位置继续。

### 4.4 概览空/加载/错误态汇总

- 未连接：Hero + 禁用态按钮 + A-GNSS；不显示指标/坐标/控制/页脚。`DashboardView.swift:47-59`
- 已连接但尚无 `sysInfo`：Hero 显示「初始化」、`--:--:--`、等待时钟同步；Tile 值为 `--`，说明为空或「GNSS 椭球高 / IMU 活跃」；坐标显示未定位文案；控制按钮仍可按（协议会返回或超时）；`actionFeedback` 显示 `localizedDescription`。
- 下载中：顶部 banner 带 label、速率、中止；下载错误由 Files 页面 `errorMessage` 展示（下载失败不会在 Dashboard 显示错误 banner）。`DashboardView.swift:41-45`、`FilesView.swift:432-448`
- 控制错误：只保存在当前 `actionFeedback` 一行，下一次控制清除；无 Snackbar/弹窗。

---

## 5. GNSS 信号页（`GnssSignalView.swift`，嵌入设备 Tab）

### 5.1 结构、状态与派生

- 嵌入式时不带 NavigationStack/标题/右上按钮；独立模式可加 `navigationTitle("GNSS 信号")` 与 ConnectionPill。`GnssSignalView.swift:52-68`
- ScrollView 垂直内边距 12、水平 16、卡片 spacing 14、背景 groupedBg；卡片顺序与出现条件：
  1. `fixAndStreamCard`（恒显示）
  2. `summaryStrip`（恒显示）
  3. `skyPlotCard`（恒显示）
  4. `accuracyDetailCard`（`lastEpe != nil || pdop != nil`）
  5. `driftScatterCard`（`driftStats != nil`，即 `positionHistory` 非空）
  6. `cn0TrendCard`（`trend.count >= 2`）
  7. `cn0BarsCard`（恒显示）
  8. `rawNmeaDisclosure`（恒显示）
  见 `GnssSignalView.swift:70-92`。
- 本地 UI 状态默认：`showRawNmea=false`、`showSectorRadar=true`、`selectedConstellation=nil`（全部）、`sortMode=.cn0`、`wakingGps=false`。`GnssSignalView.swift:15-19`
- 数据来自 `ble.skyModel`（`GnssSkyModel`）：卫星记录 6.5 s 过期清理，C/N0>0 才计 tracked；无数据时 `satellites=[]`；`rawNmeaLines` 最多 120 行；`trend` 约每秒 1 个样本最多 90 个；`positionHistory` 最多 120 个；`isPaused=true` 时 `feed(line:)` 直接丢弃新行。`NmeaParser.swift:491-694`
- 过滤/排序：先按 `selectedConstellation` 过滤；`filteredSatellites` 再按：
  - `.cn0`（默认）：`cn0 ?? -1` 降序，相等按 PRN 升序。
  - `.constellation`：`constellation.rawValue` 升序（GP,GB,GA,GL,GQ,SB），再 C/N0 降序。
  - `.elevation`：`elevation ?? -1` 降序，再 C/N0 降序。
  `GnssSignalView.swift:21-42`

### 5.2 定位状态与流控卡（`GnssSignalView.swift:96-206`）

- 顶行左：定位质量胶囊（8pt 点 + `sky.fixDimensionAndQualityLabel` caption bold）。`fixQ = lastGga?.fixQuality ?? 0`；q>=2 emerald，q==1 sky，否则 secondary；胶囊底色对应 14%。质量映射：0 无定位、1 SPS 定位、2 DGPS / SBAS、4 RTK 固定、5 RTK 浮点、6 航位推算、其他 `Fix(q)`；`fixDimensionAndQualityLabel`：q==0 直接质量文案；q>0 且 GSA fixType==3 前缀「3D · 」，==2 前缀「2D · 」，否则仅质量文案。`NmeaParser.swift:66-79,177-187,666-673`
- TTFF 徽章：`ttffCompletedS` 存在 → emerald 14% 胶囊「TTFF %.1fs ✓」caption2 semibold 等宽；否则 `ttffStartAt` 存在 → amber 14% 胶囊「TTFF %.0fs…」，每 0.5 s 由 `TimelineView` 刷新；无则不显示。TTFF 仅在点「唤醒 GPS」且当时无有效 fix 时开始；首个 `fixQuality>0` 的 GGA 结算，之后保持。
- 基线按钮：右对齐，bordered mini，图标 `bookmark`/`bookmark.fill`，文案「记基线」/「清基线」；tint baseline 为空 secondary，有则 indigo；`baseline==nil && trackedCount==0` 时禁用。点击 light + `sky.toggleBaseline()`：已有则清空；否则需 top4MeanCn0 与 meanCn0 非空，保存 `BaselineSnapshot(savedAt, highCn0=top4Mean, meanCn0, trackedCount, epe2dM)`。`NmeaParser.swift:553-566`
- 第二行：
  - 已连接且有 `sysInfo`：小色点（`gpsStateColor`）+「GPS \(gpsState.label)」caption medium secondary；若 `keepAliveRemainingS>0` 显示 amber `timer` 胶囊倒计时 caption2 semibold 等宽。
  - 否则：`ble.phase.isConnected ? "实时监听 NMEA" : "未连接设备"` caption medium secondary。
  - Spacer。若已连接且 `gpsState` 为 `.idleOff` 或 `.initializing`：出现 emerald prominent 小按钮 `sun.max.fill` +「唤醒 GPS」，高 20，`wakingGps` 时禁用；`wakeGpsOnce()`：light → `await ble.triggerGpsWakeup()` → `sky.startTtffIfUnfixed()` → success/error；失败仅写 BLE error 日志，UI 无行内错误文本。`GnssSignalView.swift:675-689`
  - 最右暂停/继续按钮：bordered 小号 18×20，图标 `pause.fill`（运行中）/`play.fill`（已暂停），点击 light 后 `sky.isPaused.toggle()`。暂停只停止前端 NMEA 解析/展示与衍生数据，不向设备发暂停命令。

### 5.3 摘要指标条（`GnssSignalView.swift:210-266,243-259`）

三列等宽 `LazyVGrid`，水平/垂直间距 10，使用 `MetricTile`：

| 列 | 图标 / 颜色 | 值 | detail 优先顺序 |
|---|---|---|---|
| Top4 均值 | `sparkles`，`cn0Color(maxCn0)` | `top4MeanCn0.map { "%.1f dB" } ?? "--"` | 有基线与当前 top4：`"Δ %@%.1f dB"`（正数带 `+`，负数自然 `-`，一位小数）；否则 `maxCn0` 存在 →「峰值 \(n) dB」；否则「峰值 --」 |
| 追踪/可见 | `scope`，sky | `"\(trackedCount)/\(sky.satellites.count)"` | `lastGga != nil` →「解算 \(usedSats) 颗」；否则「等待 GGA」 |
| 2D 误差 | `target`，`epeColor(lastEpe?.epe2dM)` | `lastEpe` 存在：`formatEpe(epe2dM)`（`>=100` 用 `%.0f m`，否则 `%.1f m`）；否则 `--` | 有基线与当前 EPE → `Δ ±x.x m`（实际 format `Δ %@%.1f m`，正数 `+`）；否则 `hdop` 存在 →「HDOP %.1f」；否则「HDOP --」 |

### 5.4 实时天空图（`GnssSignalView.swift:270-368,694-866`）

卡片头部：`globe.asia.australia.fill` +「实时天空图」subheadline semibold；右侧「方位扇区」按钮式 Toggle（caption2 semibold sky），默认开。

`SkyPlotCanvas` 固定高 256（宽度撑满卡片内宽），纯 Canvas，无交互、无图例坐标轴数字。绘制顺序与参数：

1. 半径与中心：`side = min(w,h)`，`radius = side * 0.42`，中心 `(w/2,h/2)`。
2. **12 个 30° 方位扇区信号雷达**（仅 `showSectorRadar`，由 `NmeaParser.computeSectorSignals(filteredSatellites, sectorCount:12)`）：方位角归一到 0…360 分入 12 扇区；每扇区 `avgCn0` 仅统计 `cn0>0` 的可见卫星；无跟踪样本不画。`avg>0` 时 `normR = radius * min(1, avg/50)`；角度 `startDeg-90 … endDeg-90`（0°/N 在上）；从中心画扇形填充 `cn0Color(round(avg)).opacity(0.14)`，无描边。`GnssSignalView.swift:704-716`、`NmeaParser.swift:313-339`
3. 仰角环：`frac ∈ [1, 2/3, 1/3]` → 外圈 0°、中圈 30°、内圈 60°；外圈实线 secondary 35%、1.2pt；内圈虚线 `[4,4]` secondary 18%、1pt。
4. 十字轴线 secondary 16%、1pt；方位字：N 顶部 rose、S 底部、E 右、W 左，caption2 bold，距半径 11。
5. 卫星点：需同时有 `elevation` 与 `azimuth`；`dist = ((90 - el)/90) * radius`，`rad = (az - 90)°`，`x = cx + cos(rad)*dist`，`y = cy + sin(rad)*dist`；`tracked = (cn0 ?? 0) > 0`；`dotR = tracked ? 4.4 + min(3.2, (cn0??0)/16.0) : 4.6`。形状按星座：
   - GPS `.gp`：圆，半径 r。
   - BDS `.gb`：菱形，顶点上/右/下/左距 `1.22r`。
   - Galileo `.ga`：圆角方，边长 `1.7r`，圆角 1.5。
   - GLONASS `.gl`：三角，`h=1.25r`，顶 `(0,-h)`，右下 `(+0.95h,+0.78h)`，左下 `(-0.95h,+0.78h)`。
   - QZSS `.gq`：六边形，半径 `1.15r`，顶点角 `i*60-30°`。
   - SBAS `.sb`：圆半径 `0.9r` + 十字，臂长 `1.05r`。
   - 已跟踪：填充 `cn0Color(cn0)` 92% 不透明，描边 constellation.color（SB 圆 1.3、十字 1.2；其他 1.4）。未跟踪：仅描边 constellation.color 65%，虚线 `[2.2,1.8]`（SB 圆 1.2、十字 1.1；其他 1.3），不填充。
   - `inUse && tracked`：外加半径 `dotR+3.2` 的光环，constellation.color 80%、1.3pt。
   - PRN 标签：当 `inUse || cn0 >= 30` 时在点上方绘制 `prn`（8.5pt semibold 等宽，primary 85%），y = `cy - dotR - (inUse&&tracked ? 8.5 : 6)`。
6. Canvas 下方图例行 spacing 8：圆点 emerald「≥40」、amber「30-39」、rose「<30dB」；虚线 secondary 圆环「未锁定」；sky 外环+emerald 实心点「解算中」；最小缩至 0.85。文字 10pt。
7. 横向滚动星座筛选 chips spacing 8：「全部 (N)」+ 每个数量>0 的星座「`displayName` 数量」（顺序 `ConstellationId.allCases`：GPS/北斗/Galileo/GLONASS/QZSS/SBAS；星座用短名 GPS/BDS/GAL/GLO/QZS/SBAS 展示在列表，chips 用中文全名）。选中底色 `color.opacity(0.18)` + 同色 60% 1pt 描边；未选中 `primary.opacity(0.06)`。点击 light；点选中星座再次点击则取消回全部；「全部」设 nil。

图例/筛选影响天空图与卫星列表（以及扇区统计），不影响摘要条与趋势（摘要/趋势用全量 `sky` 统计）。

### 5.5 EPE 与 DOP 明细卡（`GnssSignalView.swift:370-427`）

- 出现条件：`lastEpe != nil || pdop != nil`。标题 `scope` +「定位精度 (EPE & DOP)」subheadline semibold；右侧若有 EPE，显示质量胶囊（`epeQualityLabel`，颜色 `epeColor`，底色 16%）。
- EPE 存在时：三列等宽小指标（`primary 4%` 圆角 10、h10/v8、标签 caption2 secondary、值 callout rounded bold 等宽）：
  - 「2D 水平」`formatEpe(epe2dM)`，颜色 `epeColor(epe2dM)`。
  - 「3D 空间」`formatEpe(epe3dM)`，颜色 `epeColor(epe3dM * 0.65)`（注意按乘系数后的值套阈值）。
  - 「高程 D」`formatEpe(downM)`，primary。
  - 下一行 caption2 等宽 secondary：`N: %.2fm · E: %.2fm · D: %.2fm`。
- 若 `pdop != nil || hdop != nil || vdop != nil`：一行 caption 等宽 secondary `PDOP x.x`（nil `--`）、`HDOP x.x`、`VDOP x.x`，间距 14。

### 5.6 静止漂移散点卡（`GnssSignalView.swift:429-506`、`NmeaParser.swift:138-164,260-311`）

- 数据：`driftStats = computeDriftStats(samples: sky.positionHistory, lockedOrigin: sky.lockedOrigin)`；`positionHistory` 每个有效 GGA 追加（最多 120 条），所以点数≥1 时整卡出现。
- 标题 `viewfinder` +「静止漂移散点 (N)」；右侧两个 bordered mini 按钮：
  - 「锁原点」/「解锁」：light + `sky.toggleLockOrigin()`；已锁 → 清 nil；未锁 → 仅当 `lastGga` 有经纬度时设为该点，否则无操作。
  - 「清零」：light + `sky.resetDrift()`：清空 `positionHistory` 与 `lockedOrigin`。
- 左 Canvas 140×140：`r=min(w,h)*0.43`，中心即原点（east 向右、north 向上，屏幕 y 取负）。外圈 secondary 28% 1pt；半半径虚线 `[3,3]` secondary 16% 1pt；十字 secondary 16% 1pt。点数≥5 时画 CEP95 虚线圈（amber 80%、1.2pt、`[3,2]`，半径 `min(r, cep95/scale*r)`）与 CEP50 实线圈（emerald 90%、1.3pt，半径 `min(r, cep50/scale*r)`）。每个样本：`dx=clamp(east/scale*r,-r…r)`、`dy=clamp(north/scale*r,-r…r)`；最新点（数组末尾）半径 4 rose；其余半径 2.2，sky 不透明度 `0.25 + 0.65*ageRatio`（旧→新渐显；单点时 ageRatio=1）。超出量程夹在圆周。
- 右侧四行统计（label caption2 secondary，value caption semibold 等宽，左右对齐）：「量程半径」`±%.1f m` secondary；「CEP50」`%.2f m` emerald；「CEP95」`%.2f m` amber；「最大偏移」`%.2f m` primary。
- 算法：原点 = 锁定点或所有样本均值；`cosLat = max(0.01, cos(originLat))`；`northM = (lat - originLat) * 111320`；`eastM = (lon - originLon) * 111320 * cosLat`；半径欧氏距离。CEP 用最近秩 `sorted[min(n-1, Int(n*p))]`（p=0.5/0.95），不插值。量程取能覆盖 `max(maxM*1.25, 0.5)` 的 `[0.5,1,2,5,10,20,50,100,250]`，否则向上取 50 的倍数。

### 5.7 信噪比趋势卡（`GnssSignalView.swift:508-568`）

- 仅 `trend.count >= 2` 出现。标题 `waveform.path.ecg` +「信噪比趋势 (近 90 秒)」；右侧图例 caption2 secondary：有基线「绿=Top4 · 蓝=均值 · 紫虚=基线」，无基线「绿=Top4 · 蓝=均值」。
- Canvas 高 86；`yFor(v) = h - clamp(v,0,55)/55 * (h-8) - 4`。参考虚线：30、40 dB，secondary 20%、1pt、`[3,3]`。若 `baseline`：「基线」紫虚线在 `baseline.highCn0`（保存时的 Top4 均值），indigo 80%、1.4pt、`[5,3]`。折线：Top4 均值 emerald 2pt round；均值 sky 1.6pt round；按样本索引等距分布。
- 样本由 `GnssSkyModel.maybeAppendTrend` 生成：距上次至少 1 s，且存在至少一个非 nil C/N0；记录 max、均值、Top4 均值（取所有非 nil `cn0` 中前 4）、trackedCount、当前 EPE；最多保留 90 条。无坐标轴刻度文字。

### 5.8 卫星列表（`GnssSignalView.swift:570-645`）

- 头部：`chart.bar.fill` +「卫星列表 (C/N0 dB-Hz)」；右侧宽 146 的 segmented 排序选择器（C/N0 / 星座 / 仰角）。
- 空列表（`filteredSatellites.isEmpty`）：caption secondary「暂无卫星数据——请确认设备在室外或点击上方「唤醒测天线」」，垂直 padding 12。注意源码文案写「唤醒测天线」，实际按钮名为「唤醒 GPS」，对等实现可保留原文案或修正为「唤醒 GPS」并记入差异。
- 非空：VStack spacing 7，只渲染**前 20 条** `filteredSatellites.prefix(20)`。每行 HStack spacing 7：
  - 星座 glyph（8×8）+ `"\(shortName)%02d"`（GPS/BDS/GAL/GLO/QZS/SBAS + 两位 PRN），caption semibold 等宽，固定宽 48 左对齐。
  - 可选 `signalLabel` 徽章（来自 NMEA GSV signalId）：9pt semibold 等宽，padding h4/v1.5，`primary 6%` 底、圆角 4、secondary；无标签不占位。映射见 `NmeaParser.swift:203-235`：GPS 1→L1 C/A、6→L2C、7/8→L5，其余 `S<id>`；BDS 1→B1I、3→B1C、5→B2a、B→B2I；GAL 7→E1、1→E5a、2→E5b；GLO 1→L1OF、3→L2OF；QZSS 1→L1 C/A、4→L1S、7/8→L5；SBAS→L1。
  - C/N0 条：`ratio = min(1, max(0,cn0)/55)`；轨道 capsule `primary 7%`；填充 capsule `cn0Color` 宽度 `ratio>0 ? max(4, width*ratio) : 0`（自适应剩余宽），高 8。
  - 数值：`cn0.map(String.init) ?? "--"`，caption semibold 等宽，着 `cn0Color`，固定宽 22 右对齐。
  - 仰角：仅当非 nil 时出现 `Int(el)°` caption2 等宽 secondary，固定宽 24 右对齐（nil 时整块省略）。
  - 参与解算标记：`inUse ? checkmark.circle.fill emerald : circle secondary 35%`，caption2。
- 列表超过 20 条不会滚动出更多，也没有「查看全部」；Android 保持前 20 或明确记录改为可滚动列表的差异。

### 5.9 原始 NMEA 折叠卡（`GnssSignalView.swift:647-673`）

- `TVCard` 包裹 `DisclosureGroup("原始 NMEA 报文 (\(sky.rawNmeaLines.count))", isExpanded:$showRawNmea)`，subheadline semibold；默认折叠。
- 展开且为空：「尚无 NMEA 数据」caption secondary，top padding 8。
- 展开有数据：显示 `sky.rawNmeaLines.suffix(25)`，**按时间正序**（最早在前），spacing 3；每行 `size:10` monospaced secondary，单行截断尾部，左对齐，top padding 8。核心缓存最多 120 行。

### 5.10 GNSS 页面状态汇总

- 未连接/无 NMEA：仍显示所有固定卡；质量胶囊「无定位」、无 TTFF、第二行「未连接设备」、摘要 `--`/`0/0`/`HDOP --`、天空图仅环和方位、精度/漂移/趋势隐藏、卫星列表空文案、NMEA 0 条。
- 暂停：仅按钮图标变 play；数据冻结；无「已暂停」文本。再次点恢复处理新行。
- 错误：页面无错误 banner；唤醒失败只进日志。卫星数据陈旧由模型 6.5 s 自动剔除。

---

## 6. 设备选择器 `DevicePickerSheet`（`Views/DevicePickerSheet.swift`）

### 6.1 结构

`NavigationStack > List`（自动 inset grouped 风格）；标题「蓝牙设备」inline；左上「关闭」dismiss；右上 `arrow.clockwise` 调 `ble.startScanning()`，非 `poweredOn` 禁用。`DevicePickerSheet.swift:20-21,188-203`

- 偏好 `@AppStorage("traceveil.picker.showAllNus") = false`。
- `visibleDevices = showAllNus ? discoveredDevices : discoveredDevices.filter(\.isMgtTracker)`（顺序保持 `ble.discoveredDevices`：Core 按是否 MGT 优先，再按 RSSI 降序；仅名称/类别变化时重排，避免行在手指下跳动。RSSI 用 `0.65×旧值 + 0.35×新值` 平滑，无真实名称时显示「未命名 NUS 设备 (UUID 前 4 位)」。`BleManager.swift:1668-1720`）。
- `hiddenOtherCount = discoveredDevices.filter { !$0.isMgtTracker }.count`。
- 生命周期：`onAppear` 若蓝牙 poweredOn 则开始扫描；`onChange(bluetoothState)` 变 poweredOn 且未扫描则开始扫描；`onDisappear` 停止扫描。`DevicePickerSheet.swift:204-216`

### 6.2 分区顺序与行为

1. **当前已连接**（仅 `phase == .connected(name)`）：Section「当前已连接」。HStack：`checkmark.circle.fill` title2 emerald；VStack 名称 headline + 若 `helloInfo` 则「Mux vX · MTU N · 能力标签以 ` · ` 连接」caption secondary；Spacer；destructive bordered「断开」：light → `ble.disconnect()` → 若蓝牙 poweredOn 立即 `ble.startScanning()`。`DevicePickerSheet.swift:23-50`
2. **上次设备**（否则若 `hasRememberedDevice`）：Section「上次设备」。整行按钮：`arrow.triangle.2.circlepath.circle.fill` title2 sky；标题 `lastDeviceName ?? "Traceveil Tracker"` headline primary；副标题「一键快速重连」caption secondary；右侧 chevron.right；点击 light → `ble.reconnectLastDevice()` → dismiss。`DevicePickerSheet.swift:51-77`
3. **附近设备** Section，header 为 HStack：左标题 `showAllNus ? "附近设备 (全部 NUS)" : "附近 MGT 设备"`；右若扫描中显示 mini spinner +「扫描中」caption2 sky。`DevicePickerSheet.swift:79-181`
   - 蓝牙状态 != poweredOn：warning 图标 amber + 提示文本（按状态：poweredOff「系统蓝牙已关闭，请在控制中心打开蓝牙」；unauthorized「未授予蓝牙权限，请在系统设置中允许 Traceveil 使用蓝牙」；unsupported「当前设备不支持低功耗蓝牙」；其他「正在初始化蓝牙状态…」），subheadline secondary，垂直 padding 8。不显示扫描按钮。`:81-90,220-227`
   - 状态正常且 `visibleDevices.isEmpty`：左侧 `isScanning ? ProgressView : antenna.radiowaves.left.and.right.slash`；标题 scanning ?「正在搜索附近 MGT Tracker…」:「未在扫描」subheadline medium；副标题 scanning ?「按一下设备侧键或晃动触发快速广播」:「点击右上角刷新按钮开始搜索附近设备」caption secondary；Spacer；若未扫描则 bordered small「扫描」按钮（light + startScanning）；整体垂直 padding 10。`:91-118`
   - 有设备：每个 `DiscoveredTracker` 整行 Button（light → `ble.connect(to:)` → dismiss）。左侧 40×40 圆角 10 图标块，MGT 用 sky 14% 底 + `location.north.line.fill` sky；非 MGT 用 secondary 14% 底 + `dot.radiowaves.left.and.right` secondary。中间名称 headline primary 单行；若 `hardwareTag` 非空（名称含 `V2-`/`V2 ` → V2；`V1-`/`V1 ` → V1，`BleManager.swift:15-19`）紧跟 10pt bold 胶囊标签：V2 sky / V1 indigo，对应 14% 底。次行 UUID 前 13 字符 +「…」caption monospaced secondary。右侧 trailing VStack：`RssiBars` +「`rssi` dBm」caption2 等宽 secondary。垂直 padding 2。`:119-162`
   - footer：仅当过滤模式（`!showAllNus`）且 `hiddenOtherCount>0` 时显示「已过滤 N 台非 MGT / 未命名 NUS 蓝牙设备」。`:177-181`
4. **偏好设置** Section：Toggle「启动时自动重连上次设备」绑定 `ble.autoReconnect`；Toggle「显示其他 NUS 蓝牙设备」绑定 `showAllNus`。`:183-186`

### 6.3 数据/权限说明与 Android 映射

- CoreBLE 只按 NUS Service UUID `6E400001-B5A3-F393-E0A9-E50E24DCCA9E` 扫描，开启重复上报；MGT 名称判定为小写前缀 `mgt ` / `mgt-` / `traceveil`；扫描结果每 2 s 清理 12 s 未见的设备。`BleMux.swift:5-9`、`BleManager.swift:261-308`
- Android 需要 `BLUETOOTH_SCAN`（neverForLocation 可选，但部分机型仍需位置服务）、`BLUETOOTH_CONNECT`；Android 11 以下位置权限/定位开关。权限拒绝/关闭应映射到与上表相同的提示文案与重试入口。扫描用 `BluetoothLeScanner` + `ScanFilter` 服务 UUID，设备按 MAC/identifier 去重；RSSI 阈值完全同上。
- Compose：`ModalBottomSheet` + `LazyColumn`；section headers 用 `stickyHeader` 或普通 item；切换 Toggle 用 `Switch`；搜索扫描状态用 `CircularProgressIndicator(Modifier.size(16.dp))`。

---

## 7. 「探索」Tab（`Views/ExploreMapView.swift` + `FogMapRepresentable.swift` + `MapViews.swift`）

### 7.1 全屏 ZStack 与状态默认值

- `GeometryReader > ZStack`：底层全屏 `FogMapViewRepresentable(...).ignoresSafeArea()`；上层顶部浮条 + 右侧控件；底部三 Detent 抽屉（覆盖在地图上，不推挤地图）。`ExploreMapView.swift:244-326`
- 持久化默认：纠偏 `auto`，底图样式 `standard`，雾主题 `dark`，雾分级 `hybrid`，雾浓度 `215`。`ExploreMapView.swift:113-117`
- 运行态默认：`mode=.fog`、`detent=.mini`、`showFogPopover=false`、`searchText=""`、`currentMapZoom=5.0`、无选中轨迹/点、`isLoadingTrackPoints=false`、`playbackIndex=0`、`isPlaying=false`、`playbackSpeed=8`、`regionParentStack=[]`、`selectedRegionRid=0`、无空间查询、`didInitialAutoFit=false`。`ExploreMapView.swift:119-146`
- `liveCoord` 优先 `sysInfo.locationValid` 的原始经纬度，否则 `ble.lastLiveTrailCoord`（最新实时轨迹点）。`ExploreMapView.swift:199-207`

### 7.2 模式、图层策略与 LOD 徽章

| 模式 | 文案 / 图标 | `activeOverlayStrategy` | 渲染内容 |
|---|---|---|---|
| `.fog` | 迷雾 / `cloud.fog.fill` | `fogLodPref == .hybrid ? .hybrid : .fineOnly` | 混合：低 zoom 行政区热度遮罩 + 高 zoom Z15/Z21 精细街道迷雾；全程精细：只渲染精细迷雾 |
| `.regions` | 足迹 / `globe.asia.australia.fill` | `.regionsOnly` | 行政区划层级热度遮罩（区域底色+已点亮高亮+热量） |
| `.tracks` | 轨迹 / `point.topleft.down.curvedto.point.bottomright.up.fill` | `.none` | 不加雾/区域遮罩，叠加全部云轨迹 overview 折线（选中轨迹时还叠加高亮轨迹） |

来源：`ExploreMapView.swift:5-19,168-177`、`MapOverlayStrategy` 见 `FogMapRepresentable.swift:71-127`。切换模式使用 `spring(.28,.82)` + light；若切到 `.regions` 且抽屉为 `.mini`，同一动画把它提到 `.medium`。`ExploreMapView.swift:358-365`

左上角 LOD 徽章（在顶部条下方，非 `.tracks` 才显示，由 `activeLodBadgeText` 决定）：

- `.fineOnly` →「精细街道迷雾」（在 hybrid 下当 `zoom >= 10.5` 也一样）。
- `.regionsOnly` 与 `.hybrid` 的区域档：`zoom < 3.5`「国家足迹」；`<5.5`「省级足迹」；`<7.5`「城市足迹」；否则「区县足迹」。
- 徽章：6pt 圆点（文本含「精细」sky，否则 emerald）+ caption2 semibold，`.ultraThinMaterial` 胶囊，padding h10/v5，阴影黑 10%、radius6/y2。`ExploreMapView.swift:179-197,294-306`

缩放来源：MapKit 代理 `regionDidChangeAnimated` 用 `log2(360 * (width/256) / lonDelta)`，夹 0…20，主线程回调；Explore 仅当与 `currentMapZoom` 差 `>=0.25` 才更新（避免频繁重绘 HUD，但 LOD 界值可能滞后最多 0.25）。`FogMapRepresentable.swift:868-877`、`ExploreMapView.swift:275-279`

### 7.3 顶部浮条、右侧地图控件与雾设置弹层

**顶部浮条**（水平 14、顶 8，`HStack(spacing:8)`）：`ExploreMapView.swift:286-290,353-430`

- 左：模式胶囊三段按钮，图标 caption2 semibold + 文案 caption semibold，选中 sky 实底白字，未选中透明底 primary；每段水平 11/垂直 7；外层 padding 3、`.ultraThinMaterial` 胶囊、阴影黑 12%、radius 8/y3。
- Spacer。
- 右 1：紧凑 BLE 胶囊（圆点 7pt：connected emerald；非 disconnected amber；disconnected secondary；天线图标 caption semibold；水平 10/垂直 9；材料胶囊同阴影）。点击 light → 打开 DevicePicker。
- 右 2（仅已登录）：34×34 圆形刷新按钮，`.ultraThinMaterial`；刷新中显示小 spinner，否则 `arrow.triangle.2.circlepath` caption semibold；点击 light → `Task { await cloudSync.refreshFromCloud(trackStore:) }`；isRefreshing 时禁用。

**右侧悬浮控件**（右对齐 VStack spacing 8，位于顶条之下）：`ExploreMapView.swift:292-315,432-494`

- 样式按钮（`mapTopBar`）：按钮 label `map.fill`，打开样式 Menu；每项 `AppleMapStyleChoice.allCases`（标准/卫星混合/纯卫星），当前项前 `checkmark` 图标；点选更新持久化 `traceveil.map.style`。Menu 无单独标题。
- 图层/纠偏按钮（`slider.horizontal.3`）：active = `mode != .tracks`，激活 sky、否则 primary；点击 light 切换 `showFogPopover`，`.popover(arrowEdge:.trailing)` + `.presentationCompactAdaptation(.popover)`。内容宽 272、padding 16、spacing 12（`:496-564`）：
  1. 小标题「迷雾分级模式」caption medium secondary + segmented「智能混合」/「全程精细」；下方 caption2 secondary：hybrid「远看行政区划点亮，拉近自动切精细街道迷雾」；fineOnly「全缩放级别仅显示 Z15/Z21 精细街道迷雾」。
  2. 「精细迷雾主题」+ segmented `FogRenderStyle`：暗幕 / 深海蓝 / 羊皮纸（Core label，`RustEtlBridge.swift:63-77`）。
  3. 「迷雾 / 暗幕浓度」+ 右侧实时百分比 `Int(fogOpacityVal/255*100)%`（caption 等宽 secondary）；Slider 范围 `80...245`、步长 5、sky tint、默认 215（约 84%）。注意底层实际使用 80…245 的原始 opacity/255；百分比只显示。
  4. Divider。
  5. 「坐标纠偏（仅影响显示）」+ segmented 三模式，显示 `GcjCorrectionMode.shortLabel`：「纠偏:自动」「纠偏:开」「WGS-84」；持久化并立即触发地图重配。
- 「适配全部轨迹」（仅 `!cloudSync.tracks.isEmpty`）：`arrow.up.left.and.arrow.down.right`，light → `fitAllTracks()`：取全部云轨迹 id 的 min/max 合并 bbox，`.fitting(gcjMode, paddingFactor:1.25, minSpan:0.02)`。
- 「回到实时追踪器」（仅 `liveCoord != nil`）：`location.fill`，active sky，light → `.centered(lat,lon,gcjMode,span:0.008)`。
- 图标圆钮统一 38×38、14pt semibold、`.ultraThinMaterial` 圆、黑阴影 14%、radius6/y2。

### 7.4 底部三 Detent 抽屉外壳

`ExploreDrawerShell`（`ExploreMapView.swift:1278-1386`），Android 建议自绘 `AnchoredDraggable`/`pointerInput`，不要直接换两段式 `BottomSheetScaffold`（会丢失 mini/medium/expanded 精确手感）。

- 高度公式（`totalHeight` 为可用屏幕高度）：
  - `miniH = selectedTrack != nil ? 168 : 78`
  - `mediumH = max(290, min(380, totalHeight * 0.44))`
  - `expandedH = max(440, totalHeight * 0.78)`
  - `maxH = totalHeight * 0.84`；实际 `sheetHeight = min(maxH, expandedH)`。
  - Solver 偏移：mini `sheetHeight-miniH`，medium `sheetHeight-mediumH`，expanded `0`。
- 外观：底部对齐、左右边距 10、底部 2；`.regularMaterial` 背景、底部 22pt 圆角 mask、黑 15% shadow radius14/y2；顶部拖拽柄 38×4.5、secondary 38%、top9/bottom5。
- 点击 header 循环 mini → medium → expanded → mini，`spring(.34,.86)`。
- 拖拽：最小 4pt，全局坐标；拖动偏移 = 当前 detent 偏移 + translation；超出 `[0,maxOff]` 用 `0.22` 橡皮筋；结束时用 `baseOffset + predictedEndTranslation` 到三目标最近者吸附，同一 spring。拖拽期间保持原 detent 直到结束（仅 `activeDragOffset` 临时驱动位移，不改状态）。
- 展开内容不是条件挂载：始终在树中，随抽屉上升 `opacity` 从 0→1（公式 `clamp((lifted-12)/56,0,1)`，lifted = `maxOff-currentOffset`），`opacity>0.5` 才可点击。这样拖动中不会卸载/重建列表。

**抽屉 header/内容逻辑**（`ExploreMapView.swift:640-676`）：

1. `!cloudAuth.isSignedIn && cloudSync.tracks.isEmpty && selectedTrack == nil` → 仅 `unsignedHeroPrompt`（`:678-703`）：HStack spacing 12；左 40×40 sky 14% 圆角 12 图标 `cloud.fog.fill` title2 sky；中间标题「登录云端同步探索迷雾」subheadline semibold，副标题「支持 Cloudflare Access OAuth，离线缓存随时查看」caption2 secondary 单行；右 sky 胶囊 prominent 小按钮「去登录」→ light + `onNavigateToCloudLogin()`（即 Root 切 tab 3）。
2. 否则：若 `signedIn || !cloudSync.tracks.isEmpty` 显示 `drawerHeaderStats`（padding h16、top4、bottom8）；若 `selectedTrack != nil` 显示播放条（padding h14、bottom8）。
3. `expandedBody`：仅 `signedIn || !cloudSync.tracks.isEmpty` 时显示 Divider + 展开内容（搜索栏 + 列表）；本地离线回放但未登录且无云轨迹时，仅 mini 头部有播放条，没有列表。

**抽屉统计头**（`:705-745`）：三列等宽，列间 Divider 高 26：

- 已探索面积：`areaKm2 = fogStats.tileCount > 0 ? fogStats.exploredAreaKm2 : (cloudSync.stats?.exploredAreaKm2 ?? 0)`；`>=100` → `%.0f km²`，否则 `%.1f km²`；颜色 sky。
- 云端轨迹：`cloudSync.tracks.count` 整数字符串；emerald。
- 点亮区域：`leaf = visitedRegions.filter { $0.level == 3 }.count`；若 `leaf>0` 显示 leaf，否则 `visitedRegions.count`；amber。
- 每列值 headline bold 等宽单行至少缩 0.75；标签 caption2 secondary。

### 7.5 展开内容：搜索、轨迹列表、行政区浏览器

**搜索栏**（`ExploreMapView.swift:848-882`）：HStack spacing 8；内层 `primary 6%` 圆角 10、h10/v7；放大镜 caption secondary；`TextField` 占位 `mode == .regions ? "搜索国家、省份、城市…" : "搜索日期或轨迹名称…"`；无自动大写/纠错；非空时右侧 `xmark.circle.fill` secondary 清空。水平 padding 14、垂直 8。切换模式不清空 `searchText`（两种模式共用同一个状态）。

**A. 轨迹列表**（`mode != .regions`，即迷雾与轨迹模式共用；`:884-937`）：`ScrollView > LazyVStack(spacing:8)`，水平 padding 14、bottom 16。

- 过滤 `filteredTracks`：在 `cloudSync.tracks` 中按 `title` / `date` / `id` 的 lowercased contains 匹配 `searchText`（trim + lowercased）；空搜索返回全部；保持原数组顺序。
- 空：`tracks.isEmpty ? "暂无云端轨迹，可在「同步」页上传" : "无匹配轨迹"`，subheadline secondary，top padding 24。
- 每行 Button：HStack spacing 10；左 VStack：标题行 title subheadline semibold primary 单行 + date caption2 等宽 secondary；第二行三个 Label 间距 10：`road.lanes` 距离、`clock` 时长（`duration(max(0,duration_s))`）、`mountain.2`「↑\(Int(elev_gain_m))m」；caption2 等宽 secondary。右侧 `isSelected ? checkmark.circle.fill sky : chevron.right secondary 50%`。选中行底色 `sky 14%`，否则 `primary 4%`，圆角 12，h12/v9。
- 点击：light + `selectCloudTrack(tr)`（见 §7.7）。没有长按/右滑操作。

**B. 行政区浏览器**（`mode == .regions`；`:939-1065`）：

- 面包屑（仅 `regionParentStack` 非空时，横向 ScrollView，无指示条，水平 14、bottom6）：首项「全球」胶囊（primary 8%，caption semibold；点击清空 stack + `selectedRegionRid=0`）；此后每级前 `chevron.right` 9pt tertiary + 名称胶囊（caption semibold）；最后一级 `sky 18%` 底 + sky 字，其他 `primary 8%` 底 primary 字。点击某个祖先胶囊：`regionParentStack = prefix(idx+1)` 并 `flyToRegion(reg)`。
- 当前层 `currentLevelRegions`：若 stack 非空取 `parentRid == stack.last!.rid` 的直接子区；否则取 `level==0 || parentRid==nil` 的根，如果根为空则回退全部；再按搜索词过滤 `nameZh` / `nameEn` lowercased contains；排序 heat 降序，再 `exploredAreaKm2` 降序。
- 空：`visitedRegions.isEmpty ? "暂无足迹行政区划数据" : "该层级无子区域记录"` subheadline secondary，top 24。
- 行卡片（圆角 12、primary 4% 底、h12/v10、spacing 6），整行 Button；点击 light → `selectedRegionRid = UInt32(max(0,rid))` → `flyToRegion(reg)` → 若有子区则把 reg append 到 `regionParentStack`。
  - 顶部 HStack：`displayName`（nameZh trim 非空则中文名，否则英文名）subheadline semibold primary；`levelLabel` 小徽章 10pt medium「国家/地区」「省/州」「城市」「区/县」，primary 6% 胶囊；Spacer；`heat` 百分比 `min(100,max(0,heat*100))` 用 `%.0f%%`，caption bold 等宽 `heatColor(heat)`；若有子区（存在 parentRid==rid）则 `chevron.right` caption2 tertiary。
  - 热度条：GeometryReader 高 5，轨道 Capsule primary 8%，前景 Capsule `heatColor(heat)` 宽 `max(6, 容器宽 * clamp(heat,0,1))`。
  - 底行 caption2 等宽 secondary spacing 10：「探索 %.2f km²」；若 `directChildCount > 0` 追加「子区 \(litDirectChildren)/\(directChildCount)」；「\(trackCount) 条轨迹」；Spacer。

### 7.6 选中轨迹的回放控制

`selectedTrackPlaybackBar`（`ExploreMapView.swift:747-844`）：圆角 14、`primary 5%` 底、h12/v8、内部 spacing 6。

- 标题行：左 VStack：标题 caption bold 单行；若 `isLocalOffline` 同排附加小徽章「本机预览」9pt bold，indigo 18% 胶囊 indigo 字。次行 caption2 等宽 secondary：`"\(date) · \(distance) · 爬升 \(Int(elevGainM))m"` 单行。
- 右侧 trailing：
  - loading：mini spinner，不显示播放/倍速。
  - 非 loading 且 `points.count >= 2`：播放/暂停圆钮 28×28 sky 底白图标 caption bold（`play.fill`/`pause.fill`）；倍速胶囊「\(speed)×」caption2 bold 等宽，padding h7/v4、primary 8% 圆角胶囊；点击循环 `1 → 8 → 32 → 1`（代码：===1→8，===8→32，否则→1）。
  - 关闭 `xmark.circle.fill` secondary：`clearSelectedTrack()`。
- 当点数≥2：Slider 离散绑定 `Double(playbackIndex)`，round 取整，范围 `0...Double(count-1)`，tint 系统橙 `.orange`（iOS 浅色约 `#FF9500` / 深色 `#FF9F0A`；Android 用品牌橙或 `#FF9500` 兼容色）。下面一行字体 10pt medium 等宽 secondary，spacing 12：`clock` + 该点时间（只显示本地时间 `.standard`）；`speedometer` + `%.1f km/h`；`mountain.2` + `%.0f m` 海拔；Spacer；`"\(idx+1)/\(pts.count)"` tertiary。
- 瞬时速度（UI 派生，Core 不存）：`idx==0` → 0；取前一点，`dt = 当前时间戳 - 前一时间戳`（正数秒），用 CLLocation haversine 距离 `d`，`v = d/dt*3.6`；若 `v > 350` 则显示 0。单位始终 km/h。
- 播放逻辑：见 §2.7；结束时停在最后一点；手动把滑杆拉到末点再点播放会从 0 开始。切换轨迹 / 关闭 / 离开页面都会取消播放任务。倍速只改变索引步长，不改变 50 ms tick。

### 7.7 轨迹选择与数据源

**云轨迹 `selectCloudTrack(tr)`**（`ExploreMapView.swift:1114-1153`）：

1. `stopPlayback()`；`selectedTrack = ActiveExploreTrack.fromCloud(tr)`（id=tr.id、title、date、distance_m、elev_gain_m、bbox、isLocalOffline=false、cloudTrack=tr）。
2. `selectedTrackPoints=nil`、`playbackIndex=0`、`isLoadingTrackPoints=true`、`didInitialAutoFit=true`。
3. 相机立刻 `.fitting(minLat:tr.min_lat,maxLat:tr.max_lat,minLon:tr.min_lon,maxLon:tr.max_lon,gcjMode,paddingFactor:1.45,minSpan:0.01)`。若抽屉当前 expanded，则 spring(.3,.85) 收到 mini（medium 保持）。
4. 异步 `cloudSync.loadCloudTrackPoints(trackId:)`：优先本地缓存 `CloudCache/tracks/<safeId>.gpsl0` 解码；无缓存则 `GET {base}/api/tracks/<id>/gpsl0`（Bearer，timeout30）并写缓存。成功且仍是同一选中 id 才更新 `selectedTrackPoints`、index=0；任何错误被吞掉，只保留 overview 折线；最后仅同 id 时 `isLoadingTrackPoints=false`。`CloudSyncStore.swift:421-445`

**本地离线 `selectLocalTrack(rec)`**（`ExploreMapView.swift:1155-1212`）：

1. `stopPlayback()`；`ActiveExploreTrack.fromLocal(rec)`：id `"local-\(rec.id.uuidString)"`，title=`displayTitle`，date：若 `stats.startTimestamp > 0` 则用 `yyyy-MM-dd` 格式化该 Unix 秒（注意源码 DateFormatter 未显式设时区，取设备时区），否则 `downloadedAt` 的 `.numeric` 日期；distance/elevGain 取本地统计；bbox 由 `rec.previewCoords`（最多 160 点）计算，空则回退上海 31.23/121.47。
2. `selectedTrackPoints=nil`、index=0、loading=true、didInitialAutoFit=true；立即按预览 bbox `.fitting(paddingFactor:1.45,minSpan:0.01)`；抽屉 spring(.3,.86) 收到 mini（无论当前哪档）。
3. 异步读 `trackStore.rawURL(for: rec)` + `TrackCodec.decodeTrack(data)`（后台任务）；若仍是同一选中：写入全部点、index=0；若至少一点，重新用**全量点真实 bbox** 再 fit（同 1.45/0.01）；`loading=false`。解码失败按空点处理，无错误 toast。

`clearSelectedTrack()`：停播、清 selected/points、index=0；不动相机、区域选中、空间查询 pin 或搜索词。

**首次相机**（`:327-345,1069-1085`）：`onAppear` 优先处理 `pendingLocalReplay`；否则若 `!didInitialAutoFit`：有云轨迹则对第一条 fit（paddingFactor 1.8、minSpan 0.05）；否则有 `liveCoord` 则居中 span 0.01；两者都无则不标 didInitial（保持 MapKit 初始东亚视角：上海 31.23,121.47，span 12°；`FogMapRepresentable.swift:565-570`）。`onChange(cloudSync.tracks.count)` 在尚未 fit 且 count>0 时补做 autoFit。`onChange(pendingLocalReplay)` 在到达时消费并选本地轨迹。

### 7.8 长按空间查询（“何时来过这里”）

来源：`FogMapRepresentable.swift:558-563,879-891`、`ExploreMapView.swift:139-142,280-282,307-310,566-636,1257-1275`。

1. MapKit 安装 `UILongPressGestureRecognizer`，最短按压 **0.55 s**；仅 `.began` 触发一次。把触点转为地图坐标；若 `gcjMode != .off && !outOfChina(tapped)` 则调用 `CoordTransform.gcj02ToWgs84` 反算 WGS-84；否则直接用 tapped（注意源码在 `forceOn` 且中国框外时不做反算，这是现有实现细节）；light。
2. `runSpatialQuery(wgsLat,wgsLon)`：立即设置 `spatialQueryPinWgs`（地图 pin 坐标会用当前 gcjMode 再 `displayCoordinate`）、清空 matches/error。若未登录：`spatialQueryError="请先登录云端账号再使用空间查询"` 并 return，不进入 loading。已登录：置 `isQueryingSpatial=true`，异步 `cloudSync.querySpatial(wgsLat,wgsLon,radiusTiles:1)` → `POST {base}/api/query-spatial`，`tileKeys = RustEtlBridge.z15TileKeysAround(lat,lon,radiusTiles:1)`，Bearer，timeout20；成功填 matches，错误填 `localizedDescription`，最后 loading=false。`CloudSyncStore.swift:447-467`
3. Banner 位于地图左侧、右侧控件列左边，顶条之下，最大宽 260、padding 12、`.ultraThinMaterial` 圆角 16、黑 15% shadow radius10/y4。标题行 `magnifyingglass.circle.fill` +「何时来过这里」caption bold indigo；右上 `xmark.circle.fill` secondary 清 pin/matches/error（withAnimation）。
   - loading：mini spinner +「正在查询经过此处的历史轨迹…」caption2 secondary。
   - error：错误文本 caption2 rose。
   - 无 matches：`"附近暂无已入库的历史轨迹记录"` caption2 secondary。
   - 有 matches：先「找到 \(count) 条经过轨迹：」，再最多前 4 条 Button；每条左 `tr?.date ?? trackId` caption2 semibold 等宽 + `tr?.title ?? ""` caption2 secondary 单行 + Spacer +「\(matchedPoints) 点」caption2 等宽 sky；`tr = cloudSync.tracks.first { $0.id == m.trackId }`，点击若找到 tr 则 `selectCloudTrack(tr)`。仅渲染前 4，不提供展开更多。
4. 地图上的 pin：`QueryPinAnnotation`（MKMarkerAnnotationView），tint `systemIndigo`，glyph `magnifyingglass`。Banner 出现/消失与 pin 生命周期独立于选中轨迹。

### 7.9 地图引擎层：底图、雾/行政区叠加、轨迹、缩放与相机

#### 7.9.1 底图与初始化（UIViewRepresentable）

- 创建 `MKMapView`：`showsCompass=true`、`showsScale=true`、`showsUserLocation=false`、`isPitchEnabled=false`、`isRotateEnabled=true`、`pointOfInterestFilter=.includingAll`；长按识别器 0.55s；初始区域上海/东亚 span12。`FogMapRepresentable.swift:548-572`
- 底图样式切换（Explore 代理）：标准 `MKStandardMapConfiguration(elevationStyle:.flat)` 且 `showsTraffic=false`；卫星混合 `MKHybridMapConfiguration(elevationStyle:.flat)`；纯卫星 `MKImageryMapConfiguration(elevationStyle:.flat)`；只有 `lastMapStyle` 变化才替换配置。`FogMapRepresentable.swift:580-593`
- 实时地图 Sheet / 缩略图使用 SwiftUI Map 风格：标准 `.standard(elevation:.realistic)`、`.hybrid(elevation:.realistic)`、`.imagery(elevation:.realistic)`。`CoordTransform.swift:47-53`

#### 7.9.2 统一的 Rust 雾/行政区叠加层

核心是 `SmoothFogOverlay` + `SmoothFogOverlayRenderer`：在 `mapView.addOverlay(overlay, level:.aboveRoads)` 上挂一个覆盖全世界的自定义 `MKOverlay`，根据 `MapOverlayStrategy` 在每次绘制时产出 256×256/512×512 预乘 RGBA 图块。`FogMapRepresentable.swift:129-510,595-630`

- 策略判定（缩放等级 `z` 为 MapKit 地块缩放，0…19）：
  - `.hybrid`：`z <= 10` 渲染行政区划热度/遮罩；`z >= 11` 渲染精细街道迷雾（Z15/Z21 雾 pack）。
  - `.fineOnly`：始终走 `fogHandle.renderTileCGImage(z,x,y,useGcj02,style,opacity)`（不画行政区）。
  - `.regionsOnly`：始终 `shouldRenderRegion = true`，按 `regionLayerId(z)` 选层。
  - `.none`：不创建/移除 overlay，仅底图与轨迹。`FogMapRepresentable.swift:91-126,595-629`
- 行政区层级 `regionLayerId(forZoom:)`：`z<=3` → 0 国家；`z<=5` → 1 省/州；`z<=7` → 2 市/府；其余 → 3 区/县。`z` 是地图地块 z；用于渲染的区域 MVT 源层级 `mvtZ = min(10,max(0,z))`，`shift=max(0,z-mvtZ)`，`mvtX=x>>shift`、`mvtY=y>>shift`。即低缩放时把 Z0–Z10 的矢量图块放大/组合绘制，不请求 11+ 的 MVT。`FogMapRepresentable.swift:103-108,458-465`
- 雾 shroud 颜色与 opacity：`FogRenderStyle` 三种（draw 中 fallback 用）：暗幕 RGB(15,23,42)=`#0F172A`；深海蓝 RGB(10,25,55)=`#0A1937`；羊皮纸 RGB(238,232,218)=`#EEE8DA`。非 region 时 alpha=`fogOpacity/255`；region 时先用 factor `.regionsOnly ? 0.68 : 0.86` 再夹到 40…235（绘制调度中 `shroudAlpha` 夹 50…235）；冷启动无任何缓存时填该 shroud，不会闪白。`FogMapRepresentable.swift:110-126,313-318,463-465`
- 渲染性能/缓存：
  - 专用并发 `renderQueue` QoS `.userInteractive`；当前代 `NSCache` 上限 320 张、80 MB 原始字节；配置变化（策略/雾版本/行政区版本/选中 rid/纠偏/主题/浓度）`generation += 1`，把旧 cache 变为 `previousCache` 作为过渡桥，清空 inFlight，重绘。
  - 绘制时 `z = clamp(round(20 + log2(zoomScale)), 0, 19)`；若当前可见瓦片数 `>64`，逐级降 z 直到 ≤64。
  - 单瓦片命中：直接画缓存；否则 `drawFallback` 顺序：① 尝试下级 z+1 的四块子瓦片拼合（zoom out 时）；② 在当前 cache 向祖先最多回退 8 级裁切放大（zoom in 时）；③ 尝试 `previousCache` 精确/子/祖先；④ 仍无则填 fallbackShroud；同时异步 `scheduleTileRender` 生成新图并 `setNeedsDisplay(tileRect)`。
  - 调度：非行政区直接调用 `fogHandle.renderTileCGImage`（Rust FFI，256×256 预乘 RGBA）；行政区先查 `CloudSyncStore.cachedRegionMvtTileSync(z,x,y)` 内存命中则马上 `regionHandle.renderRegionTileCGImage(...)`；未命中则 `Task.detached` 异步 `fetchRegionMvtTile`（`CloudSyncStore` 内存→磁盘→网络），再渲染。
  - 区域绘制参数：`layerId`、`tileZ`、`tileX/Y`、`mvtZ/X/Y`、`useGcj02 = (gcjMode != .off)`、`shroudAlpha`、`selectedRid`（仅足迹模式传非 0，其他模式传 0）、`outSize = z<=12 ? 512 : 256`。
  - `fogRevision` / `regionRevision` 变化会进入 overlay 签名重配；`gcjMode == .off` 时 overlay 的 GCJ 标志为 false，其他模式为 true。完整签名：`strategy|fogRevision|regionRevision|selectedRegionRid|useGcj02|fogStyle|fogOpacity`。`FogMapRepresentable.swift:410-510,595-630`
- 在 Android 的自绘/MapLibre 后端要等价保留：同一 MapOverlayStrategy、同一 zoom→layer 映射、同一六个 shroud 色/alpha 规则、同一「区域图块只取 Z0–Z10」、同一带 GCJ 标志与选中区域高亮参数；性能优化路径可用 `TileProvider` + LruCache + 后台 Executor + 旧代缓存 fallback。

#### 7.9.3 轨迹与标记图层

| 图层 | 数据/触发 | 坐标与裁剪 | 样式 | 源码 |
|---|---|---|---|---|
| 全部轨迹 overview | 仅 `mode == .tracks`；遍历 `cloudSync.tracks`，对每个 `overview_coords` 子段（点数≥2）；签名样式/轨迹数/首 id/gcjMode 变化时重建 | overview 每点 `[lon,lat]` → `displayCoordinate` | `systemCyan` alpha 0.62，线宽 2.2，圆头圆角；level `.aboveLabels` | `FogMapRepresentable.swift:632-655,906-909` |
| 选中轨迹高亮 | `selectedTrackId != nil`；有全量 `selectedTrackFullPoints>=2` 时用全量，否则回退该云轨迹的 `overview_coords`。签名 = id + 全量点数 + gcjMode | 全量按 `stride=max(1,count/4500)` 下采样；相邻采样点若 `abs(Δlat)>0.025 || abs(Δlon)>0.025` 则断开，避免飞行/跳跃跨图拉直线；overview 按段 | `systemOrange`，线宽 4.2，圆头圆角；`.aboveLabels` | `657-708,910-912` |
| 起点/终点 | 仅全量点数≥2：first/last | `displayCoordinate` | 圆形徽章：S = `systemGreen` 底白边白字 11pt black，直径约 22；E = `systemRed` 同款；`canShowCallout=false` | `710-741,948-965,991-1008` |
| 回放位置 | `playbackPoint != nil`（选中轨迹有点时按当前索引） | 同上 | `systemOrange` 圆点外径 16 + 白边 3，标题「回放位置」；无 callout | `743-758,939-946,978-989` |
| 实时追踪器 | `liveCoord != nil` | 显示坐标纠正 | `systemBlue` 圆点外径 18 + 白边 3，标题「追踪器」，`canShowCallout=true` | `760-790,929-937` |
| 实时 EPE 圆 | `liveCoordinate != nil` 且 `1.0 < epe2dM < 1000.0` | 以显示坐标为圆心，半径米 | `systemBlue` 填充 alpha 0.14、描边 alpha 0.5、线宽 1.2；`.aboveLabels`；每次更新先移旧圆 | `760-790,919-924` |
| 实时轨迹 | `liveTrailSegments` 每段≥2；签名 = 段数/总点数/末点/gcjMode | 每段 `displayCoordinate` | `systemBlue`，线宽 3.5，圆头圆角；`.aboveLabels` | `792-812,913-915` |
| 空间查询 pin | `spatialQueryPinWgs != nil` | WGS pin 再 `displayCoordinate(live gcjMode)` | `MKMarkerAnnotationView`，系统 indigo，放大镜 glyph | `814-829,966-974` |

注：overview 只有在轨迹模式显示；选中轨迹高亮在三种模式下都显示；切到轨迹模式时 `onLongPress`、雾设置仍然可用。实时轨迹由 `BleManager` 按时间/位移切段：新段条件（breakPending、间隔>20s、跳变>250m），同段间隔<2.5m 丢弃，总点数上限 1200；断开/后台会标记断段，避免跨断线直线。`BleManager.swift:621-714`

#### 7.9.4 相机命令语义

- `MapCameraRequest.fitting`：先对 min/max 经纬度做 `displayCoordinate(mode)`；center 为二者平均；`dLat=max(minSpan, abs(lat2-lat1)*paddingFactor)`、`dLon=max(minSpan, abs(lon2-lon1)*paddingFactor)`；`span` 各夹到 140/170 度。`centered`：center=显示坐标，span 默认/指定。每次请求 UUID token 去重。`FogMapRepresentable.swift:7-54`
- 最终效果：fit 全部 `paddingFactor 1.25, minSpan 0.02`；fit 区域 `1.3, 0.04`（map 单位度）；选云/本地 `1.45, 0.01`；首次云 `1.8, 0.05`；实时定位 `centered span 0.008`；首次 live span 0.01。Android 映射到 MapLibre `CameraUpdateFactory.newLatLngBounds` 或 Google Maps `animateCamera`，GCJ 转换须在喂给相机之前同样执行。

### 7.10 离线瓦片、离线数据与坐标纠偏

**离线数据分层（Core 事实）**：

| 数据 | 缓存位置/机制 | 无网/未登录时可用性 |
|---|---|---|
| 云端 bootstrap（stats/tracks/visitedRegions） | Documents/CloudCache/bootstrap.json；启动 `loadOfflineCache()`；刷新先 `/api/bootstrap` 后 `/api/fog` | 可读最近一次缓存；带 GCJ/时间等呈现均由本地数据生成 |
| 全局雾 pack | CloudCache/global-fog.bin + fog.etag；`/api/fog` 带 `If-None-Match`，304 沿用旧缓存 | 可继续由 Rust `FogRendererHandle` 离屏生成 256×256 雾图块 |
| 云轨迹详细点 | CloudCache/tracks/<safeId>.gpsl0；选轨迹时优先解码本地，无则下载并写回 | 缓存过则可离线回放；没缓存但 overview 在，仍显示概览折线，点不可用 |
| 行政区 MVT | 内存 LRU 数量 256（`NSCache`，非字节上限），磁盘 CloudCache/mvt/<version>_<z>_<x>_<y>.mvt；版本来自 `/api/regions/tiles/version`（内存缓存）；in-flight 去重 | 先内存，后磁盘（即使未登录/离线），再需登录网络；失败返回空 Data，渲染器仍出统一 shroud/底色；204/404 也写空文件缓存 |
| EPO 星历包 | Application Support/EpoCache（见 §4.3.4） | 缓存后可离线推设备；自动刷新约 15 min 冷却、检查 manifest `generatedAt` 与字节数；`EpoCacheManager` 是独立于 CloudSync 的全局单例 |
| 普通底图瓦片 | **没有应用级离线包**；MapKit 自行处理系统缓存 | 完全离线时底图可能无图块，但雾/region/轨迹叠加仍可画；Android 若要求离线底图需自行打包或缓存 |

来源：`CloudSyncStore.swift:83-233,421-467,517-584`、`RustEtlBridge.swift:233-276`、`EpoCodec.swift:485-636`、`FogMapRepresentable.swift:565-593`。

**坐标纠偏（仅显示层）**：

- 数据文件（GPZ / GPSL0 / GPX）永远是 WGS-84；`CoordTransform` 明确只做视图转换。`CoordTransform.swift:6-7`
- `GcjCorrectionMode` 三值：
  - `auto`：`displayCoordinate` 调 `wgs84ToGcj02(lat,lon,ignoreBounds:false)`；中国粗框 `lon 72.004…137.8347, lat 0.8293…55.8271` 之外原样返回；`shouldApplyGcj` 同规则。
  - `forceOn`：`wgs84ToGcj02(..., ignoreBounds:true)`，无论地点均转换；`shouldApplyGcj` 总为 true。
  - `off`：identity；`shouldApplyGcj` false。
- 变换为经典 GCJ-02 近似公式：`a=6378245.0`、`ee=0.00669342162296594323`、`transformLat/Lon` 标准公式；`gcj02ToWgs84` 在框外原样，框内为 `2*wgs - wgs84ToGcj02(wgs)`（源码明确是近似，而非迭代反解）。`CoordTransform.swift:56-124`
- 影响面：所有 MapKit 折线/标记/EPE 圆心/相机中心/空间 pin（显示时）/实时地图/缩略快照/底图 overlay（`useGcj02 = mode != .off`）都会转换；**原始文本**仪表盘经纬度、Live HUD 的 WGS-84 行、文件坐标不转换；mini map 左下显示 `Apple 地图 · GCJ-02` 当实际 `shouldApplyGcj` 为真，否则 `Apple 地图 · WGS-84`（`MapViews.swift:36-37,56-68`；Live sheet 文案用「显示已纠偏 GCJ-02」/「显示原始 WGS-84」，`:264,292-301`）。
- Android：地图 SDK 大多使用 WGS-84（Google）或高德 GCJ-02/Baidu BD-09（国内厂商）。若用 MapLibre/Google 等 WGS-84 引擎，则**必须**复刻上述显示转换：路线/雾瓦片/区域 MVT/相机统一走同一个 `displayCoordinate`；离线 fog 图块生成参数带 `useGcj02`；若换用原生 GCJ 底图（高德），则需反过来避免二次偏移，并自行保证区域 MVT 与底图对齐。切模式时：
  - `mode auto/forceOn/off` 改后 overlay 重配、相机按当前所在状态不会自动重新 fit，除非用户操作；切换模式/选轨迹才会重新 fit。
  - 实时地图 sheet 的纠偏菜单切换后会立即 `recenter(animated:false)`；Explore 的纠偏只在 popover 里改，当前相机不自动移动。`MapViews.swift:209-226`、`ExploreMapView.swift:547-560`

### 7.11 实时地图预览、全屏实时地图、轨迹缩略图（`Views/MapViews.swift`）

#### 7.11.1 `LiveMiniMapPreview`（Dashboard 坐标卡）

- 高 172、圆角 14、1pt primary 8% 描边；SwiftUI `Map` 禁用交互（`interactionModes: []`）；以 `displayCoordinate` 为中心，span 0.0045°。`MapViews.swift:6-78`
- 内容：`displaySegments`（每段≥2）→ sky 3.5pt 圆头折线；`epeMeters` 在 `1 < e < 500` 时画 sky 16% 填充、55% 1pt 描边圆，半径米；中心 `TrackerPinView(course, isMoving: speedKmh >= 1.5)`；使用持久化底图样式。
- 左下角胶囊（10pt semibold，`.ultraThinMaterial`，h8/v4）：`corrected = shouldApplyGcj(lat,lon,gcjMode)` → `"Apple 地图 · GCJ-02"` 或 `"Apple 地图 · WGS-84"`；右下「全屏地图」`arrow.up.left.and.arrow.down.right` 同款胶囊，纯提示（整块按钮由父卡触发 sheet）。
- `TrackerPinView`（`:350-374`）：外圈 sky 24% 直径 28；内点 sky 直径 14 + 白边 2.2 + 黑 25% 阴影；运动中在点上方 14pt 偏移画 `arrowtriangle.up.fill` 8pt bold sky，按 course 旋转；静止不画箭头。

#### 7.11.2 `LiveTrackerMapSheet`

- 全屏覆盖，`NavigationStack`，标题「实时地图」inline；左上「完成」semibold dismiss；右上 `Menu` 当前 `shortLabel` caption semibold，列出 `GcjCorrectionMode.allCases` 的 `label`（带当前 checkmark），点击 light → 更新持久化 + `recenter(animated:false)`。`MapViews.swift:82-237`
- 地图：SwiftUI `Map(position:$cameraPosition)`，全屏忽略底部安全区；轨迹 sky 4pt 圆头；首段首点 `TrackEndpointDot("S", emerald)` 20×20 白边 2；当前点 `TrackerPinView`；EPE 圆 1…1000m sky 15% 填充/55% 1pt；内置 `MapCompass()` 与 `MapScaleView()`。`MapViews.swift:122-163,376-389`
- 右侧悬浮按钮列（间距 8，底部 VStack 内靠右）：
  - 样式菜单：40×40，`map.fill`，`.regularMaterial` 圆角 12；选项 标准/卫星混合/纯卫星带 checkmark，点击 light 更新持久化。
  - 定位跟随：40×40，`followTracker ? location.fill（sky）: location（primary）`；点击 light → `followTracker=true` → `recenter(animated:true)`。
  - 清除实时轨迹（仅 `liveTrailPointCount >= 2`）：40×40 `eraser.line.dashed`，点击 light → `ble.clearLiveTrail()`。无确认。
- 手势：`simultaneousGesture(DragGesture(minimumDistance:8).onChanged { followTracker=false })`；用户拖动即暂停自动跟随；再次点定位按钮恢复。
- 自动跟随：`onAppear` 立即 `recenter(animated:false)`；`onChange(ble.lastSysInfoAt)` 时若 follow 中则 `recenter(animated:true)`。
- `currentRawCoord` 优先级：`sysInfo.locationValid` → `ble.lastLiveTrailCoord` → `skyModel.lastGga` 有 lat/lon。这比 Explore 多一层 GGA 回退。`recenter` 用显示后坐标、span 0.005，`easeInOut 0.35` 或立即。`MapViews.swift:102-113,331-345`
- 底部 HUD（`liveTelemetryHUD`，`:261-329`）：`.regularMaterial` 圆角 18、padding h14/v12、spacing 8、1pt primary 8% 描边。上行四列等宽（标签 10pt secondary；值 caption bold 等宽单行最少缩 0.8），列间 Divider 高 24：
  - 「速度」：有效定位 `%.1f km/h`（max0）否则 `--`
  - 「海拔」：有效定位 `%.0f m` 否则 `--`
  - 「卫星 / EPE」：sats = info ? `"\(n)星"` : `--`；若有 lastEpe `"\(sats) ±%.1fm"` 否则 sats
  - 「轨迹点」：`liveTrailPointCount`
  - 次行：有 raw 时左 `WGS-84  %.6f, %.6f` 11pt 等宽 secondary；右 `显示已纠偏 GCJ-02`（emerald）或 `显示原始 WGS-84`（sky）10pt semibold；无 raw 时「等待追踪器定位…」caption secondary 左对齐。

#### 7.11.3 文件卡片里的 `TrackMiniMapPreview`

- 输入 `cacheId`（记录 UUID）与预览坐标（最多 160 点）。先显示 `TrackMiniCanvas` 占位；异步生成 MapKit 快照，成功后再显示图片并缓存（64 张 NSCache；key 含 cacheId、点数、gcjMode、style、colorScheme、size/task id）。`MapViews.swift:391-531`
- 快照：对显示坐标算 bbox；center 平均；span `max(0.004, 差值*1.48)`；`MKMapSnapshotter`，size=组件尺寸、scale=主屏 scale、`showsBuildings=false`、flat 对应底图配置、深浅 trait；失败则保留 offline Canvas 占位。渲染：先画路线白色 75%、5pt 圆头圆角描边，再 sky 3pt；起点 emerald 直径 9 + 白环 1.5、终点 rose 同款。圆角 12 + 1pt primary 8% 描边。
- Android 对等：优先使用离线 Canvas（无网络也能显示），有地图 SDK 时可选后台快照并缓存；不要依赖 Google Static Maps 网络，否则与离线占位体验不一致。图片跨尺寸需重生成。

### 7.12 Explore 空/加载/错误态

- 未登录 & 无云轨迹 & 无选中：抽屉只有登录引导；地图保留 LOD 徽章与模式胶囊；长按提示未登录；已选本地回放时仍显示播放条（无列表）。
- 已登录但云轨为空：抽屉头显示统计 0/0/0（或区域数），展开有搜索栏和「暂无云端轨迹，可在「同步」页上传」；空间查询成功零结果「附近暂无已入库的历史轨迹记录」。
- 轨迹加载：播放条右侧 mini spinner；期间不显示播放/倍速按钮；overview 立即可见。加载失败无错误条，只无播放控制。
- 雾设置：全部本地即时生效；无保存按钮、无错误态。MapKit 渲染失败由 fallback shroud/占位兜底。

---

## 8. 「同步」Tab：`FilesView`（同步与轨迹）

### 8.1 结构

- `NavigationStack > VStack(spacing:0)`，标题「同步与轨迹」，右上 `ConnectionPillButton` 打开设备选择器；背景 groupedBg。顶部 segmented `SourceTab`：`设备 Flash`（默认）/`本机离线 (N)`；只有本机项带 `trackStore.tracks.count` 括号数字。`FilesView.swift:3-35,100-108`
- `onAppear`：若已连接且 `entries.isEmpty`，`refreshDirectory(currentPath:"/")`；`onChange(ble.phase)` 变为 connected 且 entries 空时同样刷新。`FilesView.swift:109-118`
- Banners 在 segmented 下方按固定顺序出现，然后才是列表：下载进度 → 云入库阶段 → 成功状态 → 错误文本。`FilesView.swift:36-98`

### 8.2 Banner 与传输/入库消息

1. **下载进度**（若 `ble.activeDownloadProgress`）：`TransferProgressBanner`，左右 padding 16、bottom8；中止异步 `ble.abortDownload()`。显示文件名 label、速率、字节完成/总量、百分比、progress；无上传进度条（上传阶段由下面文字条显示）。
2. **云入库阶段**（若 `cloudSync.activeIngestStage`）：sky 12% 底圆角 10、h14/v9、水平 16/bottom8；左侧 `ProgressView` small + stage caption medium，最多两行。Core 阶段字符串（按执行顺序）：`"Rust 正在解析、压缩并光栅化轨迹…"`、`"正在拉取最新云端迷雾…"`、`"正在合并 Z15/Z21 全局迷雾…"`、`"正在匹配全球行政区划…"`、`"正在上传至云端…"`。`CloudSyncStore.swift:237-320`
3. **成功状态**（若 `statusBanner`）：emerald 12% 圆角 10，checkmark.circle.fill emerald + caption + Spacer + `xmark` caption2 清除按钮。
4. **错误信息**（若 `errorMessage`）：rose 12% 同布局，`exclamationmark.triangle.fill` rose + caption + Spacer + 清除按钮。

所有 banner 均为手动关闭（除下次动作主动清空/覆盖），无自动消失、无 Snackbar。Android 可保留内联 banner 结构；若做 Snackbar 需保证文案/持续可见性/可关闭等价。

### 8.3 设备 Flash 数据源

**未连接**（`!ble.phase.isConnected`）：`ContentUnavailableView` 图标 `externaldrive.badge.wifi`，标题「未连接追踪器」，说明「连接设备后即可浏览 Flash 轨迹并高速下载到本机离线保存」；胶囊主按钮 sky「连接设备」打开设备选择器。`FilesView.swift:124-136`

**已连接**（`:137-238`）：`List` insetGrouped。

- 顶部路径 Section：若 `currentPath != "/"` 显示 bordered small「返回上级」`arrow.uturn.left`（点击 `refreshDirectory(parentPath(of:currentPath))`）；当前路径 caption monospaced secondary；Spacer；右侧刷新按钮：loading spinner / `arrow.clockwise`，loading 时禁用。`parentPath`：去掉末尾 `/`（长度>1），取 deletingLastPathComponent，空则 `/`。`FilesView.swift:138-165,411-415`
- 刷新 `refreshDirectory(path)`：loading=true、清 error；`await ble.listDirectory(path:)`（RPC listDir，10s timeout）；成功才更新 `currentPath=path`、`entries=list`；失败设置 `errorMessage` 并保留旧路径/旧列表；结束 loading=false。`FilesView.swift:417-430`、`BleManager.swift:773-777`
- 空目录（`entries.isEmpty && !isLoadingDir`）：「目录为空」subheadline secondary。注意当正在加载且旧 entries 为空时不显示此文案（List 此时可能空，只显示顶部刷新 spinner）。
- 目录项：整行 Button → `refreshDirectory(entry.path)`；`folder.fill` amber，名称 body medium primary，Spacer，`chevron.right` caption tertiary。`FilesView.swift:173-188`
- 文件项：图标判断名称小写后缀 `.gpz` 或 `.gpsl0` → `point.topleft.down.curvedto.point.bottomright.up.fill`，否则 `doc.fill`；sky、宽 22；名称 subheadline semibold monospaced 单行尾部截断；若有 `size` → bytes caption2 等宽 secondary；Spacer；右侧胶囊 prominent sky 小按钮 `arrow.down.circle.fill` +「下载」，固定尺寸，`activeDownloadProgress != nil` 时禁用。文件行尾部 swipeActions destructive「删除」`trash` → `deleteDeviceEntry(entry)`。`FilesView.swift:189-232`
- 下载 `downloadEntry(entry)`：light；清 error/status；`await ble.downloadFile(path:)`（Core 优先支持 GPSL0 压缩下载，如设备具备 gpsl0Dl 能力；BulkDown 16KB credit 流式、20s/8s 看门狗、进度发布到 activeDownloadProgress）；然后 `trackStore.saveDownloaded(sourceName:rawData:)`：按 raw 类型保存 `.gpsl0`/原扩展，解码（GPZ/GPSL0），算统计（点数/距离/时长/爬升/起止时间戳等），生成 GPX（有点时），降采样最多 160 个预览点，插入本地列表首位并持久化 index；成功 success + `statusBanner="已保存 \(displayTitle)（\(pointCount) 点 · \(distance)）"`，`selectedTab=.local`；失败 error + `errorMessage="下载失败: …"`。下载完成后**不会删除 Flash 文件**。`FilesView.swift:432-448`、`BleManager.swift:973-1063`、`LocalTrackStore.swift:83-126`
- 删除设备文件 `deleteDeviceEntry`：无确认、无 light；`try await ble.deleteFile(path:)`；成功从 entries 移除、success haptic，无成功 banner；失败 error + `errorMessage=localizedDescription`。Core 发 DELETE_FILE RPC 并记日志。`FilesView.swift:519-530`、`BleManager.swift:779-782`

### 8.4 本机离线数据源

**空状态**（`trackStore.tracks.isEmpty`）：`ContentUnavailableView("暂无本机离线轨迹", systemImage:"tray", description:"从「设备 Flash」下载轨迹后，会自动解码并生成 GPX 保存在本机（亦可在系统「文件」App 中访问）")`。`FilesView.swift:242-249`

**有记录**（`:250-395`）：`ScrollView > LazyVStack(spacing:12)`，水平 16、上下 8。

- `pendingCount = tracks.filter { !$0.isUploaded }.count`；仅 `pendingCount>0` 时顶部 `cloudBatchBar(pendingCount:)`。
- 之后按 `trackStore.tracks` 顺序（最近下载在前；`LocalTrackStore.swift:52-59,123`）逐条 `TVCard`，卡内 VStack spacing 10：

1. **标题行**：左 VStack spacing 3：
   - 第一行 HStack spacing 6：`rec.displayTitle`（sourceName 去扩展名）headline monospaced，单行中间截断；若 `isCompressedSource` 小徽章「GPSL0」10pt bold，indigo 16% 胶囊；若 `isUploaded` 徽章 `checkmark.icloud.fill` +「已入库」emerald 16% 胶囊（10pt semibold）。
   - 第二行 caption2 secondary 单行：`"下载于 \(downloadedAt .abbreviated/.shortened) · \(bytes(rawByteCount))"`。
   - Spacer；右侧 `Menu` 标签 `ellipsis.circle.fill` title3 secondary。菜单项顺序：若 `gpxURL` 存在 → `ShareLink(item:gpxURL)`「导出 / 分享 GPX」`square.and.arrow.up`；始终有 `ShareLink(item:rawURL)`「导出原始文件」`doc`；destructive「删除本机缓存」`trash` → `trackStore.delete(rec)`（直接删除 raw 与 GPX 文件、从 tracks 移除、写 index；无确认）。菜单动作不拦截触感。`FilesView.swift:258-313`
2. **地图预览**（仅 `previewCoords.count >= 2`）：整块 Button，light → `onPreviewInExplore?(rec)`。`TrackMiniMapPreview(cacheId:rec.id.uuidString,coords:previewCoords)` 高 122；右上叠加 `.ultraThinMaterial` 胶囊 `play.circle.fill` +「在探索地图回放」10pt semibold sky，外边距 6。`FilesView.swift:315-333`
3. **统计条**：HStack spacing 0，每个 statPill 三等分：`point.3.connected.trianglepath.dotted` +「`pointCount` 点」；`road.lanes` + distance；`clock` + duration（注意不是海拔爬升）；每个图标 caption2 secondary、文字 caption medium 等宽 secondary；整条 `primary 4%` 圆角 10、h10/v7。`FilesView.swift:335-348,397-407`
4. **操作行 HStack spacing 10**：
   - 入库/重新入库按钮：`isUploading = cloudSync.ingestingRecordIds.contains(rec.id)`；loading 显示 mini spinner，否则 `rec.isUploaded ? arrow.clockwise.icloud : icloud.and.arrow.up.fill`；文字 `isUploading ? "入库中" : (rec.isUploaded ? "重新入库" : "云端入库")`；subheadline semibold 单行居中、maxWidth、高 26；prominent，tint 已入库 indigo / 未入库 sky；`isUploading || !cloudSync.ingestingRecordIds.isEmpty` 时禁用（**任一记录入库时，所有记录的入库按钮都禁用**）。动作 `ingestRecord(rec)`：若未登录，error haptic + `errorMessage="尚未登录云端账号，请先前往「工具」页完成 Cloudflare Access 登录"` 并 return；否则 light、清 banners，异步 `cloudSync.ingestLocalTrack(rec,trackStore:)`；成功 success + `statusBanner="已入库 \(title)（\(point_count) 点 · \(distance)）"`；失败 error + `errorMessage="入库失败: …"`。`FilesView.swift:350-371,482-501`
   - 若 `gpxURL` 存在：`ShareLink(item:gpxURL)`「导出 GPX」`square.and.arrow.up`，bordered emerald，subheadline semibold 单行，等宽、高 26。若 GPX 不存在仅入库按钮占满。
- **批量栏 `cloudBatchBar`**（仅 `pendingCount>0` 时出现；若未登录仍有 pending，也会出现引导卡）：`TVCard` 内 HStack spacing 10：`cloudAuth.isSignedIn ? icloud.and.arrow.up.fill sky : icloud.slash secondary` title3；文字 VStack：标题 `signedIn ? "有 \(pending) 条本地轨迹尚未入库" : "登录云端即可一键入库"`；副标题 `signedIn ? "本机 Rust 自动完成 GPSL0 压缩、迷雾合并与行政区匹配" : "请前往「工具」页使用 Cloudflare Access 登录"`。Spacer；仅 signedIn 时右侧 sky prominent 胶囊小按钮「全部入库」，`cloudSync.ingestingRecordIds` 非空时禁用；点击 `ingestAllPending()`：light、清 banners、`await cloudSync.ingestAllPending(trackStore:)`；遍历所有 `!isUploaded` 本地记录顺序入库；`failed == 0` → success + `statusBanner="全部入库完成：成功 \(succeeded) 条轨迹"`；否则 error + `errorMessage="入库完成：成功 \(succeeded) 条，失败 \(failed) 条（\(lastError ?? "")）"`。`FilesView.swift:450-480,503-517`、`CloudSyncStore.swift:402-417`

> 说明：未登录时批量栏没有「全部入库」按钮，只作引导；单条「云端入库」按钮在未登录时仍可点击，随后才由 `ingestRecord` 在错误栏提示。

### 8.5 Files 页动作/反馈速查

| 触发 | 前置/禁用 | 调用 | 成功 | 失败 |
|---|---|---|---|---|
| 连接设备 | 未连接 | 打开 picker | — | — |
| 返回上级 / 文件夹 / 刷新 | loading 时刷新禁用 | `ble.listDirectory(path:)` | 更新 path/entries | `errorMessage=localizedDescription`，保留旧列表 |
| 文件下载 | 有任意下载进行时禁用 | `ble.downloadFile(path:)` + `trackStore.saveDownloaded` | 成功状态栏「已保存 …（N 点 · 距离）」并切到本机离线 | 「下载失败: …」 |
| 中止下载 | banner 存在 | `ble.abortDownload()` | 清进度并抛 aborted 给下载任务，关闭 banner | 下载 catch 设置「下载失败: …」 |
| 右滑删除设备文件 | 无确认 | `ble.deleteFile(path:)` | 本地移除行 | 原始 localizedDescription |
| 导出/分享 GPX | 本机记录有 gpx 文件 | 系统 `ShareLink` | 系统分享面板 | 系统决定 |
| 导出原始文件 | 始终 | 系统 `ShareLink` | 系统分享面板 | 系统决定 |
| 删除本机缓存 | 无确认 | `trackStore.delete(rec)` | 删除 raw + gpx、更新索引 | 无 UI 错误（Core 用 `try?`） |
| 在探索地图回放 | preview≥2 点 | 回调 Root | 切探索、本地解码回放 | 地图页无错误条 |
| 云端入库/重新入库 | 任意 ingesting 时禁用；未登录仍可点后报错 | `cloudSync.ingestLocalTrack(rec,trackStore:)` | 「已入库 …」+ 已入库徽章/重新入库 | 「入库失败: …」或未登录提示 |
| 全部入库 | 仅登录时按钮存在；ingesting 中禁用 | `cloudSync.ingestAllPending(trackStore:)` | 「全部入库完成：成功 N 条轨迹」；部分失败则 rose 汇总 | rose 汇总及 lastError |

### 8.6 Cloud 登录 UI 在 Files 的入口

Files 不包含登录表单；仅在未登录时出现两处引导：

- 批量栏「登录云端即可一键入库 / 请前往「工具」页使用 Cloudflare Access 登录」；
- 点单条入库时的错误条「尚未登录云端账号，请先前往「工具」页完成 Cloudflare Access 登录」。

真实登录控件在 §9.2 `ToolsView.cloudSyncCard`。

---

## 9. 「工具」Tab：`ToolsView`（工具与云端）

### 9.1 结构

`NavigationStack > ScrollView > VStack(spacing:14)`，水平 16、垂直 12，背景 groupedBg；导航标题「工具与云端」，右上 `ConnectionPillButton` 打开设备选择器。三张 `TVCard` 顺序固定：`cloudSyncCard` → `findMyCard` → `consoleLogsCard`。`ToolsView.swift:16-41`

- 本地状态：`findMyEnabled: Bool?`、`findMyBundle: FindMyKeyBundle?`、`findMyBusy=false`、`findMyMessage: String?`、`showConfirmProvision=false`。
- `onAppear` 若已连接则 `refreshDeviceToolStates()`；`onChange(ble.phase)` 变为已连接时同样调用；`refreshDeviceToolStates` 仅用 `try? await ble.getFindMyStatus()` 更新 `findMyEnabled`（无错误 UI）。`ToolsView.swift:42-51,367-373`
- `SafariAuthSheet` 绑定 `cloudAuth.activeSafariAuth`，关闭回调 `cloudAuth.cancelLogin()`，忽略安全区。`ToolsView.swift:29-34`

### 9.2 工具一：Traceveil 云端同步（Cloudflare Access 登录 UI）

#### 9.2.1 已登录态

- 标题行：`icloud.and.arrow.up.fill` +「Traceveil 云端同步」headline sky；右侧胶囊「已登录」emerald 16% 底 / emerald 字。`ToolsView.swift:67-90`
- 凭据信息盒（若 `cloudAuth.credentials != nil`）：`primary 4%` 圆角 12、padding 10。
  - 第一行：`person.crop.circle.badge.checkmark` emerald；名称 `creds.email ?? (creds.localDev ? "本地开发模式" : "Cloudflare Access 已授权")` subheadline semibold 单行；下一行 `creds.url` caption2 monospaced secondary 单行中间截断。
  - 若 `cloudSync.stats`：一行三个 Label（caption2 等宽 secondary，间距 12；窄屏可能换行/拥挤）：`point.topleft.down.curvedto.point.bottomright.up`「`trackCount` 条轨迹」；`cloud.fog.fill`「`%.1f` km² 迷雾」；`globe.asia.australia.fill`「`visitedRegions.count` 区域」。
  - 若 `lastSyncedAt`：caption2 tertiary「上次同步：\(abbreviated/shortened)」。
- 按钮行 HStack spacing 10：左侧 prominent sky 全宽高 32：若 `isRefreshing` spinner + label；`arrow.triangle.2.circlepath` +「刷新云端数据」subheadline semibold 单行；`isRefreshing` 禁用。点击 light → `Task { await cloudSync.refreshFromCloud(trackStore:) }`。右侧 destructive bordered「退出」：light → `await cloudAuth.logout()` → `cloudSync.clearOfflineCache()`（清 CloudCache、stats/tracks/regions、fog、MVT，取消 MVT 任务；不清本地 Documents/Tracks）；无确认对话框。`ToolsView.swift:92-160`、`CloudAuthManager.swift:784-804`、`CloudSyncStore.swift:143-159`

#### 9.2.2 未登录态

- 标题行右侧胶囊「未登录」secondary 14% 底 / secondary 字。
- 表单 VStack spacing 8：
  - 标签「服务器地址」caption medium secondary。
  - `TextField` 占位 `https://your-traceveil.example.com`，绑定 `cloudAuth.serverUrlInput`（写入 UserDefaults），禁止自动大写/纠错，URL keyboard，subheadline monospaced，h12/v10，`primary 5%` 圆角 10。初始值：已保存输入优先，否则已存凭据 URL，否则空。`CloudAuthManager.swift:400-429`
  - 说明 caption2 secondary：「通过 Cloudflare Access Managed OAuth 登录（与 CLI 相同机制，Token 安全存于系统钥匙串）」。
  - prominent sky 全宽高 34 按钮：`isAuthenticating` 时 small spinner +「正在授权…」否则 `lock.shield.fill` +「Cloudflare Access 登录」；`isAuthenticating` 或输入 trim 后为空时禁用。点击 light → Task：`let creds = try await cloudAuth.startLogin()`；成功 success haptic + `await cloudSync.refreshFromCloud(trackStore:)`；`catch CloudAuthError.cancelled` 仅清 `authStatusMessage`（不震动）；其他 error hapticError + `cloudAuth.authError=localizedDescription`。`ToolsView.swift:161-206`
- 卡片底部消息区：`authStatusMessage`（caption secondary）；`authError ?? cloudSync.syncError`（caption rose）。`ToolsView.swift:208-217`

#### 9.2.3 CloudAuthManager 实际 UI 流程（给 Android 登录实现）

`ios/Traceveil/Core/CloudAuthManager.swift:492-680,682-782`：

1. 校验/规范化 URL：trim；无 `://` 补 `https://`；仅允许 http/https 且有 host；去 query/fragment、去尾部斜杠；失败 `invalidServerUrl` →「请输入有效的服务器地址（例如 https://your-domain.com）」。`normalizeBaseUrl:431-449`
2. 状态：`isAuthenticating=true`，`authError=nil`，`authStatusMessage="正在探测 Cloudflare Access OAuth…"`；defer 复位授权中、清 `activeSafariAuth`、取消 loopback。
3. 探测 `GET {base}/api/agent/me`，Accept JSON，timeout 15，**不跟随重定向**（自定义 NoRedirectDelegate）。
   - HTTP 200 且 JSON `local_dev == true`：直接创建 localDev 凭据（过期 Int.max，email `local-dev`），保存，状态「已连接本地开发服务器」。
   - HTTP 200 但非 local_dev：报 discoveryFailed「目标返回 200 但未启用 Cloudflare Access 保护」。
4. Discovery：优先取 401/3xx 响应头 `WWW-Authenticate` 中 `resource_metadata="..."`，否则默认 `{base}/.well-known/cloudflare-access-protected-resource/`；3xx 无元数据报错；GET 元数据取 `authorization_servers[0]` 或 `team_domain` → auth server；GET `{authServer}/.well-known/oauth-authorization-server`，要求 `registration_endpoint`。Resource 取 protected-resource 元数据的 `scheme://host[:port]`，否则 baseUrl。
5. 启动本机 loopback HTTP 回调监听：IPv4 `127.0.0.1` 优先端口 8400，最多尝试 11 个顺序端口后由系统分配；同端口尽力绑定 IPv6 `::1`；`redirectUri = http://localhost:<port>/callback`。回调等待超时 300s；校验 state；`error` query 报错；只处理 `/callback`；成功返回简单深色 HTML「Traceveil 授权成功 / 正在自动返回 App…」，其余状态显示 400 HTML 错误页。`CloudAuthManager.swift:114-320`
6. 动态客户端注册：POST registration_endpoint JSON，两种尝试（先带 `refresh_token` grant 与 `resource`，再退化为仅 authorization_code）；字段 `redirect_uris:[redirectUri]`、`token_endpoint_auth_method:"none"`、`response_types:["code"]`、`client_name:"Traceveil iOS"`；取 `client_id`/可选 `client_secret`。`808-852`
7. PKCE：verifier 为 48 随机字节 base64url；challenge=SHA256(verifier) base64url，且源码重试保证 challenge 首字符字母或数字以满足 Cloudflare 约束；state 16 随机字节 base64url。授权 URL 参数：client_id、redirect_uri、response_type=code、code_challenge、code_challenge_method=S256、resource、state。状态先「正在注册临时 OAuth 客户端…」，构造完成后「请在弹出的页面完成 Cloudflare Access 登录…」并设置 `activeSafariAuth=URL`。`451-488,611-639`
8. 打开系统 `SFSafariViewController`（非 WebView）：`entersReaderIfAvailable=false`，`dismissButtonStyle=.cancel`；用户点 Done/Cancel 触发 `safariViewControllerDidFinish → cancelLogin()`，取消 loopback → 抛出 `.cancelled`。
9. 收到 code 后清 `activeSafariAuth`，状态「正在换取访问凭证…」；POST token endpoint `application/x-www-form-urlencoded`：grant_type=authorization_code、code、client_id、redirect_uri、code_verifier、resource、可选 client_secret；读取 access_token/refresh_token/expires_in。用 access token 调 `/api/agent/me` 取 email/sub（尽力而为，失败用 JWT payload 的 email/sub）。
10. 凭据保存 Keychain（service `moe.mgt.traceveil.cloud`，account `cf_access_oauth_credentials_v1`，`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`），`credentials` 发布，状态「已登录 \(creds.email ?? baseUrl)」。`CloudAuthManager.swift:58-98,676-679,913-955`
11. 后续 `validAccessToken` 在过期前 60s 自动 refresh（in-flight 去重）；`authorizedData` 遇 401 且有 refresh_token 强制刷新并重试一次；refresh 无 refresh_token 报「无 refresh_token，请重新登录」。`689-782`
12. Android 建议：Custom Tabs（`androidx.browser`）+ AppAuth/自实现 PKCE + loopback 回调（或与服务端注册匹配的 custom scheme）；不要用 WebView。Keystore/EncryptedSharedPreferences 存凭据，DataStore 只存 serverUrl 文本。OAuth 动态客户端注册对 `client_name`/redirect 的兼容性需与服务端联调；错误文案沿用 `CloudAuthError` 中文映射（`CloudAuthManager.swift:30-54`）。

### 9.3 工具二：Apple Find My 离线定位

- 标题行：`airtag.radiowaves.forward.fill` +「Apple Find My 离线定位」headline sky；右侧若 `findMyEnabled != nil`：`true` →「已启用」emerald/emerald 胶囊；`false` →「未配置」secondary/secondary 15%。未连接/未查询到状态时为 nil，不显示胶囊。`ToolsView.swift:222-240`
- 若 `findMyBundle != nil`：`primary 4%` 圆角 10、padding 10，左对齐：第一行 `"公钥: \(bundle.publicKey.hexString.prefix(24))…"` caption monospaced（只显示公钥 hex 前 24 个字符 + 省略号）；第二行 `Epoch: \(bundle.epochDate.formatted(.abbreviated/.shortened))` caption2 secondary。`ToolsView.swift:242-253`
- 三按钮行 HStack spacing 8，等宽、高 26、caption semibold 单行：
  1. 「读取」`arrow.down.doc`，bordered；`!ble.phase.isConnected || findMyBusy` 禁用。`readFindMyFromDevice()`（`:375-394`）：**无 light**，busy=true；`findMyEnabled = try await ble.getFindMyStatus()`；`findMyKeys = try await ble.readFindMyKeys()`：返回 bundle → 设置、消息「已从设备读取 Find My 密钥」、success haptic；返回 nil → 消息「设备尚未写入有效的 Find My 密钥」（不改 haptic）；catch → error haptic、消息「读取失败: …」；结束 busy=false。
  2. 「新密钥」`key.fill`，bordered；`findMyBusy` 禁用。点击 light → 本地 `FindMyKeyCodec.generate()`（P-224 secp224r1 私钥 28B，公钥 57B `0x04||x||y`，对称密钥 SK0 32B，epoch = 当前 Unix 秒向下取整到 900s；不写设备不读设备）；设 `findMyBundle`；消息「已生成新的 P-224 密钥对，建议先导出备份再写入设备」。`ToolsView.swift:268-280`、`FindMyKeyStore.swift:48-66`
  3. 「写入」`arrow.up.doc`，prominent sky；`!ble.phase.isConnected || findMyBundle == nil || findMyBusy` 禁用。点击仅置 `showConfirmProvision=true`。`ToolsView.swift:282-293`
- Alert（`:52-61`）：标题「写入新的 Find My 密钥？」；message「将覆盖设备上的 Find My 密钥。请务必先导出 JSON 备份，否则将无法解密历史位置报告。」；按钮「取消」（cancel）、「写入设备」（destructive，仅当 bundle 非空调用 `provisionFindMy(bundle)`）。`provisionFindMy`（`:396-410`）：busy=true；`try await ble.writeFindMyKeys(bundle)`（RPC WRITE_FINDMY_KEYS 0x09，68B 打包：私钥28 + SK0 32 + epoch UInt64 LE）；然后 `findMyEnabled = try? await ble.getFindMyStatus()`；消息「密钥写入成功！」+ success haptic；catch error haptic +「写入失败: …」；busy=false。不自动导出。
- 若 bundle 非空：`ShareLink(item: bundle.exportJson(), subject: Text("Traceveil Find My Keys"), preview: SharePreview("findmy_keys.json"))`，label `square.and.arrow.up` +「导出 JSON 密钥备份」caption semibold 全宽，bordered emerald。JSON 字段（pretty + sortedKeys，扩展名通过 preview 名体现）：`private_key`（hex 56 字符）、`public_key`（hex 114 字符，含 04 前缀）、`symmetric_key`（hex 64 字符）、`epoch`（Unix 秒整数）、`epoch_iso`（ISO8601 无小数秒，UTC `Z`）。`ToolsView.swift:296-308`、`FindMyKeyStore.swift:17-32`
- 若有 `findMyMessage`：卡片底部 caption secondary。`ToolsView.swift:310-315`
- 危险语义：未导出直接写入会丢失解密历史报告的能力；Android 必须保留同一确认 AlertDialog，文案原样；导出用 `ACTION_SEND` / `CreateDocument` 生成 `findmy_keys.json`（FileProvider 临时授权），确保 `epoch` 为整数而非字符串。

### 9.4 工具三：蓝牙通信日志

- 标题行：`terminal.fill` +「蓝牙通信日志 (\(ble.logs.count))」subheadline semibold；Spacer；右侧无边框「清空」caption secondary → `ble.clearLogs()`，无确认。`ToolsView.swift:321-331`
- 空：caption secondary「暂无日志」。`ToolsView.swift:333-336`
- 有：`ble.logs.suffix(30).reversed()`，**最新在最上**，最多 30 条；每条 HStack 顶部对齐 spacing 6：时间 `item.time.formatted(.omitted/.standard)` 10pt monospaced tertiary；消息 11pt monospaced，按 level 着色：`.info` primary、`.ok` emerald、`.warn` amber、`.error` rose，左对齐占满宽。无独立滚动容器，随卡片增长。`ToolsView.swift:337-363`
- Core：`BleManager.log` 追加 `BleLogEntry(time, level, message)`，最多保留 250 条；`clearLogs()` 清空数组。`BleManager.swift:22-28,248-257`。日志内容由 Core 产生（连接/扫描、RPC 成功/失败、遥测开关、下载中止、A-GNSS、Find My、GPS 唤醒等）。Android 对应一个线程安全 ring buffer，UI 只读。

### 9.5 Tools 状态汇总

- Cloud：登录中按钮禁用+spinner+「正在授权…」；Safari sheet 打开中状态文本「请在弹出的页面完成 Cloudflare Access 登录…」；取消清理消息；登录后卡片切到凭据盒；刷新中按钮 spinner 禁用；刷新失败显示 `syncError`；退出无确认且同时清云缓存。
- Find My：未连接时仅「新密钥」可用；读取/写入禁用；忙碌时三按钮禁用（新密钥禁用、读取/写入禁用）但 Alert 只在空闲时触发；错误/成功都在 `findMyMessage` 单行 caption；清状态不清消息。
- Logs：无 loading/error，仅空文本或最多 30 行。

---

## 10. Android Jetpack Compose（Material 3 Expressive）实现蓝图

### 10.1 建议的页面与文件拆分

以下以现有 Android 包名 `com.example.traceveil` 为基准（可整体重命名）；保持 UI 与系统服务分层，避免把 BLE、HTTP、Rust/JNI 写进 Composable。

```text
android/app/src/main/java/com/example/traceveil/
├─ MainActivity.kt                    // edge-to-edge，setContent { TraceveilApp() }
├─ app/TraceveilApp.kt               // 根状态/DI、四个 Tab、全局 DevicePicker sheet、pendingLocalReplay
├─ navigation/RootDestination.kt      // Device / Explore / Sync / Tools + 跨 Tab 事件
├─ ui/theme/                          // Color.kt, Type.kt, Shape.kt, Dimens.kt, Theme.kt, Motion.kt
├─ ui/components/                     // TvCard, MetricTile, ConnectionPill, RssiBars, TransferProgressBanner,
│                                     //   SectionBanner, EmptyState, TvSegmentedRow, TrackMiniCanvas,
│                                     //   TrackerPin, TrackEndpointDot, TrackMiniMapPreview
├─ feature/device/
│  ├─ DeviceHubScreen.kt              // 顶栏 + 概览/GNSS 分段
│  ├─ DeviceOverviewScreen.kt         // DisconnectedHero / ConnectedHero / TelemetryGrid / CoordinatesCard / QuickControlsCard
│  ├─ DeviceAgnssCard.kt              // 两套分支 + 四阶段进度面板
│  ├─ GnssSignalScreen.kt             // 卡片顺序与状态
│  ├─ GnssCharts.kt                   // SkyPlotCanvas, DriftScatterCanvas, Cn0TrendCanvas, ConstellationGlyph
│  ├─ DevicePickerSheet.kt
│  └─ DeviceViewModel.kt / DeviceUiState.kt
├─ feature/explore/
│  ├─ ExploreScreen.kt                // 地图互操作 + 浮层 HUD + 顶层手势连接
│  ├─ ExploreViewModel.kt             // 模式/图层/选中轨迹/回放/空间查询/相机命令流
│  ├─ ExploreMapView.kt               // AndroidView(MapLibre) + Camera/Overlay/Fog 桥接
│  ├─ ExploreDrawer.kt                // 3-detent AnchoredDraggable + stats + search
│  ├─ TrackListPane.kt / RegionBrowserPane.kt
│  ├─ PlaybackBar.kt
│  ├─ FogSettingsPopover.kt
│  └─ LiveTrackerMapDialog.kt         // 从 Dashboard 进入的实时地图
├─ feature/sync/
│  ├─ FilesScreen.kt                  // 同步与轨迹
│  ├─ DeviceFlashPane.kt / LocalTracksPane.kt
│  ├─ TrackCard.kt / CloudBatchBar.kt
│  └─ FilesViewModel.kt
├─ feature/tools/
│  ├─ ToolsScreen.kt                  // 云端同步 / Find My / 日志
│  ├─ CloudSyncCard.kt / FindMyCard.kt / ConsoleLogsCard.kt
│  └─ ToolsViewModel.kt
├─ core/ble/                          // BleManager-like: scan/connect/mux/transfer/telemetry demand
├─ core/cloud/                        // CloudAuthManager-like, CloudSyncStore-like, OAuth loopback/Custom Tabs
├─ core/tracks/                       // LocalTrackStore-like (SAF/FileProvider/MediaStore 选择见 §10.5)
├─ core/epo/                          // EpoCacheManager, CasicAgnssCodec, phone location helper
├─ core/gnss/                         // NmeaParser, GnssSkyModel
└─ core/etl/                          // TrackCodec/GPZ/GPSL0, fog/region 渲染桥接（JNI 或 Kotlin 对等）
```

如果实际 Android 工程改用多模块（`:app`、`:core:ble`、`:core:cloud`、`:feature:*`），页面边界与上述一一对应即可。不要保留当前模板的 `MainScreen`/`MainScreenViewModel` 示例。

### 10.2 组件映射速查

| iOS / SwiftUI | Compose / Material 3 Expressive 建议 | 备注 |
|---|---|---|
| `TabView` + `.tabItem` | `Scaffold(bottomBar = { NavigationBar { 4×NavigationBarItem } })`；需要 Expressive 时可换对应版本的 `ShortNavigationBar`/`NavigationBar` 并保留 4 项顺序 | 选中图标用 filled、未选中 outlined；tint sky；不显示 badge |
| `TVCard` | `Surface(shape = RoundedCornerShape(18.dp), color = surface, border = BorderStroke(1.dp, onSurface.copy(.06f)))` + `padding(16.dp)` | 用自定义 `TvCard` 而不是默认 `ElevatedCard` 的阴影，以保持平面描边风格 |
| `MetricTile` | 自定义 `Surface` 圆角 16，内部三行；布局 `Column(Modifier.padding(12.dp))` | 固定 detail 占位避免网格跳动 |
| `Picker(.segmented)` | `SingleChoiceSegmentedButtonRow` + `SegmentedButton`，或 Material 3 Expressive `ToggleButton` 组 | 设备概览/GNSS、Files 来源、GNSS 排序、A-GNSS 配置、雾主题/分级/纠偏均可复用 |
| 模式胶囊（Explore 三模式） | `Surface(Capsule)` + `Row` 三个 `ToggleButton`/自定义 `Box.clickable`，`animateColorAsState` | 必须保留图标+文字、sky 实底白字、弹簧切换 |
| 主/次/危险按钮 | `Button` / `OutlinedButton` / `FilledTonalButton`，`ButtonDefaults` 圆角/高度 | 胶囊按钮用 `RoundedCornerShape(50)`；iOS 小号按钮要显式定高 26/32/34dp |
| `Label` / `Image(systemName:)` | `Icon(Icons.Rounded.*, contentDescription)` + `Text` | 对照 §2.6；若图标名不完全一致优先语义 |
| `ProgressView(value:)` / 不确定 | `LinearProgressIndicator(progress = { fraction }, color = sky)` / 无 progress 重载；`CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)` | 轨道色可 `surfaceVariant`/`onSurface.copy(.08f)`；Mini spinner 约 12–16dp |
| `Sheet(.medium,.large)` | `ModalBottomSheet(skipPartiallyExpanded=false)` + `rememberModalBottomSheetState` | DevicePicker 为两档 BottomSheet；实时地图 iOS 用普通 `.sheet` + 内部 NavigationStack，可 `Dialog(usePlatformDefaultWidth=false)` 或全高 Sheet |
| `Menu` | `DropdownMenu` + `DropdownMenuItem`（当前项 trailing `Icons.Rounded.Check`） | 地图样式、清空/轨迹卡片更多菜单 |
| `.popover` | 靠右锚定的 `Popup`（`Surface` 宽约 272dp，圆角 16，`shadowElevation`）或 `Dialog`；小屏可退化为 `ModalBottomSheet` | 保留雾分级/主题/浓度/纠偏四项 |
| `AlertDialog` / `.alert` | `AlertDialog(confirmButton=TextButton("写入设备", color=rose), dismissButton=TextButton("取消"))` | 唯一 Find My 写入确认；其他删除/退出不加确认以对等 |
| `DisclosureGroup` | `Surface` 内 `clickable` 标题行 + `AnimatedVisibility(expanded)`/简单 if | NMEA 卡，默认折叠，展开展示最后 25 行 |
| `Toggle`（开关） | `Switch` | 自动续期、autoReconnect、showAllNus |
| `Toggle(.button)`（方位扇区） | `FilterChip(selected=..., label={Text("方位扇区")})` 或 `ToggleButton` | sky 选中色 |
| `ShareLink` | `ShareCompat.IntentBuilder`/`Intent.ACTION_SEND` + `FileProvider`；或 `CreateDocument` 保存副本 | 导出 GPX、原始文件、Find My JSON；Android 无 UIActivityViewController 的原生副本 |
| 系统剪贴板 | `LocalClipboardManager` / `ClipboardManager.setPrimaryClip` | 坐标 `"lat, lon"`；Android 13+ 系统自带复制提示，仍可保留卡片 feedback 文本 |
| Canvas（Sky/Drift/Trend/Tracks） | `Canvas(Modifier.fillMaxWidth().height(...))` + `DrawScope`；`drawCircle/drawPath/drawLine/drawRoundRect`；文本用 `TextMeasurer` 或叠加 `Text` | 需按 dp 换算 pt：`with(LocalDensity.current) { 10.sp.toPx() ... }`；表格中的半径/线宽直接当 dp；保持经纬度比例与 y 翻转 |
| `UIViewRepresentable MKMapView` | `AndroidView(factory = { MapLibre MapView(...) }, update = ...)` + `DisposableEffect` 绑定 Lifecycle | 见 §10.4；若选 Google Maps Compose 则改用 `GoogleMap` 的 `CameraPositionState`/`TileOverlay`/`GroundOverlay`/`Marker` |
| `onAppear/onDisappear` 副作用 | `LaunchedEffect(Unit)`、`DisposableEffect`、`repeatOnLifecycle` | Telemetry demand 在 Activity/Process 生命周期订阅，不绑在 Composable 重组 |
| `@EnvironmentObject` 多 store | 单一 `AppContainer` + ViewModel 依赖注入（手动 DI / Hilt 皆可），`StateFlow` 拼装 UI State | 页面之间只通过 Root 的 `pendingLocalReplay`/Tab 事件传值 |

### 10.3 状态、事件与根导航

- 建议根层只维护：`selectedTab: StateFlow<RootTab>`、`showDevicePicker: Boolean`、`pendingLocalReplay: StoredTrackRecord?`、`didInitialCloudRefresh`。Tab 切换事件用密封类 `RootEvent.OpenTab(tab, payload)`，避免各页直接互相引用 ViewModel。
- 每个功能页一个 `UiState`（不可变 data class）+ `UiEvent`（intent sealed interface）+ `StateFlow`；一次性反馈（成功/错误条、触感、share intent）用 `Channel<UiEffect>` 或共享 `Flow`，但**明文 banner 要留在 state 里直到清除/覆盖**。
- 设备页需要合并 `BleManager`（phase、sysInfo、helloInfo、trackProfile、下载/EPO 传输phase、logs/autoRenew）、`GnssSkyModel`、`EpoCacheManager`；可用 `combine` 生成 `DeviceUiState`/`GnssUiState`，避免每个卡片直接读 5 个 provider。
- A-GNSS 用单一 `AgnssTransferPhase` 密封类（Idle/Preparing/UploadingBle/WritingFlash/InjectingCasic），界面只按一个状态渲染一种面板，避免源码注释所说的多进度条冲突。
- Map/Explore ViewModel 输出一次性 `CameraCommand`（带 token/seq）与持久化 UI 状态；地图容器消费后 ack，或通过 `SharedFlow(extraBufferCapacity=1)` 防重复执行。回放协程放在 ViewModel `viewModelScope`，离开探索页时停止，但保留 selected/playbackIndex（与 iOS 对等）。
- 进程被回收恢复：优先恢复 `selectedTab` 与 `pendingLocalReplay`（可用 `SavedStateHandle`）；地图相机与播放进度按普通内存状态处理；OAuth 登录中的 loopback 失败应复位 `isAuthenticating`。

### 10.4 地图引擎与离线策略（必须单独立项）

iOS 的 Explore 不是纯 Compose 问题，Android 需要先选地图内核：

- **推荐：MapLibre Native Android + Compose `AndroidView`**。理由：可加载自定义样式/MBTiles/PMTiles 离线底图、支持任意 raster/vector overlay、相机可动画、可完全离线；方便复用 Rust fog/region 渲染器（现仓库 `gpsl0-ffi` 已导出 `tv_fog_handle_new`、`tv_fog_handle_render_tile`、`tv_render_region_mvt_tile` 等 C ABI，Android 可做 JNI 封装或共享 Rust 库）。
- **备选：Google Maps Compose**：实现快，但底图离线能力有限、需 API Key/Google Play 服务；中国境内底图偏移/可达性需另行验证，GCJ 转换与底图对齐要专门校准；自定义雾/行政区 overlay 需用 `TileOverlay`（自己的 URL/tile provider）或 GroundOverlay，长按/缩放回调/相机动画需自己封装。
- 无论选型，UI 层只依赖 `ExploreMapController` 接口：`setCamera(fit/center, animate)`、`setStyle`、`setOverlayStrategy`、`updateFogPack`、`updateRegions`、`updateCloudTracks`、`updateSelectedTrack`、`updatePlaybackPoint`、`updateLive`、`updateQueryPin`、`onCameraIdle(zoom)`、`onLongPressWgs`。iOS `FogMapRepresentable` 的所有行为都作为该控制器的验收用例。
- 离线底图建议（作为差距项确认）：MVP 可先用 MapLibre 在线样式 + 系统 MapLibre 缓存，明确复刻「离线只保证雾/区域/轨迹叠加」的 iOS 现状；若要真正离线 Explore，则在 Assets 放轻量世界/中国低缩放底图包或实现按区域下载 MBTiles，并与云缓存分开管理。不要把 MapKit/Google 的在线底图当作必然离线可用。
- 坐标统一：内部数据模型全程 WGS-84；任何进入地图的坐标经 `toDisplay()`；文本卡片显示原始 WGS-84；若选高德等原生 GCJ 引擎则定义 `toEngine()` 适配层并禁止重复转换。fog/region 的 `useGcj02` 标志随 `gcjMode != off` 传入渲染器；可按下表给 Rust/Android ETL 接口：

| iOS 请求参数 | Android 对应 |
|---|---|
| `strategy: MapOverlayStrategy` | 同一 enum/密封类 |
| `fogHandle` + `fogRevision` | 解码后的 FogPack 句柄/状态 + 版本号（可单例缓存） |
| `regionHandle` + `regionRevision` + `visitedRegions` | 区域热度状态 + 版本号 |
| `selectedRegionRid` | 仅 regions 模式非 0，其他模式 0 |
| `fogStyle`, `fogOpacity` | 三种 shroud 色 + 原始不透明度，夹取规则见 §7.9 |
| `useGcj02: Bool` | `gcjMode != off` |

### 10.5 平台能力替换清单

- **地图/缩略图**：iOS `MKMapView`/`MKMapSnapshotter` → MapLibre/Google；`TrackMiniCanvas` 必须保留为离线兜底；`TrackMiniMapPreview` 可优先 Canvas 或自绘路线，快照能力后置。
- **BLE**：CoreBluetooth → `BluetoothLeScanner`/`BluetoothGatt`；扫描过滤 NUS UUID、MUX 握手、下载/上传流、遥测 demand 全部放 service；权限状态映射到设备选择器提示。Android 12+ 需处理 `BLUETOOTH_SCAN`/`BLUETOOTH_CONNECT`，旧版本用位置权限。
- **文件来源**：iOS 把下载保存到 Documents/Tracks 并可经系统「文件」访问；Android 可用 app 内部 `filesDir/Tracks` 保持私有离线，另提供 SAF「导出 GPX / 导出原始文件」由用户选位置；若想被文件管理器看到，可写 MediaStore Downloads，但需处理 scoped storage。云端入库仍读内部 raw 文件。
- **分享**：`ShareLink` → `FileProvider.getUriForFile` + `Intent.ACTION_SEND`（type `application/gpx+xml`、`application/octet-stream`、`application/json`）+ `FLAG_GRANT_READ_URI_PERMISSION`，用 `Intent.createChooser`。
- **系统分享菜单**不要求自绘；iOS `ShareLink` 在系统层完成，Android 同样交系统。
- **OAuth**：见 §9.2.3；Custom Tabs 优于 WebView；回调 300s 超时、取消 sign-out 文案、错误信息与 iOS 对齐。
- **定位权限**：仅 A-GNSS 推 CASIC/EPO 时请求一次性位置；Android 12+ `ACCESS_COARSE_LOCATION` 通常足够（iOS 用 hundredMeters accuracy）；拒绝时继续无参考位置流程，不阻断推送。
- **Clang/Rust**：若能复用共享 `gpsl0` crate 做 GPSL0 编解码与 fog/region 渲染，优先复用避免算法偏差；GPZ 编码需另行核对与 iOS `TrackCodec` 对等（不在本 UI 文档范围）。
- **Haptics/Toast**：Toast 不替代内联错误；按 §3–9 在对应卡片显示状态。Android 13+ 剪贴板自带浮层，无需再画 Toast。

### 10.6 对等验收清单（按页面）

- [ ] 根壳：4 Tab 顺序/文案/图标/tint；共享 BottomSheet 半屏/全屏；selectedTab 0/1 才 live telemetry；首次云刷新幂等；前台恢复 EPO/遥测强制同步。
- [ ] 设备概览：断开/已连接两种骨架；所有指标阈值/占位/单位；坐标复制文本与反馈位置；Profile 三模式顺序/短名/hint；Keep-Alive 6 预设/自定义 15…720 步长 15/默认180/关闭失败错误；能力页脚。
- [ ] A-GNSS：未连接也显示 EPO 版式且按钮禁用；CASIC 分支注入横幅与两按钮；EPO 自动续期/缓存行/周期选择/推送按钮禁用条件；四阶段进度所有文案；验证成功/失败/超时消息；EPO 状态胶囊与星座徽章色。
- [ ] GNSS：8 张卡顺序与条件；固定质量胶囊/TTFF/基线/暂停/唤醒；Top4/追踪/EPE 三指标与 Δ；天空图 12 扇区/同心环/六星座形状/填充与描边规则/PRN 条件；EPE 三小格/色系数 0.65；漂移图与 CEP/锁定/清零；趋势 30/40 参考线与基线；卫星列表前20/排序/信号标签/等宽列；NMEA 最后25正序；暂停语义。
- [ ] 设备选择器：当前已连接/上次设备/附近设备三段；过滤开关与隐藏计数；蓝牙状态四类提示；扫描中/未扫描空态文案；V1/V2 标签；断开后重新扫描；关闭时停扫。
- [ ] 探索：三模式与 LOD 阈值/徽章；雾设置四项与默认值/范围；所有右侧按钮出现条件；长按 0.55s/GCJ 反算/未登录报错/最多4条匹配；三 Detent 公式/橡皮筋/click cycle/渐显阈值；统计头三数来源；轨迹列表搜索与选中样式；区域面包屑/热度条/排序；云/本地轨迹选择加载路径；播放条 1/8/32/比特 50ms/结束停在末点/速度>350归零；清轨迹/清 pin 独立。
- [ ] 地图层：三种底图；雾/region策略与 Z 阈值/层级；shroud 色与 alpha；overview/selected/live/query pin 样式；≥0.025° 断段；4500 下采样；EPE 1–1000m；全部轨迹只剩轨迹模式；相机 fit 参数；离线下 fog/MVT/gpsl0 缓存与失败兜底；GCJ 只在显示层。
- [ ] 实时地图：完成/纠偏菜单/样式菜单/跟随自动暂停/清除轨迹按钮出现条件/三点优先级的 GGA 回退；HUD 指标与 WGS 行；LiveMiniMapPreview 的 label 与 EPE 上限 500。
- [ ] 同步：来源两 Tab 计数；4 种 banner 顺序/颜色/可清除；设备目录返回上级/刷新/空/文件夹；下载禁用与中止；成功切本机、失败文案；右滑删设备；本机空态；批量栏登录/未登录两态；卡片三徽章；菜单导出 GPX/原始/删除；预览跳探索；入库/重新入库/全部入库全部状态与文案。
- [ ] 工具：云卡片登录/凭据两种形态与字段；输入框持久化；登录中/取消/错误/刷新/退出；Find My 读取/新密钥/写入确认 Alert/导出 JSON 字段；日志升序转倒序最新在上最多30、四种 level 颜色、清空。
- [ ] 主题：五固定色 + 星座色 + 雾三色；动态明暗表面；字号层级；圆角 18/16/22/14 等；触感三档；全部显式动画；表单格式化边界。

### 10.7 已知差异/风险（实现时明确决策）

1. **GNSS 空态文案对不上按钮**：「暂无卫星数据——…点击上方「唤醒测天线」」但实际按钮叫「唤醒 GPS」；建议 Android 保持原文或统一改为「唤醒 GPS」，在发布说明记录。
2. **`DeviceAgnssCard` 未连接时仍叫 LC76G Flash EPO**：因为分支以 `isConnectedCasicV1` 判断；Android 可保持（禁用态）以免布局闪变，或按能力探测显式区分「未连接」文案。
3. **Explore 的 `GcjCorrectionMode.forceOn` 长按反算**：显示层用 ignoreBounds 强制转，长按反算只在粗中国框内执行；框外 forceOn 会导致点击坐标偏差。对等实现照抄会保留 bug；建议作为有意修复项与测试记录（在框外也反算 GCJ→WGS），默认先按源码行为并在代码注释标记。
4. **底图真实离线能力缺失**：iOS 没有底图离线包；Android 若宣称「离线探索」需补齐底图包或明确范围，否则与 iOS 一样只离线叠加层。
5. **EPO 推送周期第三选项不存在**：只有 3 天 / 长周期 ~9 天；`EpoProfile.subtitle` 更详细，但 A-GNSS 卡的 Picker 只用 `title`。
6. **静态/实时 EPE 上限不一致**：Explore 地图圆 `<1000` 才画；LiveMiniMapPreview `<500`；LiveSheet `<1000`；GNSS 精度卡无上限。不要统一成一个上限而丢对等细节。
7. **地图纠偏偏移二次转换风险**：若 Android 地图内核本身是 GCJ 底图，绝不能再套 `wgs84ToGcj02`；用 WGS-84 内核（MapLibre/Google 全球样式）时则必须套。
8. **`ShareLink` 与应用内「导出」不同**：iOS 是系统分享面板；Android 不应做成必须自绘的导出确认弹窗；直接用系统 Sharesheet / Documents。

---

## 11. 源码索引（本规格已覆盖）

| 文件 | 行数 | 本规格用途 |
|---|---:|---|
| `ios/Traceveil/TraceveilApp.swift` | 25 | App 入口、四个全局对象注入 |
| `ios/Traceveil/Views/RootTabView.swift` | 84 | 四 Tab、共享 Sheet、跨 Tab 跳转、生命周期遥测 |
| `ios/Traceveil/Views/Components/Theme.swift` | 108 | 品牌色、状态色、触感、`TVCard`、格式化函数 |
| `ios/Traceveil/Views/Components/TelemetryCards.swift` | 224 | ConnectionPill、MetricTile、RSSI、进度条、TrackMiniCanvas |
| `ios/Traceveil/Views/DashboardView.swift` | 607 | 设备概览：断开/连接 Hero、指标、坐标、控制、Keep-Alive |
| `ios/Traceveil/Views/DeviceHubView.swift` | 686 | 设备子 Tab、A-GNSS CASIC/EPO 卡与全部状态/动作 |
| `ios/Traceveil/Views/DevicePickerSheet.swift` | 228 | 蓝牙设备选择 Sheet |
| `ios/Traceveil/Views/ExploreMapView.swift` | 1386 | 探索模式、浮层、三 Detent、轨迹/区域列表、回放、空间查询 |
| `ios/Traceveil/Views/FogMapRepresentable.swift` | 1010 | MapKit 集成、雾/region 渲染缓存策略、图层、相机、长按 |
| `ios/Traceveil/Views/MapViews.swift` | 531 | 实时地图缩略/全屏、轨迹快照与标记 |
| `ios/Traceveil/Views/GnssSignalView.swift` | 867 | GNSS 全部卡片、图表、卫星列表、NMEA |
| `ios/Traceveil/Views/FilesView.swift` | 531 | 同步与轨迹：设备 Flash/本机离线、banner、入库/导出/删除 |
| `ios/Traceveil/Views/ToolsView.swift` | 411 | 云端同步/Find My/日志三工具与 OAuth/确认弹窗 |
| `ios/Traceveil/Core/BleManager.swift` | 1834 | 扫描过滤、连接阶段、遥测 demand、下载/EPO/FindMy RPC 行为 |
| `ios/Traceveil/Core/BleMux.swift` | 920 | Profile/状态/能力文案、AgnssInfo 有效性与摘要、文件条目 |
| `ios/Traceveil/Core/CloudAuthManager.swift` | 967 | 登录 UI 流程、loopback OAuth、PKCE、凭据存储、错误映射 |
| `ios/Traceveil/Core/CloudSyncStore.swift` | 713 | 离线缓存、MVT 瓦片缓存、云轨迹下载、入库阶段与 API |
| `ios/Traceveil/Core/CoordTransform.swift` | 159 | GCJ 模式、地图样式枚举、WGS/GCJ 转换 |
| `ios/Traceveil/Core/EpoCodec.swift` | 876 | EPO 周期/缓存/下载、CASIC 拉取、定位 helper |
| `ios/Traceveil/Core/FindMyKeyStore.swift` | 366 | 新密钥生成、68B 打包、导出 JSON 字段 |
| `ios/Traceveil/Core/LocalTrackStore.swift` | 175 | 本机轨迹保存、GPX、raw 路径、删除、已入库调和 |
| `ios/Traceveil/Core/NmeaParser.swift` | 694 | 星座色/名称、C/N0 趋势、EPE/漂移/扇区算法、SkyModel |
| `ios/Traceveil/Core/RustEtlBridge.swift` | 661 | 模型/雾主题文案、Fog/Region 渲染句柄、上传阶段相关结构 |
| `ios/Traceveil/Info.plist` | 59 | 显示名、区域、方向、权限文案、文件共享 |
| `ios/Traceveil/Assets.xcassets/AccentColor.colorset/Contents.json` | 20 | 启动 AccentColor |

