# Android EPO / CASIC / PhoneLocation / Find My 移植说明

> 逐行对照 `ios/Traceveil/Core/EpoCodec.swift`（876 行）与 `ios/Traceveil/Core/FindMyKeyStore.swift`（366 行）。
> 所有实现均为 Kotlin，无新增 Gradle 依赖（只使用既有 kotlinx-serialization-json / OkHttp 4.12 / coroutines / JUnit）。
> 线格式与固件 `firmware/src/gnss/epo_codec.rs`、`firmware/src/gnss/epo_frame.rs`、`firmware/src/findmy.rs` 交叉核对。

## 1. 文件清单

| 文件 | 内容 |
|---|---|
| `android/app/src/main/java/moe/mgt/traceveil/core/epo/EpoCodec.kt` | `EpoError` 密封异常、`EpocDecodeError` / `EpocDecodeException`、`EpoRecordInfo`、`EpoCodec`：CRC32、SVID/星座/slot 映射、72B 记录校验、`selectProfile`、`lz4CompressBlock`、`compressToEpocV1`、`decompressEpocV1`（测试/自检用）、字节读写工具 |
| `android/app/src/main/java/moe/mgt/traceveil/core/epo/CasicAgnssCodec.kt` | `CasicAgnssError`、`CasicAgnssCodec`：`calculateChecksum`、`buildPacket`、`createAidIniPacket`、`parsePackets`、`fetchAndPrepare` |
| `android/app/src/main/java/moe/mgt/traceveil/core/epo/EpoCacheManager.kt` | `EpoCacheManager`（主构造可注入 / `getInstance(context)` / `shared(context)` 单例）、`RefreshOutcome`、`awaitHttpResponse`（可取消 OkHttp 桥） |
| `android/app/src/main/java/moe/mgt/traceveil/core/location/PhoneLocationHelper.kt` | `PhoneLocationFix`、`PhoneLocationHelper`（平台 `LocationManager`，无 GMS） |
| `android/app/src/main/java/moe/mgt/traceveil/core/findmy/FindMyKeyStore.kt` | `FindMyKeyBundle`、`FindMyKeyCodec`、`P224`（BigInteger/Jacobian 标量乘）、小写 hex 辅助 |
| `android/app/src/test/java/moe/mgt/traceveil/core/epo/EpoGoldenVectors.kt` | TS 参考实现生成并嵌入的 golden 向量（LZ4 压缩输出、EPOC 小包整包 hex） |
| `android/app/src/test/java/moe/mgt/traceveil/core/epo/EpoCodecTest.kt` | CRC / 映射 / 校验 / select 三档 / LZ4 golden / EPOC golden + 大包 SHA / 位面转置 / XOR 预测 / RESET_PREV / 解码错误边界 |
| `android/app/src/test/java/moe/mgt/traceveil/core/epo/CasicAgnssCodecTest.kt` | AID-INI 固定时间向量与边界、校验和回绕/忽略尾字节、build/parse、568B 上限、截断 break、本地 HTTP `fetchAndPrepare`（70 包上限、no-cache/UA、错误文案、传输失败） |
| `android/app/src/test/java/moe/mgt/traceveil/core/epo/EpoCacheManagerTest.kt` | 本地 `com.sun.net.httpserver.HttpServer` 驱动的下载/落盘/StateFlow、冷却 900s、forceCheck、generatedAt+bytes 对齐、字节不符重取 manifest、manifest/数据失败语义、并发刷新 SkippedCooldown、网络/JSON/长度错误、容错 JSON |
| `android/app/src/test/java/moe/mgt/traceveil/core/findmy/FindMyKeyStoreTest.kt` | P-224 OpenSSL 向量、在曲线上/取反性质、拒绝采样、epoch 对齐、68B 打包/解包边界、`exportJson` 精确文本与字段、等价性/toString 不泄密 |

## 2. 关键 API

