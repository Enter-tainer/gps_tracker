# Android Traceveil 原生 ETL / 轨迹编解码 / 本地轨迹库实现说明

> 写作用域：`core/native/*`、`core/etl/*`、`core/track/TrackCodec.kt`、`core/track/LocalTrackStore.kt`、`core/CoordTransform.kt`、对应 JVM 单测、`scripts/build-android-rust.ps1`。
> 未修改 `BleManager`、`Epo*`、gradle、`TrackModels.kt` 及 `core/cloud/*`。
> iOS 对等参考：`ios/Traceveil/Core/RustEtlBridge.swift`、`GpzCodec.swift`、`LocalTrackStore.swift`、`CoordTransform.swift`；Rust 实现 `gpsl0/gpsl0-ffi/src/lib.rs`、`gpsl0/traceveil-etl/src/*.rs`；规格 `docs/android/parity-data.md` §3–§5。

## 0. 文件清单

| 文件 | 职责 |
|---|---|
| `core/native/Gpsl0FfiLibrary.kt` | `Gpsl0FfiLibrary : com.sun.jna.Library` C ABI 映射；`NativeFfi` 懒加载 + 可读错误 + 失败缓存 |
| `core/native/RustEtlModels.kt` | `RustEtlException` / `NativeLibraryException` / `RustEtlErrorKind`；`RustTrackSummary`、`RasterizedTileHeader`、`FogStats`（native 解析用）、`FogRenderStyle`、`Gpsl0Meta`、`Gpsl0BlockIndex`、`Gpsl0DecodedTrack`、`TileRegionPair` |
| `core/native/RustEtlBridge.kt` | `object RustEtlBridge`：结果缓冲解析/释放、GPSL0/GPZ、summary、fog、MVT、区域分类/重建、tile key helper |
| `core/native/FogRendererHandle.kt` | `FogRendererHandle`：实现 `CloudFogHandle` + `Closeable`，`stats` 与 `renderTileRgba` |
| `core/native/RegionRendererHandle.kt` | `RegionRendererHandle`：实现 `CloudRegionHandle` + `Closeable`，行政区 MVT → 预乘 RGBA |
| `core/etl/EtlRegionModels.kt` | `VisitedRegion`、`RegionHeat`、`TrackRegionClassificationResult`、`RebuildTrackInput/Result`、`EtlJson`、与 `CloudVisitedRegion` 的映射 |
| `core/etl/RustCloudEtlAdapter.kt` | `RustCloudEtlAdapter : CloudEtl`（cloud 层注入用） |
| `core/etl/EtlTileConverter.kt` | 纯 Kotlin 预乘 RGBA → 非预乘 RGBA / Android ARGB int |
| `core/etl/EtlTileImages.kt` | `FogRendererHandle` / `RegionRendererHandle` 的 `Bitmap` / PNG 扩展（`renderTileBitmap`、`renderTilePng`、`renderRegionTileBitmap`、`renderRegionTilePng`） |
| `core/track/TrackCodec.kt` | `TrackCodec`、`TrackCodecException`、纯 Kotlin GPZ 兜底解码器 `GpzDecoder` |
| `core/track/LocalTrackStore.kt` | `StoredTrackRecord`、`CloudTrackMatch`、`AppleDateEpochMillisSerializer` 等、`LocalTrackStore`、`LocalTrackStoreCloudAdapter` |
| `core/CoordTransform.kt` | `GcjCorrectionMode`、`LatLon`、`MapRegion`、`CoordTransform` |
| `scripts/build-android-rust.ps1` | 可复现构建 host cdylib + Android arm64 `libgpsl0_ffi.so`（含 NDK 自动定位） |
| 测试 | `app/src/test/java/moe/mgt/traceveil/core/track/{CoordTransformTest,TrackCodecPureTest,LocalTrackStoreTest}.kt`、`.../core/etl/{EtlTileConverterTest,RustNativeIntegrationTest}.kt`（`EtlRegionModelsTest` 与 converter 同文件） |

## 1. 原生库与 JNA 绑定

### 1.1 构建与加载

- 构建：`pwsh -File scripts/build-android-rust.ps1`（默认同时构建 host 与 Android；`-SkipHost` / `-SkipAndroid` / `-NdkHome`）。
  - host：`gpsl0/target/release/gpsl0_ffi.dll`（Windows；Linux/macOS 对应 `.so/.dylib`）。
  - Android：`gpsl0/target/aarch64-linux-android/release/libgpsl0_ffi.so` → 复制到 `android/app/src/main/jniLibs/arm64-v8a/libgpsl0_ffi.so`（内容相同时不重写；当前 SHA256 `BBAD707490D71C3337A9A4D14F0A54270BDFC141AA4A0CBD466B27EC5F81B2CC`，595,456 B）。
  - 使用 `scripts/android-linker.cmd`（`clang.exe --target=aarch64-linux-android26`）+ `ANDROID_NDK_HOME`，NDK 26.3.11579264 实测可复现且字节一致。
- 加载：`Native.load(spec, Gpsl0FfiLibrary::class.java)`，懒加载（首次 FFI 调用才触发），`spec` 顺序：
  1. JVM 系统属性 `traceveil.native.lib`（`-Dtraceveil.native.lib=C:\...\gpsl0_ffi.dll`）
  2. 环境变量 `TRACEVEIL_NATIVE_LIB`
  3. 默认 `gpsl0_ffi`（Android 上由 JNA 解析 APK 中的 `lib/arm64-v8a/libgpsl0_ffi.so`；桌面从 `jna.library.path` / `PATH` 解析）。
- 加载失败抛 `NativeLibraryException`（`RustEtlException` 子类，`kind = NATIVE_LIBRARY`），消息包含库名/底层错误/排查提示；失败会缓存，不崩溃类初始化。`NativeFfi.isAvailable()` / `loadFailureOrNull()` 用于探测。当前 APK 仅打包 `arm64-v8a`，其它 ABI 会得到可读异常而非 `UnsatisfiedLinkError` 崩溃。
- JNA 桌面测试钩子：`TRACEVEIL_JNA_BOOT_PATH` 会在加载前写入 `jna.boot.library.path`（可选；JNA 5.17.0 桌面 jar 自带 `jnidispatch`，host 实测无需设置）。

