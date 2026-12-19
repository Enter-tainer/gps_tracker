# Android 云端数据层实现说明（cloud package）

> 对应规格：`docs/android/parity-data.md` §1–§2、§5–§7。
> 写入作用域：`android/app/src/main/java/moe/mgt/traceveil/core/cloud/*.kt`、`android/app/src/test/java/moe/mgt/traceveil/core/cloud/*.kt`、本文件。
> 未改动 `BleManager`、`Epo*`、`Track*/Native/CoordTransform`、UI 文件；未新增 Gradle 依赖（复用现有 OkHttp / kotlinx.serialization / coroutines / browser，凭证加密用 Android Keystore 自己实现）。

## 1. 交付文件

| 文件 | 内容 |
|---|---|
| `android/app/src/main/java/moe/mgt/traceveil/core/cloud/CloudModels.kt` | 全部 DTO 与 `CloudJson`：`CloudCredentials`、`CloudBootstrapStats`、`CloudTrackMetadata`、`CloudVisitedRegion`（`@EncodeDefault(ALWAYS)` 保证 `"parentRid":null`）、`CloudBootstrapResponse`、`SpatialQueryMatch/Response`、`UploadTrackMetaBody`、`UploadTrackResponse`、`RustTrackSummary`、`TrackRegionClassificationResult`、`FogStats`、`RegionTileVersionResponse`、`CloudSyncError`、`IngestAllResult`、OAuth/身份响应模型 |
| `android/app/src/main/java/moe/mgt/traceveil/core/cloud/CloudPure.kt` | 纯函数：`normalizeBaseUrl`、`base64Url/base64UrlDecode/sha256`、`generatePkcePair`、`generateState`、`decodeJwtPayload/jwtString/jwtLong`、`encodeForm/percentEncodeFormComponent`、`buildCloudCredentials`、`sanitizeTrackId/sanitizeTrackIdForPath/sanitizeMvtVersion`、`inferTrackIdentity`、`isGpsl0Bytes`、`CloudBytes`、`CloudTrackTiles.parseHeaders`、`parseFogHeaderStats`、`CloudTileMath.z15TileKeysAround`、`CloudMultipart.buildUploadBody`、`buildClassifyTrackRegionsRequest` |
| `android/app/src/main/java/moe/mgt/traceveil/core/cloud/CloudAuthManager.kt` | `CloudAuthManager`、`CloudAuthState`、`CloudAuthError`、`AccessToken`、`LoopbackOAuthServer`、`AndroidKeystoreCredentialStore`、`AndroidServerUrlStore`、`AndroidCustomTabsLauncher`、`OkHttpCloudEngine`、`CloudHttpEngine/CloudCredentialStore/CloudServerUrlStore/CloudBrowserLauncher` 接口 |
| `android/app/src/main/java/moe/mgt/traceveil/core/cloud/CloudSyncStore.kt` | `CloudSyncStore`、`CloudSyncState`：刷新/ETag/离线缓存、六阶段入库、批量入库、按需轨迹点、空间查询、MVT 0..10 瓦片拉取/缓存/in-flight 去重、Fog/Region 句柄生命周期 |
| `android/app/src/main/java/moe/mgt/traceveil/core/cloud/CloudContracts.kt` | `CloudEtl`（Rust ETL 端口）、`CloudTrackStore`/`CloudStoredRecord`/`CallbackCloudTrackStore`（本地轨迹库端口）、`CloudFogHandle`/`CloudRegionHandle`（原生渲染句柄端口） |
| `android/app/src/test/java/moe/mgt/traceveil/core/cloud/CloudPureTest.kt` | 纯函数与 JSON/二进制/分片/请求体单测 |
| `android/app/src/test/java/moe/mgt/traceveil/core/cloud/CloudAuthManagerTest.kt` | OAuth/刷新/401/登出/完整 Managed OAuth + 回环回调 + DCR 回退单测（全部用 fake `CloudHttpEngine`，无真实网络） |
| `android/app/src/test/java/moe/mgt/traceveil/core/cloud/CloudSyncStoreTest.kt` | refresh/ETag/304/离线重载/清缓存、六阶段入库 multipart、GPSL0 复用、空轨迹、批量入库、空间查询、轨迹点缓存、MVT 缓存/去重/204/离线磁盘命中等单测（fake ETL + fake HTTP + 临时目录，无真实网络） |