```kotlin
// EPO 记录/选星/EPOC
EpoCodec.crc32(data: ByteArray): UInt
EpoCodec.crc32Update(crc: UInt, data: ByteArray): UInt        // 另有 Int 重载
EpoCodec.constellationOf(svid: Int): String?                   // "G"/"R"/"E"/"C"；0/254/255→null；其它非法抛 UnknownSvid
EpoCodec.sysId(code: String): Int                              // G=0 R=1 E=2 C=3
EpoCodec.slotOf(sysId: Int, svid: Int): Int                    // 0..63
EpoCodec.validateRecord(data: ByteArray, offset: Int): EpoRecordInfo(svid, hour, constellation)
EpoCodec.selectProfile(rawData: ByteArray, manifest: EpoManifest, profile: EpoProfile): EpoSelection
EpoCodec.lz4CompressBlock(srcData: ByteArray): ByteArray
EpoCodec.compressToEpocV1(rawRecords: ByteArray, maxBlockRecords: Int = 64): ByteArray
EpoCodec.decompressEpocV1(wire: ByteArray): ByteArray          // 按固件状态机语义，失败抛 EpocDecodeException(EpocDecodeError)

// CASIC L76K A-GNSS
CasicAgnssCodec.calculateChecksum(classId: Int, messageId: Int, length: Int, payload: ByteArray): UInt
CasicAgnssCodec.buildPacket(classId: Int, messageId: Int, payload: ByteArray): ByteArray
CasicAgnssCodec.createAidIniPacket(
    latitude: Double? = null, longitude: Double? = null, altitude: Double? = null,
    nowEpochSec: Double = System.currentTimeMillis() / 1000.0,
): ByteArray                                                    // 66 B
CasicAgnssCodec.parsePackets(data: ByteArray): List<ByteArray>
suspend fun CasicAgnssCodec.fetchAndPrepare(
    location: PhoneLocationFix? = null,
    nowEpochSec: Double = System.currentTimeMillis() / 1000.0,
    endpointUrl: String = ENDPOINT_URL,                          // 测试注入
    httpClient: OkHttpClient = defaultClient,
): List<ByteArray>                                              // [AID-INI] + 最多 69 个有效包

// 缓存
class EpoCacheManager(
    cacheDir: File,
    client: OkHttpClient = defaultClient(),
    manifestUrl: String = EpoCodec.DEFAULT_MANIFEST_URL,
    dataUrl: String = EpoCodec.DEFAULT_DATA_URL,
    clockMs: () -> Long = { System.currentTimeMillis() },
    ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    constructor(context: Context)                                // filesDir/epo
    val cached: StateFlow<CachedEpoBundle?>                      // 别名 cache
    fun loadCached(): CachedEpoBundle?
    fun reload(): CachedEpoBundle?                               // 重读磁盘并刷新 StateFlow
    suspend fun refreshIfStale(checkCooldownSeconds: Long = 900, forceCheck: Boolean = false): RefreshOutcome
    suspend fun fetchAndCache(): CachedEpoBundle                 // 抛 EpoError / IOException 等
    sealed class RefreshOutcome { Downloaded(bundle) / AlreadyUpToDate(bundle) / SkippedCooldown(bundle?) / Failed(message) }
    companion object { fun getInstance(context): EpoCacheManager; fun shared(context): EpoCacheManager }
}

// 位置
data class PhoneLocationFix(latitude: Double, longitude: Double, altitude: Double = 0.0, timeMs: Long = 0L, accuracyM: Float? = null)
class PhoneLocationHelper(context: Context, onPermissionRequired: (() -> Unit)? = null) {
    fun hasLocationPermission(): Boolean
    suspend fun requestOneShot(timeoutMs: Long = 4_000L): PhoneLocationFix?
    suspend fun requestSilentOneShot(timeoutMs: Long = 2_000L): PhoneLocationFix?
}

// Find My
class FindMyKeyBundle(privateKey, publicKey, symmetricKey, epoch: Long, packed) {
    val epochDateMs: Long
    fun exportJson(): String
    companion object { fun hex(data: ByteArray): String }
}
FindMyKeyCodec.generate(nowEpochSec: Long = ..., random: SecureRandom = SecureRandom()): FindMyKeyBundle
FindMyKeyCodec.pack(privateKey: ByteArray, symmetricKey: ByteArray, epoch: Long): ByteArray   // 严格 28/32 → 68 B
FindMyKeyCodec.unpack(data: ByteArray): FindMyKeyBundle?                                    // 严格 68 B + 合法私钥
FindMyKeyCodec.alignedEpoch(nowEpochSec: Long): Long
P224.isValidPrivateKey(data: ByteArray): Boolean
P224.publicKeyForPrivateKey(data: ByteArray): ByteArray?       // 0x04 || X(28) || Y(28)
```