### 1.2 结果缓冲协议（严格按 `gpsl0-ffi/src/lib.rs`）

| 函数族 | 布局（全部小端） |
|---|---|
| 通用字节/JSON（`gpsl0_encode_v3`、`tv_encode_gpz_v2`、`tv_compute_summary_json`、`tv_rasterize_track_fog`、`tv_merge_fog_pack`、`tv_classify_mvt_tile`、`tv_classify/rebuild_*_json`、`tv_fog_handle_stats_json`、`tv_fog_handle_render_tile`、`tv_render_region_mvt_tile`） | `[total_len:u32][status:u32][payload_len:u32][payload]`；`status != 0` 时 payload 为 UTF-8 Rust 错误消息 |
| `gpsl0_decode` / `gpsl0_inspect_header`（`pack_meta_and_track`） | `[total:u32][status:u32][meta 52 B][block_index n×24 B][t/lat/lon/alt SoA]`；分别位于指针偏移 `4..56`、`60..`、`60+24n..`；`inspect_header` 的 `out_points=0` |
| `tv_decode_gpz` | `[total:u32][status:u32][n:u32][t:n×i32][lat:n×i32][lon:n×i32][alt:n×i32]` |

- `RustEtlBridge` 所有返回 `uint8_t*` 的调用都在 `withResult { ... } finally { gpsl0_free_result(ptr) }` 中恰好释放一次，释放前完成拷贝与校验；空指针 → `RustEtlException(NULL_RESULT)`；越界/截断 → `TRUNCATED_RESULT`；Rust 错误 → `RUST_ERROR` 且 `rustMessage` 保存原始消息、`message = "Rust ETL 错误: <msg>"`；JSON 解析失败 → `JSON_DECODE_FAILED`。
- 输入 `ByteArray?`：空输入按 Swift 习惯传 `null + len 0`（Rust `len==0` 接受空切片）；`IntArray` 按位模式传递 u32（`tileKey`/`rid`/`selectedRid` 可达 `0xFFFFFFFF`），输出 u32 统一拓宽为 `Long`（正数）。
- `RustEtlBridge` API（`@JvmStatic`）：
  - `decodeGpz(ByteArray): List<GpsPoint>`、`encodeGpzV2(List<GpsPoint>): ByteArray`
  - `decodeGpsl0(ByteArray): Gpsl0DecodedTrack`、`decodeGpsl0Points(ByteArray)`、`inspectHeader(ByteArray): Gpsl0Meta`、`encodeGpsl0V3(List<GpsPoint>): ByteArray`
  - `computeSummary(List<GpsPoint>): RustTrackSummary`（空点列 → 全零 summary，`overviewCoords=[]`）
  - `rasterizeTrackFogBin(List<GpsPoint>)` / 别名 `rasterizeTrackFog`（空点列返回 `[0,0,0,0]`，与 iOS 一致）、`parseTrackTileHeaders(ByteArray)`（528 B stride，只读前 16 B；损坏/截断返回 `[]`）
  - `mergeFogPack(baseFog, trackTilesBin, incrementVisitCount)`（空 base → 新 FGP1；空 TrackTiles 在 merge 中报 Rust 错误）
  - `classifyMvtTile(mvtData, z15Keys: List<Long>|LongArray|IntArray): List<TileRegionPair>`（空 MVT 或空 keys 直接 `[]`）
  - `buildClassifyTrackRegionsRequest(...)`、`classifyTrackRegions(...)`、`classifyTrackRegionsRaw(reqJson, trackTilesBin)`、`rebuildVisitedRegions(tracks, tileKeyToRid, metaFileData, fogData)`、`rebuildVisitedRegionsRaw(...)`
  - `z15TileKeysAround(lat, lon, radiusTiles = 1)`（转发 `CoordTransform`）
- 区域请求 JSON 与 Swift 一致：`metaFile` 原样嵌入 `/api/regions/meta` 字节；`existingVisited` 由 `EtlJson.regionRequest`（`encodeDefaults=true, explicitNulls=true`）编码，`parentRid: null` 显式输出；`tileKeyToRid` 为 `[[key,rid],...]`。`rebuild` 响应中混合类型 `trackRegions` 行 `[rid, trackId, cellCount, firstTs, lastTs]` 被解析为 `RebuildTrackRegionRow`。

### 1.3 状态句柄与生命周期

- `FogRendererHandle(fogPackData: ByteArray) : CloudFogHandle, Closeable`
  - 构造即 `tv_fog_handle_new` 并读取 `tv_fog_handle_stats_json`；解析失败/空句柄回退全零 stats（iOS 行为）。无效 FGP1（如 16 B 坏 magic）在 Rust 侧回退为空 `FogPack`；少于 16 B 也视为空包。
  - `stats: moe.mgt.traceveil.core.cloud.FogStats`（实现 `CloudFogHandle` 的要求；字段与 native `FogStats` 相同：`version, tileCount, totalCells, exploredAreaKm2`）。
  - `renderTileRgba(z, x, y, useGcj02, style: FogRenderStyle, opacity): ByteArray`（非空、抛 `IllegalArgumentException`/`RustEtlException`）
  - `renderTileRgbaOrNull(...FogRenderStyle...)`
  - `override fun renderTileRgba(z, x, y, useGcj02, style: Int, opacity): ByteArray?`（`CloudFogHandle`；`style` 为原始 wire 值 0/1/2，其它值 Rust 回退 dark；失败返回 null）；`overload: renderTileRgba(..., style: Int, ...)` 也是该签名本身。
  - 输出恒为 `256×256×4 = 262,144` 字节**预乘 RGBA8**，长度不符抛 `TRUNCATED_RESULT`/返回 null。`opacity` 夹到 `0..255`；负坐标非法；`z/x/y` 原样传 Rust（支持任意非负瓦片坐标）。
  - 线程安全：只读 `FogPack`，渲染与 `close()` 共用内部锁，`close()` 幂等；关闭后调用抛 `IllegalStateException`（nullable 版本返回 null）。
  - 释放：优先 `use { }` / 显式 `close()`；保留 `protected fun finalize()` 兜底（尽最大努力，不保证 Android 上及时执行）。
