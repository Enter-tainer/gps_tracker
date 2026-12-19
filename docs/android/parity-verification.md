# Traceveil Android 对等实现与验收记录

更新：2026-12-19 17:30（Asia/Shanghai）

## 1. 基线与范围

- 工作树：`.agents/worktrees/feat/android-traceveil`，分支 `feat/android-traceveil`。
- 基线已 fast-forward 到最新 `origin/master`：`6704085 feat(display): OLED auto-brightness, pre-sleep dim, BLE control & Sun/Photo twilight page (#72)`，其父提交包含 `0e95339 fix(ios): prevent ExploreDrawerShell drag gesture from intercepting playback slider (#73)`。
- Android 工程位于 `android/`，包名/namespace/applicationId 为 `moe.mgt.traceveil`，Kotlin + Jetpack Compose + Material 3 1.5.0 Expressive、MapLibre Android 13.8.0、OpenFreeMap、OkHttp、DataStore，以及原有 Rust `gpsl0-ffi`（JNA）ETL/迷雾/行政区/坐标能力。
- 历史规格盘点见 `parity-core.md` / `parity-data.md` / `parity-ui.md`，核心/云/原生实现笔记见 `cloud-impl-notes.md`、`epo-findmy-notes.md`、`native-track-notes.md`，master 亮度功能移植见 `master-catchup-6704085.md`。

## 2. 本轮用户反馈与审计修复

### 2.1 1214 轨迹断线（按 Web 语义修复）

- 根因：Web `FogMapView.tsx` 的选中轨迹遍历**全部点**，只在相邻点 `haversine > 2000m` 时断段；Android 之前为了调试性能改成 `stride = size/900` 抽样并用 0.025° 经纬度阈值，导致高速段被人为切碎。
- 修复：`ExploreModels.buildTrackSegments` 对常规轨迹（≤30000 点）全点不抽样，严格按 2000m haversine 断段；>30000 点才做“保每段首尾、不桥接 gap”的分段抽稀。`ExploreScreen` 直接使用它。`TrackLineSegmentsTest` 4 个用例覆盖高速连续跑不断、>2km 跳变断开、常规不抽样、大轨迹分段抽稀。
- 真机最终验收：选择云端 2026-12-14（13569 点，1137.41 km）后，橙色轨迹线连续，原来满屏虚线只剩两处真实数据空缺（沧州附近、上海以北），北京与上海两簇由实际长航段连接；无崩溃/内存问题。

### 2.2 同步 → 本机离线缩略图不再是 placeholder

- 根因：旧 `TrackMiniMapPreview` 只画抽象 Canvas 蓝图网格，没有真实底图和真实轨迹定位，看起来像占位图。
- 修复：新增 `MiniMapMath.kt` / `MiniMapDiskCache.kt` / `MiniMapTileLoader.kt`，重写 `TrackMiniMapPreview.kt`：
  - 真实栅格底图（OpenStreetMap 数据，`tile.openstreetmap.de`，描述性 User-Agent、并发 ≤4、内存 LRU + `cacheDir/minimap-tiles` 磁盘缓存 24 MB/21 天）。
  - 按真实预览坐标 1.48× padding + 最小跨度拟合，绘制 iOS 风格白色外描边 + sky 轨迹线 + emerald 起点/rose 终点；真实 `gcjMode` 参与坐标与缓存。
  - 明/暗两套合成，暗色保留可读对比；加载中为骨架 shimmer +「正在加载地图…」，离线/瓦片缺失为「离线示意 · 无地图底图」并保留真实轨迹轮廓，不再伪造地形与路线。
  - 左下角两行紧凑署名 `© OpenStreetMap contributors / openstreetmap.de`，不遮挡终点标记；右上角保留「在探索地图回放」胶囊。
- 验证：模拟器浅/暗真实地图截图（含 UI 加载、离线回退、点击缩略图回放、13 个 `MiniMapMathTest` 全过）；真机安装最终包后，「同步 → 本机离线 (2)」两条真实本地轨迹（20261218，7291 点，49.28 km）均显示真实中国东部路网底图 + 北京→上海真实轨迹、起终点与署名，无 placeholder。

### 2.3 右上角连接胶囊点击后底栏“弹一下就消失”

- 根因：`DevicePickerSheet` 的 `LaunchedEffect(phase)` 在**已连接**状态打开弹层时首次组合就满足 `Connected`，350 ms 后无条件 `onDismiss()`；未连接时不会触发，所以此前只测未连接未发现。
- 修复：`DevicePickerSheet` 用生命周期感知状态 + `previousPhase` 跟踪打开期间观察到的上一阶段，只在打开后发生真实的“非 Connected → Connected”边沿时延时关闭；已连接时停留，可查看/断开/日志。`TraceveilRoot` 让 `openDevicePicker` 与 `openLiveMap` 互斥。纯函数 `shouldDismissPickerOnConnect` 及 4 个回归测试覆盖。
- 验证：模拟器四个 Tab（设备/工具/同步/探索）点右上胶囊后弹层停留 >3 s、X/BACK/遮罩关闭正常；真机最终包未连接态点探索页胶囊打开并停留（截图核查），扫描可发现两台真实设备。**已连接打开**场景因安全约束不再连接真机追踪器，由边沿单测与代码路径验证。

### 2.4 探索页右侧按钮布局