## 3. 与 iOS 的语义对齐要点

- **72B EPO 记录**：W0 = `(svid<<24) | hour(24 位)`；W1..W16 为 64B body；W17 = W0..W16 异或（u32 LE）。`validateRecord` 只校验 XOR 并读 SVID/hour/星座，不验证物理内容。
- **selectProfile**：长度非空且 72 对齐否则 `InvalidLength(n)`；14d 全量跳过 sentinel（0/254/255）但先校验 XOR；3d 在 manifest 同时含 `EPO_GR_3_1.DAT`/`EPO_GAL_7.DAT`/`EPO_BDS_3.DAT` 时按 GR(不限 hour)→GAL(每星座 12 个不同 hour)→BDS(不限 hour) 取区间，否则全量回退同样 12 distinct-hour 限制；`setsBySystem` 键顺序 G、R、E、C（LinkedHashMap），值是该星座不同 hour 数（payload 重扫得到）。
- **EPOC v1 压缩**：分组按星历系统 0..3；桶内连续相同 hour 合并为 SetGroup，超过 `maxBlockRecords` 的组拆成 64 + 剩余并跨 block 继续；块上限 `1 + Σ(5+n) + 64*M ≤ 4608` 且 `M ≤ maxBlockRecords`；每个系统独立维持 `prevValid[64]` / `prevBody[64][64]`，只在首次出现或跨 block 继续时按 body XOR 预测；delta 位面转置 `plain[deltaStart + b*M + r]`；LZ4 输出严格小于 plain 才使用并置 `BLOCK_FLAG_LZ4(0x01)`，否则原样 plain（flag 0，compLen=plainLen）；CRC32 按**输出顺序**（即解码重建顺序）对每条原始 72B 记录链式计算，trailer 为 u32 LE。
- **raw LZ4 block 压缩器**：逐字节复刻 Swift `lz4CompressBlock`（hashBits 13、2^32 乘法常量 `0x9E3779B1`、最多回溯 16 候选、`mfLimit=n-12`、`matchLimit=n-5`、token 扩展 255 链、anchor 插入规则）。与 `frontend/src/modules/agnss/EpoCodec.ts` TS 参考输出逐字节相同（golden 向量验证）。
- **decompressEpocV1（额外，Android 测试/自检用）**：完整移植固件 `EpocV1Decoder` 语义：头校验（magic/ver/flags=0/max_block_records 1..64/expected 72 对齐且 ≤368640）、块头校验、星座变化或 `BLOCK_FLAG_RESET_PREV(0x02)` 清零预测器、LZ4 解码、块体 set/计数/SVID 校验、记录重建并重算 XOR 校验字、CRC32 校验、尾随数据/截断检测；错误类别见 `EpocDecodeError`。
- **CASIC**：校验和 u32 模加（忽略 payload 末尾不足 4B 的字节）；`AID-INI` 56B payload（lat/lon/alt/timeOfWeek 为 f64 位模式 LE；f32 常量；reserved u32；gpsWeek u16；timerSource=1；flags=0x62|hasPos），总 66B；`parsePackets` 遇到声明的总长超出缓冲立即 `break`（不再扫描后续），校验失败或总长>568 时 `offset += 2` 续扫；`fetchAndPrepare` 始终在首位插入 AID-INI，后接最多 69 个有效服务器包（总 ≤70），UTC 默认当前时间，失败文案逐字对齐 Swift。
- **EpoCacheManager**：缓存目录 `filesDir/epo`（应用私有持久目录，不放 cacheDir），文件名沿用 `epo_bundle.bin` / `epo_manifest.json` / `epo_meta.json`；manifest 与 bundle 原始字节原样落盘；写盘用临时文件 + `Files.move(ATOMIC_MOVE/REPLACE_EXISTING)`；`manifest` 成功即记录 `lastCheckAttemptAt`（仅内存）；无缓存或 forceCheck 绕过 900s 冷却；`isRefreshing` 并发时第二调用者返回 `SkippedCooldown(existing)`；未变化判定严格 `generatedAt` 字符串相等 + `data.size == manifest.bytes` 且 `bytes>0`；数据字节数与 manifest.bytes 不符时重取 manifest 一次，`manifest2.bytes == 0 || 相等` 则接受并用第二次原始 manifest 持久化；未变化路径只刷新 meta/fetchedAt 并返回新 bundle（旧 manifest 保留）；每次成功持久化或对齐都会更新 `cached` StateFlow。
- **FindMy**：P-224（secp224r1）参数与 Swift 完全一致；私钥 28B 大端标量 `1..n-1`；公钥 57B 未压缩 `04||X||Y`；`pack` = `priv(28)||sk(32)||epoch(u64 LE)`；epoch 生成时 `now - now%900`（Unix 秒）；`exportJson` 5 个字段（`epoch` 数值、`epoch_iso` UTC ISO8601 秒精度 Z、三个小写 hex），键按字典序、2 空格缩进、`" : "` 分隔、无尾随换行（模拟 Foundation `.prettyPrinted, .sortedKeys`）。
- **PhoneLocationHelper**：`LocationManager.getLastKnownLocation` 先查 300s 内最新缓存；`requestOneShot` 未授权时返回 null（可选回调通知宿主 Activity 申请权限），`requestSilentOneShot` 未授权直接 null；无权限、定位关闭、无 provider、超时、框架异常一律返回 null（协程取消正常传播）；所有框架调用在主线程 `Handler(Looper.getMainLooper())`。