- `RegionRendererHandle : CloudRegionHandle, Closeable`
  - 构造：`RegionRendererHandle()`（空表）；`RegionRendererHandle(visitedRegions: List<CloudVisitedRegion>)`（cloud DTO）；`RegionRendererHandle.fromVisitedRegions(List<VisitedRegion>)`；`fromRegionHeats(List<RegionHeat>)`；`fromArrays(LongArray, FloatArray)`。`rid` 取 32 位模式 / 夹到 `0..0xFFFFFFFF`，`heat` 收窄为 `Float`。
  - `renderRegionTileRgba(mvtData, layerId, tileZ, tileX, tileY, mvtZ, mvtX, mvtY, useGcj02, shroudAlpha, selectedRid: Long, outSize: Int = 512): ByteArray`（非空重载，`require(selectedRid in u32)`，非法坐标抛 `IllegalArgumentException`）
  - `override fun renderRegionTileRgba(..., selectedRid: Int, outSize: Int): ByteArray?`（`CloudRegionHandle`；`selectedRid` 为原始 32 位模式，失败返回 null）；`renderRegionTileRgbaOrNull(...Long...)`
  - `outSize` 与 Rust 一致夹到 `64..512`；输出 `dim*dim*4` 字节**预乘 RGBA8**；`mvtData` 为空 → 纯深色 shroud（`#070c18` 按 `shroudAlpha` 预乘）；`layerId` 0..3 → `l0..l3`（其它值 Rust 映射到 `l3`）。
  - 与 Fog 相同的锁/幂等 close/`finalize` 兜底策略。
- 预乘转 Android 位图：`EtlTileConverter.unpremultiplyChannel/unpremultiplyRgba/rgbaToArgb(rgba,w,h,premultiplied=true)`；`EtlTileImages.rgbaToBitmap`、`EtlTileImages` 扩展 `FogRendererHandle.renderTileBitmap/renderTilePng`（默认 256×256）、`RegionRendererHandle.renderRegionTileBitmap/renderRegionTilePng`（`outSize` 夹到 64..512）。`ARGB_8888` 语义为非预乘，必须经上述去预乘，否则半透明边缘发暗（`parity-data.md` §4.5）。PNG 用 `Bitmap.compress(PNG, 100, ...)`。

## 2. TrackCodec

- `TrackCodec.isGpsl0(bytes)`：前 5 字节 `"GPSL0"`（`47 50 53 4C 30`），与 iOS 一致；不识别历史死代码 `"GPL0"`。
- `decodeTrack(bytes)`：空 → `TrackCodecException("轨迹文件为空")`；`isGpsl0` → `decodeGpsl0`；否则 `decodeGpz`。
- `decodeGpsl0(bytes)`：走 Rust `gpsl0_decode`；任何 `RustEtlException`/`LinkageError` 包装为 `TrackCodecException("GPSL0 解码失败: <rustMessage>")`。
- `decodeGpz(bytes)`：优先 Rust `tv_decode_gpz`，原生库不可用时退回纯 Kotlin `GpzDecoder`（逐条复刻 `track.rs::decode_gpz`：V1/V2 full、`0xFF/0xFE`、zigzag+LEB128 delta、V1 `×100` 的 `wrapping_mul`、容错前缀）。空输入 → `[]`；**非空输入解出 0 点**（无任何有效块）抛 `TrackCodecException("GPZ 解码失败：未找到有效数据块")`；坏尾/坏块保留已解前缀（Rust 语义）。`decodeGpzOrEmpty` 保留 iOS `try?` 的静默 `[]` 行为。
- `computeStats(points)`：空 → `TrackStats(0, 0, 0, 0, null, null)`；否则优先 `RustEtlBridge.computeSummary`，映射 `durationS/startTime/endTime` 到 `Long` 并夹到 ≥0；任何 `RustEtlException`/`LinkageError`/异常 → Swift 同款兜底：`pointCount=size, distanceMeters=0, elevationGainMeters=0, duration = last.ts - first.ts (若 last>=first 否则 0), start=first.ts, end=last.ts`（夹 ≥0）。注意 Rust 对乱序时间戳用 min/max（start=min, end=max, duration=max-min），兜底用首/尾点。
- `toGpxString(points, title, creator = "Traceveil Android")` / `toGpxBytes`：与 `GpzCodec.swift` 模板逐字符一致，仅 `creator` 改为 `Traceveil Android`（可传参覆盖为 `Traceveil iOS` 验证）。标题仅按 `&`→`&amp;`、`<`→`&lt;`、`>`→`&gt;` 顺序转义（不转义引号）；`<metadata><time>` 为首点 UTC `yyyy-MM-dd'T'HH:mm:ss'Z'`（无小数点；空点列为当前时间）；跳过不满足 `lat∈[-90,90] && lon∈[-180,180]` 的点（含边界）；经纬 `%.7f`、海拔 `%.1f`、`Locale.US` 强制点号小数点；`timestamp` 为 `Long` 可表示 2038 后 u32 秒。
- `haversineMeters` / `haversine` 转发 `CoordTransform.haversineMeters`。

## 3. LocalTrackStore

- 构造 `LocalTrackStore(filesDir: File, ioDispatcher = Dispatchers.IO)`；目录 `filesDir/tracks`。Android 调用方传 `context.filesDir`（或 `LocalTrackStore(context.filesDir)`），无需存储权限。
- 布局（`tracks/<uuid>/`，uuid 为小写目录名）：
  - `raw.gpsl0`（GPSL0 源）或 `raw.<ext>`（GPZ 源：取 `sourceName` 扩展名，过滤为非空字母数字且 ≤16 字符、转小写；无扩展名 → `raw.gpz`）；
  - `track.gpx`（仅 `points` 非空时；空 Track 的 `gpxFilename = null`）；
  - `meta.json`（`StoredTrackRecord`）。