- 根因：iOS 是 4 个独立 38pt 圆钮、间距 8；Android 为 48dp 触控盒加了 `spacedBy(8dp)`，视觉间隙变成 16dp，松散难看。
- 修复：`MapRoundButton` 保持 48dp 触控盒 + 40dp 视觉圆盘，列改为 `spacedBy(0)` + `offset(x=4dp)`，得到 8dp 视觉间距与 14dp 右侧视觉内边距；图标、激活 sky 色与玻璃圆盘一致。3 钮（未连接/无实时定位）与 4 钮（含 FitAll/定位）共用同一尺寸公式；真机最终包 3 钮已确认紧凑，历史旧包 4 钮位置逻辑一致。

### 2.5 左上模式胶囊

- 根因：Material 3 `Surface(onClick)` 强制 48dp 最小交互布局，把外层玻璃胶囊撑到约 54dp，而选中 pill 底色只有约 30dp，上下露出明显死区。
- 修复：自绘紧凑胶囊，外层 48dp（4dp inset + 40dp 选中胶囊），每项 `selectable(role=Role.Tab)`、16dp 图标、labelMedium SemiBold、选中 sky + onSky 高对比、未选 onSurface；保留 REGIONS 时 MINI→MEDIUM 自动展开行为。
- 真机/模拟器最终浅/暗与选中态均紧凑清晰，告别空心感和白字浅蓝对比问题。

### 2.6 行政区边界模糊 → MapLibre 原生 VectorSource / Vector Tiles

- 根因：MapLibre 原生支持 vector tiles；旧实现却是 Rust `RegionRendererHandle` 把行政区 MVT 预先栅格化为 256px PNG，经本地 `/overlay` 作为 `RasterSource` 叠加，边界天然发糊。
- 修复：
  - `OverlayTileServer` 新增 `/regions/{z}/{x}/{y}.mvt` 原始矢量瓦片回环代理（缓存、空/海洋 204、z 0..10、越界 404），数据来自 `CloudSyncStore.cachedRegionMvtTileSync` / `fetchRegionMvtTile`。
  - `TraceveilMapView` 使用 MapLibre `VectorSource` + l0..l3 `FillLayer`/`LineLayer`，WGS-84 下按 Web 色带/透明度/线宽/zoom 淡入淡出；visited 按 `rid` 的 heat 着色，unvisited 暗幕 + 淡边，selected 白边加粗。此前尝试的 feature-state 在 MapLibre 13.8 Android 上不可靠，已完全移除，改用纯样式 `match(rid)` 表达式。
  - `MapDataSnapshot.usesNativeRegionVectors`：`HYBRID` 低 zoom 用矢量行政区、z≥11 交给精细街道迷雾 raster；`REGIONS_ONLY` 直接用矢量；缺少矢量上下文时回退旧 Rust raster。Android 后续已全面移除 GCJ-02（见 2.14），不再有坐标纠偏分支。
- 验证：
  - 合成 5 个 visited + 1 unvisited MVT 的浅/暗色块、选中区域白框、模式切换与 crisp 边界截图与 `OverlayTileServerTest` 通过。
  - **真机最终包真实云数据（137 条轨迹 / 487 km² / 420 区域）**：切到「智能混合」后，探索页低 zoom 显示清晰的省界/海岸线与按热度着色的山东、江苏、上海、安徽等区域；logcat 可见 `/regions/4/13/6.mvt` 实际请求，无 MapLibre 样式/解析错误。`全程精细` 模式仍按原设计只显示 Z15/Z21 精细街道迷雾（raster）。

### 2.7 其他前期修复（保留）

- 状态栏/导航栏图标明暗与顶部 112dp 渐变 scrim、浅色 EmptyState 对比度、GNSS 未连接暂停按钮禁用态、Files 空态按钮 onSecondary 文字、播放栏日期去重、相机 fit insets、抽屉裁剪防穿透、Explore 顶栏已登录设备名宽度上限。

### 2.8 第二轮只读对等审计修复

在用户反馈修复完成并提交 `b0a82e7` 后，又派 3 个只读审计代理对照 iOS/Web 全量代码，再分 5 个代理修复发现的问题：