## 2. 公开 API（给 UI / AppContainer）

### 2.1 认证

```kotlin
val auth = CloudAuthManager(context)                 // 内部：AndroidKeystoreCredentialStore + AndroidServerUrlStore + OkHttpCloudEngine(defaultCloudHttpClient()) + AndroidCustomTabsLauncher(context)

val authState: StateFlow<CloudAuthState> = auth.state
// CloudAuthState(serverUrlInput, credentials, isAuthenticating, authStatusMessage, authError)
auth.serverUrlInput         // var；setter 同步写 SharedPreferences["traceveil_cloud"]["traceveil.cloud.serverUrl"]
auth.credentials            // CloudCredentials?
auth.isSignedIn             // Boolean
auth.baseUrl                // String?
auth.isAuthenticating       // Boolean
auth.authStatusMessage      // var String?（UI 可清空/读）
auth.authError              // var String?（startLogin 捕获异常时已自动写入 message；UI 可清空）

suspend fun auth.startLogin(context: Context? = null): CloudCredentials
fun auth.cancelLogin()
suspend fun auth.logout()
suspend fun auth.validAccessToken(forceRefresh: Boolean = false): AccessToken
suspend fun auth.refreshCredentials(): CloudCredentials     // single-flight
suspend fun auth.authorizedData(request: Request): Response // 调用方 use{}；401 刷新后仅重试一次
```

- `startLogin(context)`：`context` 建议传当前 Activity（CustomTabs 保持同任务栈更自然）；不传时若构造时注入了 `browserLauncher` 也可（单测），否则抛 `CloudAuthError.CallbackFailed("无法打开系统浏览器完成登录")`。内部已在 `Dispatchers.IO` 运行回环监听。
- `startLogin` 失败时：`authError` 被设为异常消息并 rethrow；`CloudAuthError.Cancelled`（`cancelLogin()` 或等待中取消）不设置错误；`finally` 复位 `isAuthenticating` 并关闭回环端口。
- 消息/文案与 iOS `CloudAuthManager.swift:30-54` 完全一致（含全角冒号）：如 `"OAuth 发现失败：..."`、`"换取 Token 失败：..."`、`"刷新 Token 失败：..."`。
- 凭证存储：`traceveil_cloud` SharedPreferences，key `traceveil.cloud.credentials.v1` 存 `[ivLen:1][iv:12][AES-256-GCM ciphertext+tag]` 的 Base64（AndroidKeyStore alias `traceveil_cloud_credentials_v1`，`setRandomizedEncryptionRequired(true)`）；损坏/密钥失效时 `load()` 返回 `null`。
- `CloudAuthManager` 的 `internal` 主构造器接受 `(credentialStore, urlStore, engine, browserLauncher, clock, random)`，供 JVM 单测替换全部 Android/网络边界。

### 2.2 同步