- `meta.json` 与 iOS `index.json` 元素字段/形态互通：`id` 大写连字符 UUID；`sourceName`、`rawFilename`、`gpxFilename?`（空省略）、`downloadedAt`（自 `2001-01-01T00:00:00Z` 的秒数 Double，即 Swift `JSONEncoder` 默认 Date 形态；Kotlin 暴露为 epoch **毫秒** `Long`，±1 ms 舍入）、`rawByteCount`、`isCompressedSource`、`stats`（`pointCount,distanceMeters,durationSeconds,elevationGainMeters,startTimestamp?,endTimestamp?`，空值省略）、`previewCoords`（`{lat,lon}`）、`uploadedTrackId?`、`uploadedAt?`（同 Date 编码）。`localTrackJson`：`ignoreUnknownKeys=true, encodeDefaults=false, explicitNulls=false`；解码缺省的 nullable 键（iOS 省略 nil）自动为 null，测试覆盖。
- `tracks: StateFlow<List<StoredTrackRecord>>`（`downloadedAt` 降序，新建置顶；写入后同步发布）；构造时同步扫描 `tracks/*/meta.json`（跳过损坏 meta、无 meta 目录、目录名与 record.id 不匹配的目录，不删除原文件）；`refresh()`（suspend/IO）与 `refreshBlocking()` 重新扫描。
- `saveDownloaded(sourceName, rawData): StoredTrackRecord`（suspend，IO）：先 `TrackCodec.decodeTrack` + `computeStats`（失败不落盘）→ 预览降采样 `maxCount=160`（`DEFAULT_PREVIEW_MAX_COUNT=160`，与 iOS `LocalTrackStore.swift:108` 一致；`LEGACY_IOS_PREVIEW_MAX_COUNT=160` 为兼容别名）→ 原子写 raw/gpx/meta（同目录临时文件 + fsync + `ATOMIC_MOVE`，回退 `REPLACE_EXISTING`）→ 失败清理新建目录 → 更新 StateFlow。`gpx` 标题用去扩展名后的 `sourceName` 并把 `/` 替换为 `_`（Swift `safeBase`）。预览算法与 Swift 相同：`step=(n-1)/(maxCount-1)`，`idx=min(n-1, floor(i*step+0.5))`（正数 half-up），首尾保留；≤160 点不降采样，>160 截为 160。
- `delete(record)` / `deleteById(id)`（suspend/IO）：只删 `tracks/<uuid>`（校验 canonical 在 tracksDir 下），移除 StateFlow 项；返回是否存在。`rawFile(record)`、`gpxFile(record)`、`gpxFile(rawFile)`（同目录 `track.gpx` 或唯一 `.gpx`）、`directoryFor(record)`；`rawFilename` 含路径分隔符/`..` 时 `rawFile` 抛 `IllegalArgumentException`，`gpxFile` 返回 null。
- `loadFullPoints(record)`（suspend/IO）：读取并 `decodeTrack`，任何读/解码错误返回 `[]`（iOS 行为）；`readRawBytes(record)` 同步读、缺失抛 `IOException`。
- `markUploaded(recordId, cloudTrackId, uploadedAt = now)`（suspend，返回更新后 record 或 null），持久化 meta + StateFlow。
- `reconcileWithCloudTracks(cloudTracks: List<CloudTrackMatch>): Int`（suspend，返回更新条数）：完全按 Swift 逻辑——`byId` 同 id 保留首个、`bySource` 同 `source_file` 保留首个；仅处理 `uploadedTrackId == null` 的本地记录；`candidateId = displayTitle` 中每个 `[^a-zA-Z0-9_.-]` 字符替换为 `_`（逐字符，不是连续折叠）；`byId[candidateId] ?: bySource[sourceName]`；命中写 `uploadedTrackId`、`uploadedAt = createdAt*1000`（`createdAt < 0` 用当前时间）；只重写变化的 meta。`CloudTrackMatch(id, sourceFile?, createdAt=-1)` 不依赖完整云端 DTO。
  - 便捷：`reconcileWithCloudIds(Set<String>)`（`candidateId ∈ set`，id 取 candidateId、时间 now）；`reconcileWithCloudTitles(Set<String>)`（`displayTitle ∈ set`，id 取 sanitize 后的 candidateId、时间 now）；`reconcileWithCloudMetadata(List<CloudTrackMetadata>)`（取 `id/sourceFile/createdAt`）。
- 线程安全：所有文件/状态写操作在同一 monitor（`stateLock`）内执行；suspend API 用 `withContext(ioDispatcher)`，同步 adapter 调用同锁，StateFlow 供 UI 观察。并发 12 路保存测试通过。
- `asCloudTrackStore(): CloudTrackStore` → `LocalTrackStoreCloudAdapter`：`tracks` 返回 `List<StoredTrackCloudRecord>`（`id` = 大写 UUID 字符串，`sourceName`、`uploadedTrackId`）；`readRawTrack` 兼容 adapter 对象或按 `id`（忽略大小写）回查；`markUploaded(recordId: String, cloudTrackId)` 解析 UUID 大小写；`reconcileWithCloudTracks(List<CloudTrackMetadata>)` 同步调用。另有顶层 `LocalTrackStore.toCloudTrackStore()`、`StoredTrackCloudRecord(record)`。

### 3.1 导出 / 分享副本（`ui/files/FilesExport.kt`，`cacheDir/shared/`）

内部文件保持 `tracks/<uuid>/track.gpx|raw.*` 不变；导出/分享时先在同应用 `cacheDir/shared/` 生成**标题命名副本**再经 `FileProvider` 分享（`file_paths.xml` 的 `<cache-path name="shared_cache" path="shared/"/>` 已覆盖）。`cacheDir` 不参与 Auto Backup，副本不会进入备份。