## 4. 与 iOS 的偏差 /  Android 特有决定

1. **缓存 meta JSON 格式**：Android 写 `{"fetchedAt": <epoch millis>}`（`filesDir/epo/epo_meta.json`）；读取时兼容 iOS Swift `JSONEncoder` 默认 Date 编码（2001-01-01 参考秒 Double）。`epo_bundle.bin` / `epo_manifest.json` 与 iOS/服务器字节一致。`fetchedAt` 在模型中为 epoch 毫秒，distantPast 用 `0L`。
2. **错误包装**：传输层 `IOException` 包为 `EpoError.NetworkError("<detail>")` / `CasicAgnssError.NetworkError("<detail>")`（文案 `星历下载失败: …` / `CASIC 星历下载失败: …`）；manifest JSON 解码失败包为 `EpoError.NetworkError("manifest JSON 解析失败: …")`。iOS 对应位置抛 `URLError` / `DecodingError`，`refreshIfStale` 的 `.failed(message)` 因此是 Android 本地化文案；HTTP 非 2xx、长度不符、空选星等文案与 iOS 逐字一致。
3. **协程取消**：`refreshIfStale` / `fetchAndPrepare` 对 `CancellationException` 正常向上传播（iOS 会落入 `catch` 变成 `.failed`）；同时取消底层 OkHttp `Call`。
4. **`pack` 严格长度**：Swift 用 `prefix`（短数组会产出不足 68B，长数组截断）；Android `require` 私钥 28B / 对称密钥 32B，避免写入设备后被 `ERR_INVALID_ARG`。`pack` 仍返回 68B。
5. **selectProfile 负 offset**：Swift 对负 `startOffset` 会越界崩溃；Android 将其视为空区间（`byteLength<=0`/越界同理返回空）。不改变合法 manifest 行为。
6. **manifest JSON 解码容错**：使用既有 `EpoJson`（`ignoreUnknownKeys=true`、字段默认值、`explicitNulls=false`），因此未知字段被忽略、缺失可选字段用默认值；线上实际 manifest（`generatedAt/bytes/records/files/validUntil/sources`）完全匹配，已用真实响应实测解析。
7. **PhoneLocationHelper 并发 provider**：iOS `CLLocationManager` 内部融合；Android 在 GPS 与 NETWORK 均启用时同时发起请求，取最先返回的有效位置（超时/取消时注销全部监听与 `CancellationSignal`）。当前定位的 `altitude` 仅在 `hasAltitude()` 时取真值，否则 `0.0`（与 `CLLocation.altitude` 默认值语义相近）。
8. **CASIC User-Agent**：仍为 `Traceveil-iOS/1.0`（请求头与 iOS 严格一致；服务端未验证该头；若产品要求改 Android 标识只需修改 `CasicAgnssCodec.USER_AGENT` 一处）。`Cache-Control: no-cache`、20s/25s/10s callTimeout 与 iOS timeoutInterval 对应（OkHttp 为整次 call 超时）。
9. **额外实现**：`decompressEpocV1` / `EpocDecodeException`、`EpoRecordInfo`、`EpoError` 的具体子类（Kotlin 密封类代替 Swift enum + NSError）、`EpoCacheManager.cached: StateFlow`、`reload()`、`resetInstanceForTests()`（internal）；对 iOS 无副作用。
10. **未做**：Find My 滚动密钥/SHA-256 KDF/Apple 报告查询（属固件与 tools，不在本任务范围）；`EpoCacheManager` 不校验 manifest `sha256`/`records`（与 iOS 一致，仅比 `bytes`）。