```kotlin
val sync = CloudSyncStore(context, auth)             // 生产装配：RustCloudEtlAdapter + FogRendererHandle/RegionRendererHandle（native agent 提供的类已实现 CloudEtl/CloudFogHandle/CloudRegionHandle）
// 或显式：CloudSyncStore(context, auth, etl = RustCloudEtlAdapter())
// 或纯注入：CloudSyncStore(auth, etl, cacheDir: File, fogHandleFactory, regionHandleFactory, clock)

val syncState: StateFlow<CloudSyncState> = sync.state
// CloudSyncState(stats, tracks, visitedRegions, isRefreshing, lastSyncedAtMillis: Long?, activeIngestStage, ingestingRecordIds: Set<String>, syncError, fogRevision, regionRevision)

sync.stats / sync.tracks / sync.visitedRegions / sync.isRefreshing / sync.lastSyncedAtMillis /
sync.activeIngestStage / sync.ingestingRecordIds / sync.fogRevision / sync.regionRevision
var sync.syncError: String?
sync.fogBytes: ByteArray            // 最新 FGP1（空数组表示未加载）
sync.fogEtag: String?
sync.fogHandle: CloudFogHandle?    // 生产构造下为 FogRendererHandle
sync.regionHandle: CloudRegionHandle? // 生产构造下为 RegionRendererHandle
sync.fogStats: FogStats             // 优先 handle.stats，否则 FGP1 header fallback（area=0）

suspend fun sync.refreshFromCloud(trackStore: CloudTrackStore? = null)       // 不抛错；错误写 syncError
suspend fun sync.ingestLocalTrack(record: CloudStoredRecord, trackStore: CloudTrackStore): CloudTrackMetadata // 抛错
suspend fun sync.ingestAllPending(trackStore: CloudTrackStore): IngestAllResult
suspend fun sync.loadCloudTrackPoints(trackId: String): List<GpsPoint>
suspend fun sync.querySpatial(wgsLat: Double, wgsLon: Double, radiusTiles: Int = 1): List<SpatialQueryMatch>
fun sync.cachedRegionMvtTileSync(z: Int, x: Int, y: Int): ByteArray?   // null=未命中，空数组=越界/已知空瓦片
suspend fun sync.fetchRegionMvtTile(z: Int, x: Int, y: Int): ByteArray
fun sync.clearOfflineCache()
```

- `lastSyncedAtMillis` 为 epoch ms（iOS `Date`）。`activeIngestStage` 文案与 iOS 一致（`Rust 正在解析、压缩并光栅化轨迹…` / `正在拉取最新云端迷雾…` / `正在合并 Z15/Z21 全局迷雾…` / `正在匹配全球行政区划…` / `正在上传至云端…`）。
- `syncError` 由 `refreshFromCloud` 在开始置空、失败时写入 `error.message`；`sync.ingestLocalTrack` 不写 `syncError`（由 UI 捕获异常显示，与 iOS FilesView 捕获一致）。
- `clearOfflineCache` 删除 `<filesDir>/CloudCache` 全部内容，取消 in-flight MVT 任务、清空内存缓存、关闭旧句柄后重建空句柄、重置 stats/tracks/visitedRegions/lastSyncedAtMillis/syncError，并递增两个 revision。**不清空登录凭证**（登出流程先 `auth.logout()` 再 `clearOfflineCache()`，由 UI 调用）。

## 3. 与其它 agent 的对接契约（已核对工作区实际文件）

- `moe.mgt.traceveil.core.etl.RustCloudEtlAdapter` 已实现 `moe.mgt.traceveil.core.cloud.CloudEtl`（7 个 suspend 方法）；`CloudSyncStore(context, auth)` 直接 `RustCloudEtlAdapter()`。
- `moe.mgt.traceveil.core.native.FogRendererHandle : CloudFogHandle, Closeable`、`RegionRendererHandle : CloudRegionHandle, Closeable`，构造签名分别为 `(ByteArray)`、`(List<CloudVisitedRegion>)`，已与 `CloudSyncStore` 的工厂参数对齐：
  - `fogHandleFactory = { data -> FogRendererHandle(data) }`
  - `regionHandleFactory = { regions -> RegionRendererHandle(regions) }`
- **本地轨迹库（tracks agent）还需提供的桥接**：`StoredTrackRecord`/`LocalTrackStore` 实现以下端口，或用 `CallbackCloudTrackStore` 适配：