- 命名（`ExportNames`，纯函数，单测覆盖）：
  - GPX：`<safeBase>.gpx`（`gpxName`；无时间戳，与 iOS `gpxFilename = "\(safeBase).gpx"` 一致）；
  - 原始文件：`<safeBase>_<unixSeconds>.<ext>`（`rawName`；`stamp = downloadedAt / 1000` 截断到秒，负值夹 0，与 iOS `safeBase_stamp.rawExt` 一致）；
  - 扩展名：`isCompressedSource=true`（真 GPSL0）恒为 `gpsl0`；否则取 `rawFilename` 首个 `.` 之后的后缀（转小写、1..16 位 ASCII 字母数字、且不得为 `gpsl0`），不合规则回退 `gpz`（误标成 `.gpsl0` 的非 GPSL0 数据不会以 `.gpsl0` 导出）。
  - `safeBase`：`/`、`\`、控制字符、`: " * ? < > |` → `_`；两端空白与 `.` 去除（`.`/`..`/空 → `track`）；Windows 保留设备名（`CON/PRN/AUX/NUL/COM1-9/LPT1-9`，即使带扩展名）前置 `_`；按 UTF-8 码点边界截断到 160 字节（不拆代理对），保证追加 `_<stamp>.<ext>`/`.gpx` 后 < 255 字节；保留 Unicode、空格与内部点号。
- `ExportStaging.stageGpx/stageRaw/stageCopy`：读取源文件字节→确保 `shared/` 目录→原子写（临时文件 + fsync + `ATOMIC_MOVE`/回退 `REPLACE_EXISTING`，`finally` 清理临时文件）→ 设置 mtime → 清理。源文件缺失抛 `IOException("文件不存在: …")`；`shared` 被普通文件占用抛 `IOException` 且不覆盖；非法目标名抛 `IllegalArgumentException`。
- 冲突策略：`shared/` 中已有同名普通文件且字节相同 → 复用该文件名（不产生 `_2` 副本，刷新 mtime）；字节不同 → 在扩展名前追加 `_2`、`_3`…（最多 1000 次，之后用纳秒后缀），**不覆盖已有不同内容的导出副本**；已有目录/符号链接直接跳过永不复用或删除。
- 有界清理（`prune`）：每次 stage 后最多保留 `MAX_STAGED_FILES = 24` 个文件（刚暂存的目标始终保留且计入上限）并删除 mtime 早于 `MAX_STAGED_AGE_MS = 24h` 的文件；只能删除 `shared/` 顶级普通文件，目录/符号链接保留；返回删除数。清理只在后续导出时触发（无后台定时任务），系统清缓存目录仍可能提前删除暂存副本。
- `TrackShare`：`shareGpx(context, record, sourceGpx)` / `shareRaw(context, record, sourceRaw)` 使用 `record.displayTitle`、`downloadedAt`、`isCompressedSource`、`rawFilename` 生成标题命名副本并分享；保留无 record 的 `shareGpx(context, file, title)` / `shareRaw(context, file, title, downloadedAtMillis = file.lastModified())` 兼容重载。`FilesScreen.kt` 仅在两个导出调用点改传 `rec`（`exportGpx`/`exportRaw`）；GPX 源文件仍由既有逻辑生成/复用规范 `track.gpx`（`TrackCodec.toGpxString`），复制字节不变，故暂存 GPX 有效（测试用 XML 解析器验证 gpx 1.1/creator/trkpt）。`ClipData`/`EXTRA_STREAM` 指向暂存副本的 `FileProvider` URI。

### 3.2 Auto Backup / 设备迁移规则（`AndroidManifest.xml` + `res/xml/`）

- Manifest `application`：`allowBackup="true"`、`fullBackupContent="@xml/backup_rules"`、`dataExtractionRules="@xml/data_extraction_rules"`（API 31+ 使用后者，≤30 使用前者；不全局关闭备份）。
- `backup_rules.xml`（`<full-backup-content>`，仅 exclude，无 include 白名单）：排除 `sharedpref/traceveil_cloud.xml`、`file/CloudCache`、`file/epo`。
- `data_extraction_rules.xml`：`<cloud-backup>` 与 `<device-transfer>` 均排除同样三项：
  - `traceveil_cloud.xml`：`CloudAuthManager.CLOUD_PREFS = "traceveil_cloud"`，存 OAuth/服务器凭据（AES-GCM 密文由 Android Keystore 不可导出密钥包裹，Keystore 本身不参与备份/迁移，密文恢复后不可用且不应离机）；设置/设备偏好（`traceveil_settings.xml`、`traceveil_ble.xml`）与用户离线轨迹 `filesDir/tracks/` 保持默认包含、**可备份/可迁移**；
  - `CloudCache`：`CloudSyncStore.CACHE_DIR_NAME = "CloudCache"`，含 `bootstrap.json`、`global-fog.bin`、`fog.etag`、`regions-meta.json`、`tracks/*.gpsl0`、`mvt/*.mvt` 等可再生云缓存；
  - `epo`：`EpoCacheManager` 的 `filesDir/epo`（`epo_bundle.bin`/manifest/meta），可再生星历辅助缓存。
  - `cacheDir`（`minimap-tiles`、导出暂存 `shared/`）本身不在 Auto Backup/迁移范围内，无需规则。
- 测试 `ExportBackupPolicyTest` 解析 Manifest 与三份 XML，断言属性/排除项/FileProvider 路径，并校验规则中的名字与 `CloudSyncStore.kt`、`CloudAuthManager.kt`、`EpoCacheManager.kt`、`LocalTrackStore.kt`、`AppSettings.kt` 源码常量一致（防止改名后规则静默失效）。

## 4. CoordTransform