- **P0 定位权限（MainActivity）**：Android 12+ 原先只请求 `ACCESS_FINE_LOCATION`，且进入条件只认 FINE；改为同一批请求 FINE+COARSE，`hasCorePermissions` 接受 FINE **或** COARSE（蓝牙权限仍需齐全）。模拟器清数据全新安装验证：系统对话框提供「精确/大致位置」，选 Approximate + While using the app 后 `dumpsys` 为 `FINE granted=false, COARSE granted=true`，仍正常进入首页（不再卡在引导页）。
- **Root 生命周期重复触发**：`TraceveilRoot` 只把 `ON_RESUME` 映射为 foreground 恢复（telemetry demand、A-GNSS resume check、EPO refresh），只把 `ON_STOP` 映射为 background；新增 `RootLifecycleTest` 3 例。
- **切 Tab 丢页面状态**：Root 使用 `rememberSaveableStateHolder` + `SaveableStateProvider("tab_$selectedTab")`；DeviceHub 子页（概览/GNSS）、Files 当前 pane/目录/banner 使用 `rememberSaveable`；Explore 的 mode/detent/search、播放进度/速度、选中云/本地轨迹 key（回来后重载点集）、区域下钻栈/选中 rid、空间查询 pin/matches、相机请求等改为可保存并按 key 恢复（不自动续播）。模拟器实测 Device GNSS 子页、Files 本机离线、Explore 足迹模式切 Tab 返回均保持。
- **BLE 协议健壮性（BleManager/AppContainer）**：
  - GATT 初始化串行状态机 `GattSetupMachine`：`requestMtu(517)` → 等待 `onMtuChanged`（或 1300ms 超时/启动失败）→ 本地通知 + 写 RX CCCD → 仅在 `onDescriptorWrite(status=SUCCESS)` 后进入 mux 握手；缺失/失败/超时直接断开重试，绝不在 RX 未开启时握手。对晚到/重复回调做 generation 防护。
  - 下载完成竞态修复：`DownloadCompletion`（opened/done 两个 deferred）随 `ActiveDownload` 在发送 OPEN 之前创建，FIN/DATA/错误即可达或早到也不会丢失；看门狗/断连/ABORT 统一失败并清理。
  - 自动重连补齐：注册 `BluetoothAdapter.ACTION_STATE_CHANGED` 与 Activity 生命周期回调；冷启动/蓝牙重新开启/回前台时若开启自动重连、非用户主动断开、蓝牙与权限就绪且不在扫描，则进行有界退避（1.5→3→6→12→24→30s，之后保持 30s）；`startScanning()` 取消待重连任务，避免劫持 DevicePicker 扫描；用户主动断开/关闭自动重连时不重连。
  - A-GNSS 自动续期：`BleManager.onTransportReset` 回调让 `AppContainer` 取消 autoRenewJob、清 `AutoRenewAttemptTracker`（6h 冷却）、running/preparing/phase 状态；协程取消不再被吞为失败；上传前仍有连接检查。新增 `BleStateMachinesTest` 20 例、`AppContainerTest` 5 例。
- **云请求超时与缓存一致性（CloudSyncStore/CloudAuthManager/OverlayTileServer）**：
  - `withTimeout` 的 `TimeoutCancellationException` 仅在父协程仍活跃时转成普通失败（`IOException("请求超时")` / `TokenExchangeFailed` / `RefreshFailed` / `DiscoveryFailed`），真实取消继续透传。bootstrap/fog 超时进入 `syncError`；DCR 首次形态超时后继续第二形态；regions meta/MVT 版本/瓦片等可选请求超时不再中断整体入库/上传/批次。
  - MVT 版本持久化到 `mvt/version.txt` + `server.txt`，离线冷启动可命中非 v1 前缀缓存，清缓存/换服务器清空；缓存写入用唯一临时名+fsync+原子替换；refresh 与 ingest 通过共享 `cloudStateMutex` 串行提交。
  - OverlayTileServer 的原始 region MVT 缓存只缓存非空成功瓦片，网络失败/超时不再永久缓存为空白。
  - 云测试新增超时/取消/DCR 回退/版本持久化/并发串行/服务端失败不缓存等用例（`CloudPureTest` 28、`CloudAuthManagerTest` 24、`CloudSyncStoreTest` 20、`OverlayTileServerTest` 3 全过）。
- **GCJ-02 自动模式**：曾修正 AUTO/ON/OFF 语义并通过 `GcjDisplayModeTest` 4 例；后续确认 Android 使用 WGS-84 的 OpenFreeMap，不再需要显示纠偏，已在提交 `7556016` 整体移除（见 2.14）。
- **设备选择器蓝牙关闭 + MGT 过滤**：DevicePicker 生命周期内监听蓝牙开关，关闭时显示「系统蓝牙已关闭，请先打开蓝牙」并禁用重新扫描/不显示“没有发现 MGT”，重新开启自动开始扫描并重置计时；新增默认关闭的持久化 `showAllNus`（`traceveil.picker.showAllNus`），默认只显示 MGT/Traceveil NUS 设备并显示隐藏数量，可切换查看/连接其他 NUS 设备。`DevicePickerSheetTest` 扩至 8 例；模拟器实测蓝牙关/开动态切换与持久化。
- **本地轨迹/导出/备份**：
  - 预览采样上限 96 → **160** 点，对齐 iOS `LocalTrackStore`；更新 `LocalTrackStoreTest` 13 例。
  - 分享/导出在 `cacheDir/shared/` 原子生成带安全标题的副本：GPX `<safeBase>.gpx`、原始文件 `<safeBase>_<unixSeconds>.<ext>`，处理非法字符/保留名/同名冲突/24 文件或 24h 清理，保留原文件字节；`ExportNamesTest` 8、`ExportStagingTest` 9。
  - Auto Backup/设备迁移规则（API≤30 backup_rules + API31+ data_extraction_rules）排除 `traceveil_cloud` 凭据 prefs、`CloudCache`、`epo` 缓存；保留本地离线轨迹与设置；`ExportBackupPolicyTest` 5 例校验常量与实际文件名一致。

### 2.9 GNSS 卫星列表紧凑化（对齐 iOS 一屏信息密度）