```kotlin
interface CloudStoredRecord {
    val id: String                 // iOS StoredTrackRecord.id.uuidString
    val sourceName: String         // 蓝牙下载源文件名
    val uploadedTrackId: String?   // 已上传则为云端 track id
    val isUploaded: Boolean get() = uploadedTrackId != null
}
interface CloudTrackStore {
    val tracks: List<CloudStoredRecord>
    fun readRawTrack(record: CloudStoredRecord): ByteArray     // 读 Tracks/<rawFilename>
    fun markUploaded(recordId: String, cloudTrackId: String)   // 写 uploadedTrackId/uploadedAt + index.json
    fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMetadata>)
}
```

  若 `LocalTrackStore` 使用 `UUID` 主键或 `StoredTrackRecord` 未直接实现接口，可在 AppContainer 用 `CallbackCloudTrackStore(tracksProvider = { ... }, rawReader = { rec -> ... }, markUploadedHandler = { id, cloudId -> ... }, reconcileHandler = { ... })` 装配，无需改 tracks 实现。`CloudSyncStore.ingestLocalTrack(record, trackStore)` 中的 `record` 必须来自同一 `tracksProvider`（或至少 `id`/`sourceName`/`uploadedTrackId` 一致）；成功后只通过 `trackStore.markUploaded(record.id, finalTrack.id)` 回写，不改传入对象。

## 4. 与 iOS 的逐条对齐/差异

已对齐：
- OAuth 全流程（探测 15 s 不跟随重定向、`WWW-Authenticate` 提取、`/.well-known/cloudflare-access-protected-resource/` 回退、AS 元数据、`resource` 取 origin、DCR 两次尝试、PKCE 48 B verifier + challenge 首字符字母数字、state 16 B、回环 `localhost:8400..8410` 回退临时端口、`/callback` 路径、300 s、2 s socket 读、`error`/`error_description`/`state`/缺 code 语义、表单键序与 percent-encode、token 响应校验、`/api/agent/me` 身份、JWT exp/email/sub 兜底、本地开发 `local_dev` 凭证、`expiresAt` 规则）。
- Token：60 s 余量、single-flight 刷新、保留旧 refresh_token、401 刷新并仅重试一次（仅 401，不处理 302，与 iOS 一致）、登出先清后撤销 refresh/access。
- 云同步：`/api/bootstrap` → `/api/fog`(If-None-Match/304)；ETag 无值时清除；上传后清 ETag；六阶段入库与 `incrementVisitCount = !alreadyExistsInCloud`；区域分类 best-effort 且 Z10 父瓦片分组（`tx>>5,ty>>5`）；multipart 字段顺序/文件名/Content-Type（`meta` 无 Content-Type）；响应 `track` 缺省回退，`finalTrack.id` 为准；按需轨迹点 + 磁盘缓存；空间查询 3×3 Z15（x 环绕、y 不环绕）；MVT 0..10（钳制）、内存 LRU 256、in-flight 去重、磁盘缓存 `mvt/<ver>_<z>_<x>_<y>.mvt`、204/404 落 0 字节空文件、离线无缓存空数组；离线缓存文件布局与 `loadOfflineCache`/`clearOfflineCache` 语义。
- 错误文案：`CloudAuthError` 全部对齐；`CloudSyncError.HttpError = "云端请求失败 (HTTP <code>): <detail>"`，`EmptyTrack = "轨迹中无有效坐标点"`，`InvalidResponse = "云端返回数据格式异常"`。