- `enum GcjCorrectionMode(rawValue,label,shortLabel)`：`AUTO("auto","火星纠偏：自动","纠偏:自动")`、`ON("on","火星纠偏：开启","纠偏:开")`、`OFF("off","原始 WGS-84","WGS-84")`；`STORAGE_KEY="traceveil.map.gcjMode"`，默认 `AUTO`；`fromRawValue` 未知回退 `AUTO`；iOS 命名别名 `FORCE_ON == ON`。
- 常量：`PI`、`KRASOVSKY_A=6378245.0`、`KRASOVSKY_EE=0.00669342162296594323`（与 Rust 字面量 `0.006_693_421_622_965_943` 为同一 double）、`EARTH_RADIUS_M=6371000.0`、`EARTH_CIRCUMFERENCE_KM=40075.016686`、GCJ bbox `72.004/137.8347/0.8293/55.8271`、`MERCATOR_MAX_LAT=85.05112878`。
- 函数：`outOfChina`（边界含在内）、`wgs84ToGcj02(lat,lon,ignoreBounds=false)`、`gcj02ToWgs84`（单步近似 `2*gcj - forward(gcj)`，不迭代）、`shouldApplyGcj`、`displayCoordinate`（AUTO 带边界；ON `ignoreBounds=true` 境外也强制偏移；OFF 原样）、`haversineMeters`、`boundingRegion(coords, paddingFactor=1.35)`（min span 0.004，钳制 140/300）、`clampMercatorLat`、`latLonToTileFractional`、`tileXyToLatLon`、`latLonToTile`（floor+clamp）、`encodeTileKey(tx,ty): Long`（u32 正数）、`decodeTileKey(Long/Int): Pair<Int,Int>`、`cellAreaKm2AtTileY(ty, cellZoom, tileZoom)`、`z15TileKeysAround(lat, lon, radius=1)`（radius 夹 0..4，X 环绕、Y 越界丢弃，Long 列表）。
- 测试锚点来自直接 `rustc` 编译 `traceveil-etl/src/coord.rs` 的实测输出：北京 `(39.908722,116.397499)→(39.910125500078912,116.403742575260495)`，上海、广州、深圳、成都、边界点、东京/伦敦、`tile(13721,6689,z14)→(31.334871033951,121.48681640625)`、`cellArea(13378,21,15)=0.000266435173`、haversine 上海→北京 `1068141.087189`。

## 5. Cloud 层接线（`core/cloud/CloudContracts.kt`）

```kotlin
val store = LocalTrackStore(context.filesDir)
val cloudSync = CloudSyncStore(
    etl = RustCloudEtlAdapter(),
    trackStore = store.asCloudTrackStore(),
    fogHandleFactory = { bytes -> FogRendererHandle(bytes) },
    regionHandleFactory = { regions -> RegionRendererHandle(regions) },
    // ...其余构造参数由 cloud 传入
)
```

- `RustCloudEtlAdapter(bridge = RustEtlBridge, dispatcher = Dispatchers.Default) : CloudEtl`
  - `decodeTrack`: 空 → `[]`；GPSL0 走 `decodeGpsl0Points`，Rust 错误包装成 `CloudEtlException`；GPZ 直接走 `RustEtlBridge.decodeGpz`（前缀容错、非法输入 `[]`，不抛 GPZ 无点错误——与 `CloudEtl` KDoc 一致）。
  - `computeSummary`：native `RustTrackSummary` → `core.cloud.RustTrackSummary`。
  - `classifyMvtTile(mvtData, LongArray): List<Pair<Long,Long>>`。
  - `classifyTrackRegions(reqJson, trackTilesBin)`：调用 raw Rust，解析为 native `TrackRegionClassificationResult` 后映射 `visitedRegions` 为 `CloudVisitedRegion`；解析/原生错误 → `CloudEtlException`。
  - 其余 `encodeGpsl0V3`、`rasterizeTrackFogBin`、`mergeFogPack` 同名直通。
- `FogRendererHandle` / `RegionRendererHandle` 已直接实现 `CloudFogHandle` / `CloudRegionHandle`（含 `close()`）；`FogRendererHandle.stats` 类型为 `core.cloud.FogStats`。
- `VisitedRegion.toCloudVisitedRegion()` / `CloudVisitedRegion.toEtlVisitedRegion()` 做双向映射（`rid/parentRid/...` 在 cloud 侧为 `Int`，native 侧 `Long` u32）。

## 6. 测试与验证

### 6.1 自动化测试（84 个）