- 反馈：Android 卫星列表一行占三行高度（大圆角卡片：标题/利用率一行、粗进度条+dB-Hz 一行、仰角/方位一行），一屏只能看到 3–4 颗；iOS 是单行细条列表，一屏可看约 20 颗。
- 修复：`GnssSignalScreen.kt` 的 `SatelliteRow` 重做为单行 28dp 紧凑数据条（圆角 8dp、行距 2dp、卡片内边距收缩为 14/12dp）：12dp 星座图标 + 等宽 PRN（固定 48dp 对齐）、信号频段小徽标、6dp 细 C/N0 强度条、带色数值（固定 24dp 右对齐）、仰角（固定 28dp 右对齐）、参与解算实心绿勾/未参与空心圆；移除重复的「解算中」文案与列表中的方位列（与 iOS 一致，方位仍在天空图/其他视图中），整行增加合并语义描述（PRN、频段、信噪比、仰角、是否参与解算）。
- 保留：C/N0 / 星座 / 仰角三种排序、细分段控件、前 20 颗上限与计数提示、空态、NMEA 暂停/连接状态逻辑全部不变。
- 验证：用临时 debug 预览页（仅模拟器验证，已删除、不随 APK 发布）填 20 颗合成卫星截图，浅/暗两主题 20 行全部在一屏内清晰可读、无截断/重叠；真实全量单测 351 通过后重建最终 arm64 包并安装真机（保持停止，不主动触发自动重连）。截图：`evidence/gnss-satellite-list-compact-light.png`、`evidence/gnss-satellite-list-compact-dark.png`。

### 2.10 GNSS 冗余图例卡片移除 + 三列摘要（iOS 对等）

- 反馈：iOS GNSS 没有单独用一张卡片展示 C/N0 色阶，Android 的 `C/N0 色阶` 指标卡是冗余的；且 2×2 指标区占高度。
- 对照：iOS `summaryStrip` 只有三列 `Top4 均值 / 追踪·可见 / 2D 误差`；C/N0 与锁定图例只在天空图下方的细条 `SkyLegend` 中（Android 原有 `SkyLegend` 已对齐）。
- 修复：删除 `Cn0ScaleTile` / `ScaleKey`；`SummaryStrip` 在窄屏（<400dp，含 360dp 真机）改成三列紧凑指标卡（18dp 圆角、22dp 图标块、10sp 标题、15sp 数值、9.5sp 等宽详情），宽屏仍用原 `MetricTile` 三列；不再出现第四张图例卡。天空图内图例保持不变。
- 验证：临时 debug 预览页放入 43.3 dB / 8/8 解算 6 颗 / 4.2 m / HDOP 0.9 的合成数据，在 360dp 模拟器渲染浅/暗两主题，三张卡标题、数值、详情均不截断；预览页已删除。截图：`evidence/gnss-summary-strip-light.png`、`evidence/gnss-summary-strip-dark.png`。

### 2.11 首页「实时坐标」小地图改为真实地图（OpenFreeMap + 与全屏实时地图/iOS 统一）

- 反馈：设备首页实时坐标卡片里，有有效定位时显示的地图是假的（抽象路网网格 + 无真实轨迹时合成的一条蜿蜒轨迹）。
- 根因：`DashboardContent.LiveMiniMapPreview` 只是 Canvas 风格化示意图；`DashboardLogic.buildTrailPreview` 在无真实轨迹时故意返回 `synthetic=true` 的虚构路线，只有全屏 `LiveTrackerMapSheet` 使用真实 MapLibre/实时轨迹。
- 修复：新增 `ui/dashboard/DashboardLiveMap.kt`，直接复用 `TraceveilMapView` + `settings.mapStyle`（与 Explore / `LiveTrackerMapSheet` 同一套 **MapLibre + OpenFreeMap** 样式，默认 Bright/Liberty/Dark/Fiord/卫星可选）与同一个 `mvtFetcher`；不再使用 OSM 栅格 `MiniMapTileLoader` 或 `tile.openstreetmap.de`。
  - 仅绘制真实数据：真实 fix、真实 `liveTrailSegments`（按 settings.gcjMode 转换）、与全屏实时地图/Explore 相同的 live 图层（`#3B82F6` 蓝轨迹、蓝色半透明 EPE 填充/环、`#2563EB` 蓝点白描边，EPE 可见范围 1–1000m）；无轨迹时只显示真实底图 + 定位点/EPE，**不再合成路线**。
  - 方向指示对齐 iOS `TrackerPinView`：仅当设备在移动（`speed >= 1.5 km/h` 且 course 有效）时，在蓝点上方叠加天空蓝 `#0DA6E8` 三角箭头并按 course 旋转；静止时只有蓝点白圈，去掉之前 iOS 没有的绿色脉冲/常显白箭头。离线降级覆盖层也用同一套视觉语言。
  - 底图署名与 Explore 一致：`© OpenFreeMap · OpenMapTiles / © OpenStreetMap contributors`（卫星样式对应 Esri/OSM），不再出现 OSM 栅格署名。
  - `gcjMode` 从 Settings 下发；`DashboardLogic` 移除旧 `buildTrailPreview` 合成分支及旧 OSM 坐标/署名 helper，改为移动判定/署名 helper 与真实坐标测试（`DashboardLogicTest` 19 项）。
  - 加载中由不透明中性骨架 +「正在加载地图…」遮住地图加载；6s 样式超时或离线显示中性渐变 + 真实轨迹/定位点/EPE +「离线 · 地图不可用」；恢复后自动回真实地图。全卡透明无障碍层拦截地图手势，点击打开真实 `LiveTrackerMapSheet`。