## 5. 验证与证据

### 5.1 独立编译 + JUnit（因并行 WIP 时 Gradle 全量 task 被他人文件阻塞时使用）

用 Gradle 缓存中的 kotlin-compiler-embeddable 2.3.20 + kotlin-serialization 插件对**本任务的 main 源码**与 5 个测试源码文件（4 个测试类 + `EpoGoldenVectors.kt`）单独编译（classpath：kotlin-stdlib、kotlinx-serialization 1.9.0、coroutines-core 1.9.0、okhttp 4.12.0、okio 3.6.0、android-36 android.jar、junit 4.13.2；`androidx.core.content.ContextCompat` 用最小 stub 仅用于编译），然后 `org.junit.runner.JUnitCore` 运行：

```
OK (75 tests)
Time: ~11 s
```

覆盖：`EpoCodecTest`（含 7 个 LZ4 golden、整包 EPOC golden、5 个大包/边界 bundle SHA 对拍）、`CasicAgnssCodecTest`、`EpoCacheManagerTest`（本地 HTTP 服务器）、`FindMyKeyStoreTest`。

### 5.2 Golden 向量来源（独立参考实现）

- LZ4/EPOC：用 `npx tsx` 直接运行 `frontend/src/modules/agnss/EpoCodec.ts` 的 `lz4CompressBlock` / `compressEpoToEpocV1` / `decompressEpocV1`（该文件与 Swift 逐行镜像），对确定性构造的 EPO 记录集生成期望输出；Kotlin 输出十六进制逐字节相同；小包（19 条记录，1368B→1324B）整包 golden 嵌入 `EpoGoldenVectors.kt`，大包（最多 1056 条、76032B）以及 `maxBlockRecords=7`、超 64 条同组拆分、全 LZ4/回退 plain 等用生成器 + SHA-256 对拍。
- P-224：用 Node 24 `crypto.createECDH('secp224r1')`（OpenSSL）对 d=1,2,3,n−1 及 4 组 28B 固定标量生成 57B 公钥，Kotlin 全部逐字节一致；随机密钥另检查在曲线上及 d 与 n−d 的取反关系。
- 真实线上 bundle 抽查（未放入单测，一次性脚本）：`GET https://agnss.mgt.moe/api/epo`（317,808 B，4414 条，manifest `generatedAt=2026-12-19T04:00:23.121Z`）：
  - 14d：`recordCount=4406`，`setsBySystem={G=60,R=60,E=28,C=12}`，`payloadSha256=0ffb731f89ab675809fa49de2f4f860ba28d498405b8fd0965e718288b81a56c`，EPOC `len=173215`，`sha256=fc00711dd8d003e135b2c56550e1aaf405c02cdd4bf5c30ff58371d41893f54f`；
  - 3d：`recordCount=1350`，`setsBySystem={G=12,R=12,E=12,C=12}`，`payloadSha256=04f81d373133ccc79c545c12059319eeda42faf04da1fac68a91a2ac0a7ae493`，EPOC `len=55898`，`sha256=6fcdf7d0a4e4716dc8346848b3dfd529d9576e04800fa61e79cdb03c456fceaf`；
  - 以上 Kotlin `selectProfile` + `compressToEpocV1` 与 TS 参考（`selectEpoProfile` + `compressEpoToEpocV1`）输出 SHA 完全一致；Kotlin 自检解码回 `decodedSha` 与 TS 一致（`2ccf0c…` / `0af01f…`），等于按星座稳定重排后的 payload。
  - 注意线上 raw bundle 内含 SVID 254/255 的掩码头记录（offset 241920 等），全量直接调 `compressToEpocV1(raw)` 会按 Swift 语义抛 `UnknownSvid(254)`；必须先经 `selectProfile`（会跳过 sentinel）再把 `EpoSelection.payload` 交给上传路径。