实现差异 / 需留意：
1. `CloudAuthManager.startLogin` 会在失败时自动把 `authError` 写成异常消息（iOS 由调用方 ToolsView 写）；`CloudAuthError.Cancelled` 不写。UI 可再次赋值同一消息。
2. Android Custom Tabs 无法由 App 用 `cancelLogin()` 主动关闭；`cancelLogin()` 只关闭回环监听并让等待中的 `startLogin` 抛 `Cancelled`，用户按返回键或页面自行退出即可。App 应允许用户重试。
3. `fetchIdentity` / 发现 / DCR / token 等 Android 侧用 `withTimeout` 包了合理上限（10–60 s，iOS 依赖 URLSession 默认）；`fetchRegionMvtTile` 的 in-flight `Deferred` 在 `clearOfflineCache` 被 cancel 时，等待方返回空数组而不是抛错。
4. `cachedRegionMvtTileSync` 按 iOS 实现把 z 钳到 0..10 后查内存；越界 x/y 返回空数组；内存未命中返回 `null`。
5. `CloudSyncStore` 的 `fogStats` 在未注入 `fogHandleFactory`（纯测试构造）时退化为 FGP1 header 解析（`exploredAreaKm2 = 0.0`）；生产构造始终有 `FogRendererHandle.stats`。
6. 全部网络/磁盘重活走 `Dispatchers.IO`，ETL 走 `Dispatchers.Default`；StateFlow 更新用不可变 copy（`_state.update`），并发的 `ingestingRecordIds`/`stage` 由 `ingestLock` 串行化。
7. `HttpError.detail` 对 bootstrap 取 body 前 200 字符、upload 取前 240 字符、fog 固定 `"获取迷雾数据失败"`、track gpsl0 `"下载轨迹详情失败"`、query-spatial `"空间查询失败"`——与 iOS 逐字一致。
8. `serverUrlInput` 的 setter 每次都会写 URL store（等同 iOS `didSet`）；`init` 只在已保存 URL 为空时回退到凭证 URL，不主动回写。
9. `authorizedData` 使用 OkHttp 默认跟随重定向（除 probe 用 `executeNoRedirect`）；与 iOS `URLSession.shared` 一致。
10. `CloudTrackStore.markUploaded` 的 `recordId` 用 `String`（与 `CloudStoredRecord.id` 对齐；UI 若用 `UUID` 需 `toString()` 映射）。

## 5. 测试

测试不访问网络：`CloudAuthManagerTest`/`CloudSyncStoreTest` 用 `FakeEngine : CloudHttpEngine` 直接构造 OkHttp `Response`；回环 OAuth 测试在本机 `127.0.0.1` 上启动真实 `ServerSocket`（仅本地回环，真实测试 `LoopbackOAuthServer` + `HttpURLConnection` 回调）。

运行（需先等其他 agent 修复其编译阻塞，见 §6）：

```powershell
cd android
.\gradlew.bat :app:testDebugUnitTest --offline --tests "moe.mgt.traceveil.core.cloud.*" --console=plain
```

覆盖清单：
- `CloudPureTest`：`normalizeBaseUrl`（含 iOS 四个断言、query/fragment/路径前缀/非法 scheme）、PKCE/RFC7636 向量、Base64URL、JWT payload 与类型、`encodeForm`、`buildCloudCredentials`（JWT exp 优先、expires_in、900 s 兜底、身份优先级、client_secret）、`sanitizeTrackId`（中文示例 `_2025-05-03`）、`sanitizeTrackIdForPath`/`sanitizeMvtVersion`、`inferTrackIdentity`（文件名日期、紧凑日期 title、时间戳 +8 UTC 日期、当前时间兜底）、`CloudVisitedRegion` 编码显式 `"parentRid":null`/缺失容忍、`UploadTrackMetaBody` 可选字段省略、bootstrap/track/spatial/upload/rust summary/fog/classification/auth 各 DTO 解码、TrackTiles header 解析（含高 bit u32）、FGP1 header fallback、`z15TileKeysAround` 上海 9 key 固定值/半径钳制/经度环绕/北极不环绕、multipart 精确字节与 `meta` 无 Content-Type、classify 请求 JSON 与内嵌 meta 原样/`existingVisited` 空数组、`isGpsl0Bytes` 5 字节 magic。
- `CloudAuthManagerTest`：未登录/localDev/缓存 token；≤60 s 刷新 + JWT exp 优先 + 保留旧 refresh_token + 表单字段；forceRefresh；single-flight 并发只打一次 token；无 refresh_token / 缺 access_token / HTTP 错误的错误类型与文案；`authorizedData` 401→刷新→重放一次（原 header 保留、Bearer 替换）、重试仍 401 不二次刷新、无 refresh_token 不重试、localDev 不带 Authorization；登出清凭证并撤销两个 token；非法 URL；`local_dev` 探测；200 非 local_dev；302 缺 WWW-Authenticate；完整 OAuth（PRM/AS 元数据 → DCR 首次成功 → PKCE 授权 URL → 真实回环回调 → 表单换 token → `/api/agent/me` → 凭证）；DCR 首次失败第二次去掉 `resource`/`refresh_token` 且 return 的 `client_secret` 被后续 token 请求携带。
- `CloudSyncStoreTest`：refresh（状态/文件/reconcile/ETag 304 不覆盖/离线新实例恢复/clear）；bootstrap 500 错误；未登录 no-op；六阶段入库（ETL 调用、fresh fog、merge 增量、请求 JSON、MVT 父瓦片 URL、multipart 字节/三部分字段/无 Content-Type meta/`parentRid:null`、响应 track 优先、`markUploaded`、缓存文件、ETag 清除、stats 舍入、bootstrap.json）；GPSL0 源复用/无可分类瓦片时省略 regions/已存在轨迹不 +1 访问；空轨迹；批量入库失败继续；空间查询请求体与结果；HTTP 错误文案；轨迹点首次下载+磁盘缓存+404/sanitize；MVT in-flight 去重、内存/磁盘缓存、204 空瓦片、越界、离线磁盘命中。