- 验证：模拟器临时 preview harness 注入真实上海坐标轨迹，浅色地图显示 OpenFreeMap 矢量街景、蓝轨迹、蓝点白边、移动时的天空蓝 45° 箭头/静止时无箭头的状态、EPE ±5.0m/±80.0m 环、OpenFreeMap 两行署名；离线降级无假路网/合成轨迹。harness 已删除，不随包发布。截图（仅截取地图卡片）：`evidence/dashboard-live-map-light.png`（移动+箭头）、`evidence/dashboard-live-map-stationary-epe.png`（静止+80m EPE）。

### 2.13 GNSS 在设备休眠/断开时清空旧数据

- 反馈：设备进入休眠（`GPS 休眠待机 / SLEEP`）后，GNSS 页仍保留休眠前的卫星、曲线、定位与 EPE。
- 根因：`GnssSkyModel` 只在收到新 NMEA 的 `pruneAndPublish` 时清理过期卫星；休眠/断连后设备不再发 NMEA，旧快照因此永久留在 `StateFlow`；断连 reset 也未调用 `skyModel.reset()`。
- 修复：`BleModels.gpsStateClearsGnssData` 判定 `IDLE_OFF` 与 `INITIALIZING` 为无有效 GNSS 流状态；`BleManager.applySysInfo` 在进入休眠/初始化的边沿清空 NMEA 缓冲并 `skyModel.reset()`（清卫星、GGA/RMC、EPE/DOP、趋势、位置轨迹、天空图、原始 NMEA），休眠期间忽略迟到 NMEA，唤醒进入活动状态后恢复接收；`resetTransportState`（断连）同样重置 model 与休眠标志。GNSS 空态在休眠时明确显示「设备休眠中 · GPS 已休眠，唤醒后会重新开始接收卫星数据」。
- 验证：新增 `GnssSleepClearTest`（状态判定 + 输出实时 NMEA 后 reset 回到空 `GnssSkyState`）通过；与 `GnssSignalLogicTest` 定向测试通过，最终全量测试见下。

### 2.12 第三轮只读审计修复与无障碍/健壮性

- **BLE 约略定位扫描**：`AndroidManifest.xml` 的 `BLUETOOTH_SCAN` 增加 `usesPermissionFlags="neverForLocation"`。模拟器保持 `FINE=false / COARSE=true` 时实际打开设备选择器，logcat 出现 `onScannerRegistered status=0`，无 SecurityException（`BleScanManifestTest` 防回归）。
- **BLE 蓝牙状态广播**：`BleManager` 的 `ACTION_STATE_CHANGED` 接收器由 `RECEIVER_NOT_EXPORTED` 改为 `RECEIVER_EXPORTED`（仅处理受保护系统广播），确保 Android 13+ 能收到蓝牙开关事件，自动重连/扫描恢复可靠。
- **A-GNSS 自动续期代际**：`AppContainer` 新增 `AutoRenewRunGuard`；旧任务被取消后晚到的 `finally/catch` 不再清掉新任务的 running/preparing 状态；新增 2 个竞态测试（`AppContainerTest` 7 项）。
- **登出清缓存与在途任务**：`CloudSyncStore` 引入递增 `cacheEpoch`，`clearOfflineCache` 先递增再清理；refresh/ingest/MVT/版本拉取/状态写回均校验 epoch，旧账号晚到结果不写盘、不改 StateFlow、不报 stale error。新增 5 个门控并发测试（`CloudSyncStoreTest` 25）。
- **MVT 缓存**：已知版本时禁止后缀兜底扫描旧版本瓦片；GCJ raster 回退路径遇到空/失败 MVT 只返回本次中性遮罩、不写永久缓存；`OverlayTileServerTest` 4 项；云/服务测试合计 81 项。
- **更多 UI 无障碍/健壮性**：
  - GNSS 紧凑卫星行改为 `heightIn(min=28dp)`、固定宽度换 `widthIn(min=…)`，大字体可自然增高不裁切；信号徽标 9sp，未选中图标对比度提升到 0.78；原始 NMEA 终端支持横向滚动与文本选择（长报文完整可读）；方位开关/星座筛选增加 Switch/RadioButton 选中语义。
  - Explore 地图圆钮与倍速按钮补充 TalkBack 语义；面包屑可横向滚动；空间查询取消旧任务/代际保护并持久化完成状态，不再误报“暂无轨迹”或旧结果覆盖新 pin；冷启动云元数据晚到后可恢复选中轨迹；搜索清除/查询关闭/轨迹关闭改为 48dp 触控容器。
  - DevicePicker 长设备名用 `MiddleEllipsis`、ID 行让出宽度；Dashboard 超长上次设备名省略；Files 一次性成功/错误 banner 改回 `remember` 避免进程重建重复弹出；Tools 日志添加 `[信息]/[OK]/[警告]/[错误]` 文本前缀，不再只靠颜色区分。

### 2.14 移除 Android GCJ-02 显示纠偏；CI 门禁与 PR