- `CoordTransformTest`：常量、GCJ 模式、边界（含/不含）、北京/上海/广州/深圳/成都与 Rust 对拍、境外 AUTO 恒等 vs ON 强制偏移、单步逆变换、haversine、Web Mercator、tile key 回绕与 32 位边界、z15 环绕/极点、boundingRegion。
- `TrackCodecPureTest`：`isGpsl0`、V1 full+delta（含 `×100` 与 Int32 wrapping）、V2 multi-byte zigzag / 混合 V1→V2、坏尾前缀容错/无有效块抛错、V2 140 点往返、`decodeTrack` 路由与错误、`computeStats` 空/Rust/兜底、GPX 模板逐字符、转义顺序、空点列时间、越界过滤、Locale 独立、2038 后时间。
- `LocalTrackStoreTest`：保存布局/GPX/预览 160 精确索引（200 点→160，half-up 舍入、≤160 不降采样、161 截为 160）/meta JSON 键与 Foundation Date/UUID、iOS `index.json` 夹具解码（缺失 nullable 键）、删除/标已上传/刷新、损坏/异名/缺 meta 目录跳过且保留 raw、对账（byId/bySource 首个、重复、已上传不改、`無題→__`、`Day 1 (final)→Day_1__final_`）、ids/titles/CloudTrackMetadata 对账、CloudTrackStore 适配器、12 路并发保存、标题/扩展名规则、非法路径防护；原生可用时另测 canonical GPSL0 向量保存/重载。
- `EtlTileConverterTest` / `EtlRegionModelsTest`：预乘通道去预乘（半上舍入/夹紧/alpha 0/255）、ARGB 合成、RGBA 长度校验、常量；`VisitedRegion` JSON（`parentRid:null` 显式、缺失兼容）、分类结果 JSON 与行视图、cloud 双向映射、`tileKeyToRid` u32 校验、rebuild 模型字段。
- `ExportNamesTest`（8）：`safeBase` 保留 Unicode/空格/内部点、替换 `/ \\`/控制符/`:"*?<>|`、前后空白与点去除、空/`.`/`..` 回退、Windows 保留设备名（`CON`/`nul.txt`/`COM1`…）、UTF-8 码点边界截断（ASCII/CJK/emoji 不拆代理对）、`gpxName`/`rawName` 的 iOS 模式与秒截断/负值夹 0、`rawExtension`（GPSL0、大小写、非法/过长/多后缀/`raw.gpsl0` 误标回退 `gpz`）、record 便捷命名。
- `ExportStagingTest`（9）：`stageGpx` 生成标题命名副本、字节一致、源文件不动、暂存 GPX 经 XML 解析验证为 GPX 1.1（creator/2 个 trkpt/时间）；`stageRaw` 原样保留含 `0x00/0xFF` 的 256 字节、GPZ→`.gpz`、GPSL0→`.gpsl0`、误标/自定义扩展；同名同内容复用无 `_2`、同名异内容 `_2/_3`（raw 同 title+秒、sanitize 碰撞、目录占位冲突不覆盖）、原有副本不被改写；数量上限（30→24、自定义 5）、年龄边界（`age==maxAge` 保留、`+1ms` 删除）、陈旧 `.tmp` 清理、目录不删、`prune` exclude 保护与返回删除数；非法目标名/缺源/目录被文件占用/参数非法；重复 40 次无临时文件残留且内容稳定。
- `ExportBackupPolicyTest`（5）：Manifest `allowBackup=true` + 两个规则引用；`backup_rules.xml` 排除 3 项且无 include；`data_extraction_rules.xml` 的 `cloud-backup` 与 `device-transfer` 均排除 3 项且不排除 `tracks`/设置；`file_paths.xml` 暴露 `shared_cache=shared/` 与 `tracks/`；规则名字与 `CloudSyncStore.kt`/`CloudAuthManager.kt`/`EpoCacheManager.kt`/`LocalTrackStore.kt`/`AppSettings.kt` 源码实际名字一致。
- `RustNativeIntegrationTest`（JNA + 真实库；不可用则 `Assume` 跳过）：GPZ 往返/容错前缀；GPSL0 v3 往返、meta/block index/量子化误差、`inspectHeader`、空/截断/位翻转错误、`decodeGpsl0` 错误包装；文档 §7 canonical 6 点 71 字节向量（`modelId=22`, `coordMode=2`, `coordQuantum=100`, `altQuantum=10`, `flagsMode=0x202`, `headerCrc32=0x01f14335`, `indexCrc32=0x385fe14e`, block `[offset=46,len=25,crc=0xf4ae6197]`）；summary 逐字段与空输入；TrackTiles 解析/光栅化、FGP1 合并（空 base、增量、visit、非法 magic/截断/零长）、FogRendererHandle stats/渲染/样式/GCJ 差异/透明/夹紧/关闭生命周期/`CloudFogHandle`；RegionRendererHandle shroud/尺寸夹紧/heat 构造/非法参数/关闭/`CloudRegionHandle`；z15 keys、MVT 空输入守卫；`classifyTrackRegions` 合成 meta（叶子 200 + 父级 100，含 `existingVisited` 合并：exploredCells/trackCount/visitDays/firstTs/lastTs/heat）、请求构造、错误路径、`RustCloudEtlAdapter` 全方法；`rebuildVisitedRegions` 合成数据往返；手写 TrackTiles 大端/UInt32 头解析。

### 6.2 实际执行结果

- 审计修复后独立 JUnitCore（本模块源码子集 + 全部相关测试，Kotlin 2.3.20 编译器）：
  - 无原生库（纯 JVM）：`OK (84 tests)`（集成测试按 assumption 跳过；`TrackCodec.decodeGpz` 走 `GpzDecoder` 兜底，GPZ 保存测试通过；GPSL0 测试断言可读 `TrackCodecException` 且不留目录）。
  - host 原生库 `gpsl0/target/release/gpsl0_ffi.dll`（455,168 B）+ JNA 5.17.0 桌面 jar + `-Dtraceveil.native.lib=<abs dll>`：`OK (84 tests)`，0 失败（含真实 FFI 集成与 `RustCloudEtlAdapter`）。
- 审计修复后 Gradle：
  - `.\gradlew.bat :app:compileDebugKotlin` → `BUILD SUCCESSFUL`（首轮曾遇其他 agent 正在编辑的 `BleManager.kt` 暂态错误；恢复后通过）。
  - `.\gradlew.bat :app:testDebugUnitTest --tests "moe.mgt.traceveil.core.track.LocalTrackStoreTest" --tests "moe.mgt.traceveil.ui.files.*"` → `BUILD SUCCESSFUL`；报告：`LocalTrackStoreTest` 13/13、`ExportBackupPolicyTest` 5/5、`ExportNamesTest` 8/8、`ExportStagingTest` 9/9、`FilesLogicTest` 18/18、`MiniMapMathTest` 13/13，全部 0 failures/0 skipped（共 66 项）。`:app:processDebugResources` `BUILD SUCCESSFUL`，合并后 Manifest 含 `allowBackup="true"`、`fullBackupContent="@xml/backup_rules"`、`dataExtractionRules="@xml/data_extraction_rules"`。
- 原生库构建（前轮产物未变）：`pwsh -File scripts/build-android-rust.ps1` 成功；host DLL 455,168 B；Android `libgpsl0_ffi.so` 595,456 B 与仓库现有文件 SHA256 一致。
- Gradle JVM 单测运行 classpath 只含 JNA 的 Android AAR（无桌面 `jnidispatch`），所以 `:app:testDebugUnitTest` 中 `RustNativeIntegrationTest` 会自动 `Assume` 跳过；需测试 runtime 加桌面 JNA（`jna-5.17.0.jar`）并设置 `traceveil.native.lib` / `TRACEVEIL_NATIVE_LIB` 才会启用（未改 gradle，遵守写作用域）。

### 6.3 已知限制 / 与 iOS 的差异