### 5.3 Gradle 全量模块验证（最终）

其他 teammate 的 UI 文件与测试 import 修好后，在真实 Android Gradle 工程（compileSdk 37 / Kotlin 2.3.20）中执行：

```powershell
cd android
.\gradlew.bat :app:testDebugUnitTest --tests "moe.mgt.traceveil.core.epo.*" --tests "moe.mgt.traceveil.core.findmy.*" --console=plain
```

结果：`BUILD SUCCESSFUL`（`compileDebugKotlin`、`checkDebugAarMetadata`、`compileDebugUnitTestKotlin` 均通过）。JUnit XML 报告：

| 测试类 | tests | failures | errors | skipped |
|---|---:|---:|---:|---:|
| `EpoCodecTest` | 30 | 0 | 0 | 0 |
| `CasicAgnssCodecTest` | 15 | 0 | 0 | 0 |
| `EpoCacheManagerTest` | 15 | 0 | 0 | 0 |
| `FindMyKeyStoreTest` | 15 | 0 | 0 | 0 |
| 合计 | **75** | **0** | **0** | **0** |

报告位于 `android/app/build/test-results/testDebugUnitTest/TEST-moe.mgt.traceveil.core.{epo,findmy}.*.xml`。
（Unity/并行开发过程中主源码曾因他人未完成的 UI 文件暂时不可编译，与本任务文件无关；最终已全部通过。）

## 6. 集成提示（AppContainer 现有接线已匹配）

- `AppContainer` 已使用 `EpoCacheManager.getInstance(appContext)`、`PhoneLocationHelper(appContext)`、`CasicAgnssCodec.fetchAndPrepare(loc)`、`EpoCodec.selectProfile(...)`、`FindMyKeyCodec.generate()/unpack()`、`FindMyKeyBundle.hex(...)`、`EpoCacheManager.RefreshOutcome.*`；这些签名均保持。
- 上传准备顺序（与 iOS `BleManager.swift:921-928` / `DeviceHubView.swift:621-661` 对应）：`cache = epoCache.loadCached()` → `sel = EpoCodec.selectProfile(cache.data, cache.manifest, profile)` → 可选 `loc = locationHelper.requestSilentOneShot(2_000)`/`requestOneShot(3_000)` → `PreparedEpoUpload(profile, sel.payload, sel.recordCount, sel.setsBySystem, cache.manifest, refUtcSec = System.currentTimeMillis()/1000, refLat = loc?.latitude, refLon = loc?.longitude, refAltM = loc?.altitude)` → `ble.uploadEpo(prepared)`（`BleManager.doUploadEpo` 会调 `EpoCodec.compressToEpocV1(prepared.rawPayload)`）。
- 权限：`requestOneShot` 需要宿主先确保 `ACCESS_FINE_LOCATION` 或 `ACCESS_COARSE_LOCATION` 已授予；可把 `onPermissionRequired = { activity.requestPermissions(...) }` 传入（默认 null 时仅返回 null）。`requestSilentOneShot` 永不触发权限申请。
- Compose 观察缓存：`val bundle by epoCache.cached.collectAsState()`；或在 `onResume` 调 `epoCache.reload()`。
- 安全：`FindMyKeyBundle` 不在日志输出密钥（`toString()` 仅 epoch/长度）；导出 JSON 含明文私钥，仅用户主动备份时写出，勿写入 logcat/崩溃上报。