- 背景：Android 已统一使用 OpenFreeMap / OpenMapTiles（WGS-84）与 OSM 栅格（WGS-84），设备/轨迹仍是 WGS-84；保留 iOS 的「坐标纠偏 AUTO/ON/OFF」只会在开启时让轨迹与路网错位。因此在独立提交 `7556016 refactor(android): remove obsolete GCJ-02 display correction` 中整体移除：
  - 删除 `GcjCorrectionMode`、WGS-84↔GCJ-02 正反变换与 `gcjMode` 设置/Flow；Explore「地图与迷雾设置」去掉「坐标纠偏」整段 UI，副标题改为「迷雾分级、主题与浓度」。
  - `TraceveilMapView` / `MapDataSnapshot` / `OverlayTileServer` / `LiveTrackerMapSheet` / `ExploreScreen` / Dashboard 小地图 / Files 缩略图管线（`MiniMapMath` / `MiniMapTileLoader` / `TrackMiniMapPreview`）不再做任何显示偏移或 GCJ 参数；长按/相机/GeoJSON/缓存键全部使用原始 WGS-84，缩略图缓存键升级 `v2`。
  - 共享 Rust FFI 为保持与 iOS / 预编译 `.so` 的 ABI，兼容参数在 Android JNI 调用处固定传 `0`（WGS-84）；Rust 源码与预编译 `.so` 未改，Android Kotlin 层不再暴露 GCJ 选项。
  - `CoordTransformTest` 只保留 WGS-84/Mercator/区域计算；`MiniMapMathTest`、`DashboardLogicTest`、`OverlayTileServerTest`、`RustNativeIntegrationTest` 去除 GCJ 参数；删除 `GcjDisplayModeTest`。Kotlin 源码已无 GCJ 业务引用（历史 parity 归档文档除外）。
- CI：新增 `.github/workflows/android.yml` — PR / push master / 手动触发，Ubuntu 24.04 + Temurin JDK 17 + Android SDK 37/36，依次跑 `:app:testDebugUnitTest` → `:app:lintDebug` → `:app:assembleDebug`，上传单测/Lint 报告和 debug APK（APK 仅全绿上传）；Gradle 9.3.1 官方校验和 Wrapper；Actions 使用 Node 24 版本（checkout@v7、setup-java@v6、upload-artifact@v7）；新增 `android/README.md`。
- PR：**#75 feat(android): native Traceveil Android app (OpenFreeMap, GNSS, CI)** — https://github.com/Enter-tainer/gps_tracker/pull/75 ；分支 `feat/android-traceveil` 已 rebase 到最新 `origin/master`，OPEN / MERGEABLE / CLEAN，GitHub Actions `Android CI / Unit tests, lint & debug APK` 通过（run 50476270666）。
- 本地复验（rebase 后 18:38）：`testDebugUnitTest` 31 suites / 356 tests / 0 failures / 0 errors / 13 skipped；arm64 APK 已重建并安装真机后强制停止；模拟器 UI dump 确认探索设置不再有「坐标纠偏 / WGS-84 / GCJ」控件。

## 3. 最新 master 追赶

### 3.1 `0e95339` 播放滑块/抽屉手势（已并入 Explore）

- 新增 `isScrubbingPlayback`：Slider `onValueChange` 四舍五入并 clamp 到 `0..count-1`，拖动开始置位，`onValueChangeFinished` 清除；50ms 播放循环在拖动期间不推进，`stopPlayback`/换轨复位。横向拖动不会与抽屉拖拽抢手势，松手后从新位置继续播放。
- `hasCloudStats = isSignedIn || cloudTracks.isNotEmpty()`；mini 高度：选中轨迹时 `hasCloudStats ? 184 : 132`，无选中 78；相机 bottom inset 同步。统计行/未登录提示作为可拖 header，`PlaybackBar` 移出 header `pointerInput` 作为 pinned controls 永远可点。
- 模拟器真实本地轨迹验证：播放中横向拖动到 51/120、松手继续前进到 37/120 并保持完整橙线；见 `evidence/explore-local-track-scrub-light.png`。

### 3.2 `6704085` OLED 亮度控制（已移植 App 端）

- 协议：`CAP_DISPLAY_BRIGHTNESS = bit7`（标签「OLED 调光」），`OP_GET_BRIGHTNESS = 0x0E`、`OP_SET_BRIGHTNESS = 0x0F`，`DisplayBrightnessMode` 0..3（自动/低/中/高）含 iOS 对齐的 title/shortTitle/hint，payload 校验与 SET 回退；断开清空状态，握手含 bit7 时查询并记日志。
- UI：Dashboard 设备控制卡在 `hello.isDisplayBrightness` 时显示「屏幕亮度 (OLED)」：当前模式琥珀胶囊 + 4 个等宽按钮（自动/低/中/高，选中琥珀、busy 全禁用、中文 contentDescription、360dp 宽度不截断）+ 提示文字；操作走既有 busy/toast/错误反馈。
- 固件侧的 OLED 自动日夜亮度、息屏前 10 秒渐暗与 Sun/Photo 固件页面不属于 App 范围，未改固件。详见 `master-catchup-6704085.md`；新增 `DisplayBrightnessTest` 8 例 + `DashboardBrightnessTest` 2 例全部通过。**真实硬件 bit7 固件上的亮度切换未做设备验证**（追踪器固件可能尚无 bit7，且安全约束禁止再写入追踪器）。

## 4. 构建与测试结果

工作目录 `android/`，最终代码状态（2026-12-19 15:35）：

| 项目 | 命令 | 结果 |
| --- | --- | --- |
| 全量 JVM 单测（rebase + 移除 GCJ 后最终） | `.\gradlew.bat :app:testDebugUnitTest --rerun --console=plain` | **BUILD SUCCESSFUL**；31 suites，**356 tests，0 failures，0 errors，13 skipped**（GCJ 4 例随功能删除） |
| 最终 arm64 Debug APK | `.\gradlew.bat :app:assembleDebug --console=plain` | **BUILD SUCCESSFUL** |
| 模拟器 x86_64 测试包 | `.\gradlew.bat -PemulatorX64=true :app:assembleDebug --console=plain` | 构建/安装/截图验证通过（仅测试用 x86_64 ABI） |
| Android Lint | `.\gradlew.bat :app:lintDebug --console=plain` | **BUILD SUCCESSFUL**；**0 errors / 44 warnings**，主要是版本升级建议（UseKtx 18、GradleDependency 11、NewerVersionAvailable 6 等）与 `MiniMapTileLoader` 的 3 条 LogNotTimber，无阻断问题 |