1. **预览点数**：与 iOS 一致 `maxCount = 160`（`DEFAULT_PREVIEW_MAX_COUNT=160`，`LEGACY_IOS_PREVIEW_MAX_COUNT=160` 为同值别名）。
2. **GPZ 无点错误（保持未改）**：`TrackCodec.decodeGpz` 对非空但解不出任何点的输入抛 `TrackCodecException`（不落空记录）；iOS 的 `decodeGpz` 静默返回 `[]`，Kotlin 保留 `decodeGpzOrEmpty` 以及 `RustCloudEtlAdapter.decodeTrack` 的容错行为。审计修复轮明确不改变该校验语义。
3. **布局**：按任务要求使用 `tracks/<uuid>/raw.* + track.gpx + meta.json`，不是 iOS 的扁平 `Tracks/` + `index.json`；`meta.json` 字段与 iOS 记录 JSON 一致，可按记录级互操作；不自动读取 iOS 式 `index.json` 整库。
4. **`gpxFile(rawFile)`**：返回存在的同目录 `track.gpx`（或唯一 `.gpx`），文件不存在时返回 null；`gpxFile(record)` 与 iOS `gpxURL` 一样在 `gpxFilename != null` 时返回路径（即使文件被手动删）。
5. **`finalize`**：仅兜底；Android 不保证终结器时机，业务代码必须 `use {}` 或 `close()`。JNA 调用在持有 Kotlin monitor 时执行（对渲染句柄的并发调用串行化；FogPack 只读，吞吐足够且避免 close 竞争）。未做基准/真机帧率测试。
6. **Android 真机/模拟器**：本会话未运行 instrumentation 或模拟器渲染；Android `.so` 仅验证了可复现构建与字节一致性；UI 位图/PNG 辅助（`EtlTileImages`）只做了编译与纯转换逻辑测试，`Bitmap`/`compress` 未在 Android 运行时执行。当前 APK 仅含 `arm64-v8a`，其它 ABI 会报可读 `NativeLibraryException`。
7. **MVT 非空瓦片**：`classifyMvtTile` / `RegionRendererHandle` 的真实多边形 MVT 渲染未用线上瓦片夹具做快照（仅测空/海洋瓦片、最小零长度 layer、尺寸/参数/错误/生命周期/`Cloud*Handle` 契约与热表构造）；Rust 算法本身即 iOS 共用 `traceveil-etl`，格式/ABI 已由真实 FFI 调用验证。`classifyTrackRegions` 用合成 compact meta + 真实 TrackTiles/FGP1 验证了叶子/父级/增量合并路径；`rebuildVisitedRegions` 用合成数据验证。
8. **JNA 桌面运行依赖**：项目 Gradle 仅声明 JNA Android AAR（无桌面 `jnidispatch`），所以普通 `:app:testDebugUnitTest` 下集成测试会自动跳过；需按 §6.2 添加桌面 JNA 与库路径才能启用（本会话未改 gradle，遵守写作用域）。
9. **`EtlTileConverter.unpremultiplyChannel`** 使用整数 half-up 舍入并夹到 255，与文档建议 `round(c * 255 / a)` 一致；`ARGB_8888` 位图创建用 `Bitmap.createBitmap(argb, w, h, ARGB_8888)`（非预乘颜色）。
10. **`Gpsl0Meta.flagsMode`** 为 FFI `pack_meta_and_track` 的打包字（bit0 tier0、bit1 has_alt、bit2 alt_damped、bits8.. `coord_mode`），不是文件头里的原始 flags 字；`coordMode` 单独暴露。
11. **JNA `u32` 参数**：通过 Java `Int` 位模式传递；Java/Kotlin 调用方传负 `Int`（如 `-1`）代表 `0xFFFFFFFF`（例如 `selectedRid`/keys 的 `Int` 重载）；`Long` 重载会拒绝超出 `0..0xFFFFFFFF` 的值。
12. **`RustEtlBridge.decodeGpsl0(ByteArray(0))`** 与其他非法 GPSL0 一样抛 `RustEtlException(RUST_ERROR)`；`TrackCodec.decodeTrack(empty)` 先抛 `TrackCodecException("轨迹文件为空")`（iOS `emptyInput`）。
13. **`LocalTrackStore` 构造扫描**：与 iOS `init { loadIndex() }` 一样同步执行（创建 `tracks`、扫描 `meta.json`）；记录数很大时应在应用启动的 IO 上下文构造，或先构造后调用 `refresh()`。`CloudTrackStore` 适配器方法按接口为非 suspend（同步文件读写），由 `CloudSyncStore` 在其工作上下文调用；不要在 UI 主线程直接调用 `readRawTrack`/`markUploaded`/`reconcileWithCloudTracks`。
14. **导出暂存副本**：仅在点「导出/分享」时在 `cacheDir/shared/` 生成；IO 在主线程调用点同步执行（单个文件通常 KB 级，与旧 share 同步校验一致，未改异步 UI 状态机）。系统/用户清缓存或 `shared/` 内 24h 过期副本会在后续导出时被清理，Android 可能对 `cacheDir` 自动回收；分享目标收到的是暂存时内容的 `FileProvider` URI（`EXTRA_STREAM` + `ClipData`，只读授权），不保证长期可访问。既有 UI 的 GPX 兜底生成逻辑未重写；导出调用点已改为传 `rec` 以使用记录的时间戳/类型/标题。未在真机/模拟器实际调起系统分享面板验证接收 App 的显示文件名（命名/字节/URI 路径由单测与 FileProvider XML 校验）。
15. **备份规则**：仅配置 Auto Backup / 设备迁移的 include/exclude XML 并在 Manifest 接好（不全局关闭），未在真机运行 `bmgr backupnow`/恢复或设备迁移验证；依据 Android 规则，`fullBackupContent` 仅 API ≤30 生效，`dataExtractionRules` 在 API 31+ 对 `cloud-backup` 与 `device-transfer` 生效，`cacheDir` 与 Keystore 本身不参与备份。`traceveil_cloud.xml` 全量排除（恢复后需重新登录/配置服务器地址）；`CloudCache` 与 `epo` 由服务端重新拉取；用户 `tracks/` 与 `traceveil_settings.xml`/`traceveil_ble.xml` 保持可备份/迁移。规则中的路径名若未来被 cloud/epo 模块改名，`ExportBackupPolicyTest` 会失败提醒同步修订。