## 6. 验证结果（2026-12-19 收尾时实测）

- `:app:compileDebugKotlin`：**BUILD SUCCESSFUL**（`core/cloud/*`、`core/native/*`、`core/etl/*`、`core/track/*`、`AppContainer`、`ui/*` 全模块主源码通过；此前并发中出现的 `AppContainer`/`OverlayTileServer` 编译错误已由对应 agent 修复，本次未改这些文件）。
- 云端测试（`.\gradlew.bat :app:testDebugUnitTest -x checkDebugAarMetadata --tests "moe.mgt.traceveil.core.cloud.*" --offline`）：**BUILD SUCCESSFUL，59/59 通过、0 失败、0 跳过**：
  - `CloudPureTest`: tests=28 failures=0 errors=0
  - `CloudAuthManagerTest`: tests=20 failures=0 errors=0
  - `CloudSyncStoreTest`: tests=11 failures=0 errors=0
- 说明：`-x checkDebugAarMetadata` 仅因其他 agent 在 `android/gradle/libs.versions.toml` 固定的 `material3 = "1.5.0"`（要求 compileSdk 37/AGP 9.1.0，而工程为 compileSdk 36/AGP 9.0.1）导致 AAR metadata 检查失败，与本包依赖无关；未改动该版本文件。测试类路径所需依赖已缓存，`--offline` 可跑。
- 同次全量 `:app:testDebugUnitTest`（194 tests）：云端 59 项全绿；其余 5 个失败均在其他 agent 模块测试（`EtlTileConverterTest.rgbaToArgbProducesAndroidColorInts`、`CoordTransformTest.z15TileKeysAroundMatchesIosRustBridge`、`LocalTrackStoreTest.initializationError`、`TrackCodecPureTest` 2 个 GPZ 向量用例），不在本任务修改范围，已告知 lead。
- 集成状态核对：
  - `AppContainer.kt` 已按 `CloudAuthManager(appContext)` + `CloudSyncStore(context=appContext, auth=cloudAuth, etl=RustCloudEtlAdapter(), fogHandleFactory={ FogRendererHandle(it) }, regionHandleFactory={ RegionRendererHandle(it) })` 装配；`CloudSyncStore(context, auth)` 也提供同款默认装配。
  - `LocalTrackStore.kt` 已提供 `asCloudTrackStore()` / `LocalTrackStoreCloudAdapter`（`StoredTrackCloudRecord.id` = 大写 UUID 字符串，`readRawTrack`/`markUploaded`/`reconcileWithCloudTracks` 均已实现），与 `CloudTrackStore` 契约对齐；UI 传入 `trackStore.asCloudTrackStore()` 即可，无需再用 `CallbackCloudTrackStore`（后者保留给其它实现/测试）。
- 未在真机/模拟器上验证的项（需 lead/仪器测试）：Custom Tabs 拉起真实浏览器（JVM 测试用 fake launcher + 真实回环 socket），Keystore 加解密在真实 AndroidKeyStore 上的行为（JVM 测试用内存 store），以及真实 Cloudflare Access 域名联调。