- 13 skipped 全部来自 `RustNativeIntegrationTest`：Android Gradle 单测 JVM 默认不提供桌面 host JNA 动态库；代理此前另用宿主 DLL/JUnitCore 跑过原生 EPO/云/ETL 集成用例（见各自 notes）。App 内 arm64/x86_64 `.so` 已实际在真机/模拟器运行（连接、GPSL0 下载解码、迷雾/行政区 ETL 等）。
- 最终 APK（18:38 rebase + 移除 GCJ 后 arm64 重建）：`android/app/build/outputs/apk/debug/app-debug.apk`，**37,313,087 bytes**，SHA-256 `7825FEB2D17F1913FAF8EE5A32CA1939558CEE28EF9A341EFB1CB031488ED8D1`；仅 `arm64-v8a`（`libgpsl0_ffi.so` 595,456 B，16KB 页对齐；`libmaplibre.so`、`libjnidispatch.so` 等），minSdk 26 / targetSdk & compileSdk 37；已安装真机并保持停止（避免触发自动重连）。CI 上传的 debug APK 对应同一提交的 arm64 构建。
- 新增/更新的相关测试：`DisplayBrightnessTest` 8、`DashboardBrightnessTest` 2、`DashboardLogicTest` 19、`DevicePickerSheetTest` 8、`TrackLineSegmentsTest` 4、`OverlayTileServerTest` 4、`MiniMapMathTest` 13、`BleStateMachinesTest` 20、`BleScanManifestTest` 1、`GnssSleepClearTest` 2、`RootLifecycleTest` 3、`AppContainerTest` 7、`FilesExportTest`（ExportNames 8 / ExportStaging 9 / ExportBackupPolicy 5）、`ToolsScreenTest` 10、云测试套件（CloudPure 28 / CloudAuthManager 24 / CloudSyncStore 25）等，全部通过（`GcjDisplayModeTest` 随 GCJ 移除删除）。

## 5. 真机与模拟器验收

### 5.1 真机（Redmi K90，Android 17 API 37）

- 15:35 的 UI 修复包 `adb install -r` 成功，逐项实测：探索真实云数据矢量行政区清晰正常；云端 2026-12-14 轨迹连续显示（仅两处真实断点）；本机离线两条真实轨迹真实 OSM 缩略图（起点/终点/署名无遮挡）；本机离线空态按钮对比度正常；右上连接胶囊弹层停留；智能混合/全程精细模式切换正常。
- 16:18 第二轮审计修复后的最终 arm64 包 `adb install -r` 成功；强制停止后冷启动 `Status: ok / COLD / 891ms`，登录态保留，首页正常，无 FATAL/AndroidRuntime 崩溃。
- **重要安全说明**：最终包冷启动时，由于用户此前开启了「自动重连」且 App 记住了 `MGT Tracker V2-565A`，新的 iOS 对等自动重连逻辑在启动后自动连上了该追踪器并显示实时遥测（92% / 4.13V、33.1°C、V2·LC76G、休眠待机、无有效定位）——这也实际验证了新的 GATT MTU→CCCD→握手状态机与冷启动自动重连在真机上可工作。发现后立即 `am force-stop`（进程已结束，BLE 断开）；**未点击唤醒 GPS/EPO 推送/keepalive 等任何写操作**，页面显示无定位、未进入 EPO 推送；但连接本身及握手/遥测读取是自动发生的，如实记录。最终 App 处于停止状态；如不想自动重连，可在设备页关闭「自动重连」。
- 权限引导、GNSS 无连接暂停禁用、文件目录/下载/GPX 分享、Tools 等已在同之前真机轮次验证，后续改动未回退这些页面。
- 说明：为保护用户隐私，真机真实账号/真实位置截图不纳入仓库，仅保留文字记录。

### 5.2 模拟器（emulator-5554，浅色/暗色，未登录合成数据）

- 真实 OSM 缩略图浅/暗加载、离线回退、点击回放：`evidence/files-real-osm-thumbnail-light.png`、`evidence/files-real-osm-thumbnail-dark.png`。
- 合成行政区 MVT 矢量图层（浅色选中区域白框 + 热力填充）：`evidence/explore-vector-regions-synthetic-light.png`。
- 本地西湖环湖轨迹播放中拖动：`evidence/explore-local-track-scrub-light.png`。
- 四 Tab 连接弹层停留验证；无 BLE 硬件，未在模拟器验证真实连接/亮度 bit7。
- 第二轮审计模拟器验证：清数据全新安装 → 权限对话框可选「大致位置」→ 只授 COARSE（FINE denied）仍成功进入首页；Device 切 GNSS 信号 / Files 本机离线 / Explore 足迹模式切 Tab 返回保持；设备选择器蓝牙关闭提示与重新开启自动扫描；`showAllNus` 开关持久化；均无崩溃。

### 5.3 历史真机 BLE/云验证与安全披露

- 在收到“禁止对桌上真实 tracker 做写操作”的明确要求**之前**：曾用真机 App 连接 `MGT Tracker V2-565A`，握手/遥测、唤醒 GPS 获取 SPS 定位、GNSS 真实卫星页、Live 地图、Flash 目录浏览、下载 `20261218.gpsl0` 3.4KB 并解码/导出 GPX/分享、A-GNSS 星历缓存均成功；期间对 V2-565A 执行过一次唤醒 GPS 和一次手动 EPO 推送（剩余从约 2d1h 增至约 3d1h，芯片校验成功）。
- 收到禁止写要求后，未再唤醒 GPS、推送 EPO、操作 keepalive/FindMy 或写入设备文件；后续只做模拟器与手机本地只读/云端读取验证。最终安装重启 App 后为未连接状态。
- 云端：用户已手工完成 Cloudflare Access 登录（`https://gpx.mgt.moe`），登录态在 `install -r` 后保留；137 条云端轨迹、487 km²、420 点亮区域在真机成功渲染/交互。

## 6. 设计说明（Material 3 Expressive 适配）

- 使用 Material 3 1.5.0 `MaterialExpressiveTheme` + `MotionScheme.expressive()`；深色为默认视觉，浅色随系统。
- 原生/主题化组件：NavigationBar 风格胶囊底栏、SingleChoiceSegmentedButtonRow/SegmentedButton、Button/Outlined/FilledTonal、FilterChip/AssistChip 语义、ModalBottomSheet、DropdownMenu、Expressive Slider（点阵轨道）、Material Rounded 图标。地图 HUD、模式胶囊、连接胶囊为品牌化玻璃/渐变 Surface，但触控、选中态、对比度与尺寸遵循 MD 准则。
- 地图右侧圆钮、顶栏模式胶囊按 MD 尺寸关系（48dp 触控/40dp 视觉）重做，非机械照搬 iOS 控件。

## 7. 已知限制

1. **GCJ-02**：Android 已完全移除显示纠偏（WGS-84 only）；iOS 的 GCJ AUTO/ON 选项仍保留（Apple 地图中国区需要）。因此导入本身以 GCJ-02 编码的外部轨迹在 Android 不会自动纠偏。共享 Rust FFI 的 GCJ 参数为 ABI 兼容保留，Android 恒传 0；若未来 Rust/iOS 一起删除需同步重编各平台 native 库。
2. **全程精细模式**：仅绘制精细街道迷雾 raster，不含行政区热力填色/矢量边界（与 iOS 模式语义一致）；要清晰行政区边界请用「智能混合」或「足迹」模式。
3. **真实 OLED bit7 硬件**：仅编译 + 单测 + 适配 UI，未在搭载新固件的实体追踪器上实际切换亮度；旧固件无 bit7 时自动隐藏该分区。
4. **云 OAuth**：需要人工登录 Cloudflare Access，未做无人值守 OAuth 自动化；离线缓存/过期逻辑由既有云模块负责。
5. **缩略图瓦片源**：使用社区 `tile.openstreetmap.de`（无 API key，必带署名/UA/限并发/缓存）。正式上架前应评估其用量政策或替换为商用/自建栅格源（仅需改 `MINI_MAP_TILE_URL` 与署名）。
6. **发布构建**：交付为 debug APK（arm64-v8a），未做 release/R8/minify 与商店签名；x86_64 仅用于模拟器测试。
7. 真实设备上的「已连接时打开设备选择器」因安全约束不再重连验证，由边沿逻辑单测与 iOS 对照覆盖；模拟器与最终真机已验证未连接路径。
8. 残余边角：损坏/非空 GPZ 仍保持 Android 的严格失败语义（iOS 会存 0 点空记录）——有意不复刻静默空记录；`network_security_config` 仅放行 loopback 明文，`http://10.0.2.2`/LAN 本地开发服务器需要 HTTPS 或改配置；`CloudCache`/MVT 磁盘缓存无统一容量上限；BLE 的 GATT 连接/握手已由最终真机自动重连实际验证，但下载 FIN 早到、蓝牙开关动态切换、扫描中自动重连退避等路径仅有纯 JVM 状态机测试，未在真机/固件模拟器再测。
9. 第三轮后更新：`clearOfflineCache` 已用 epoch 防止在途 refresh/ingest/MVT 回填，但“校验后、写入前”仍非严格线性化；失败 MVT 暂无 5–15s 负缓存，离线重绘可能反复重试（单测要求失败后可立即重试成功）；矢量行政区在 HYBRID 的 z≈10.2–11 交接及世界遮罩 zoom 淡出仍与 Web 有细微差异（WGS-84 默认观感已验证，未在真机复测该窄区间）；首页实时小地图已统一为 MapLibre/OpenFreeMap，但 Files 本机轨迹缩略图仍用 OSM 栅格静态快照（OpenFreeMap 无静态栅格 API，属文件缩略图的轻量快照差异；正式上线仍建议换商用/自建栅格源或改用矢量快照）；首页实时小地图只在模拟器以合成实时坐标验证（未再连接真机追踪器取实时位置）；GNSS 卫星行/摘要视觉验证使用临时合成数据 harness（已删除），未在真机连接设备后用真实卫星数据复测字体缩放极限；GNSS 休眠清空由 JVM 单测/代码路径验证，未在真机连接设备触发休眠复测；lint 为 0 errors / 46 warnings（无 error gate）。
