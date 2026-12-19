package moe.mgt.traceveil.core.epo

import android.content.Context
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.doubleOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.longOrNull
import okhttp3.Call
import okhttp3.Callback
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant
import java.time.OffsetDateTime
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

@Serializable
private data class EpoCacheMeta(
    val fetchedAt: Long,
)

/**
 * 以可取消方式执行一次 OkHttp 调用（OkHttp 线程池异步执行，不占用调用方线程）。
 * 取消协程时同时取消底层 Call；响应关闭由调用方 `use` 负责。
 */
internal suspend fun awaitHttpResponse(
    client: OkHttpClient,
    request: Request,
): Response =
    suspendCancellableCoroutine { cont ->
        val call = client.newCall(request)
        cont.invokeOnCancellation {
            try {
                call.cancel()
            } catch (_: Throwable) {
            }
        }
        call.enqueue(
            object : Callback {
                override fun onFailure(
                    call: Call,
                    e: IOException,
                ) {
                    if (cont.isActive) cont.resumeWithException(e)
                }

                override fun onResponse(
                    call: Call,
                    response: Response,
                ) {
                    if (cont.isActive) {
                        cont.resume(response)
                    } else {
                        try {
                            response.close()
                        } catch (_: Throwable) {
                        }
                    }
                }
            },
        )
    }

/**
 * EPO 离线缓存与下载器。语义对齐 `ios/Traceveil/Core/EpoCodec.swift:483-637`。
 *
 * 缓存目录：`context.applicationContext.filesDir/epo`（私有持久目录，不放 cacheDir 以免被系统清理），
 * 文件名与 iOS 一致：
 * - `epo_bundle.bin`：原始 72 字节对齐 EPO 记录串（与 iOS/服务器字节一致）
 * - `epo_manifest.json`：服务器返回的 manifest 原始 JSON 字节（与 iOS 字节一致）
 * - `epo_meta.json`：`{"fetchedAt": <epoch millis>}`（Android 自有元数据格式；读取时兼容 iOS 的
 *   Swift Date 参考秒 Double）
 *
 * 线程模型：网络走 OkHttp 异步回调；磁盘读写与 JSON 解析在 [ioDispatcher]（默认 [Dispatchers.IO]）上执行。
 * 可观察状态 [cached] 为 `StateFlow<CachedEpoBundle?>`，每次成功更新/对齐后发出新值，供 Compose 收集刷新。
 *
 * 可通过主构造函数注入 [cacheDir]/[client]/URL/[clockMs]/[ioDispatcher] 做单测；
 * 生产代码用 [getInstance]（或命名别名 [shared]）获取进程单例。
 */
class EpoCacheManager(
    private val cacheDir: File,
    private val client: OkHttpClient = defaultClient(),
    private val manifestUrl: String = EpoCodec.DEFAULT_MANIFEST_URL,
    private val dataUrl: String = EpoCodec.DEFAULT_DATA_URL,
    private val clockMs: () -> Long = { System.currentTimeMillis() },
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
    /** Android 入口：使用应用私有持久目录 `filesDir/epo` 的进程单例。 */
    constructor(context: Context) : this(File(context.applicationContext.filesDir, "epo"))

    sealed class RefreshOutcome {
        data class Downloaded(
            val bundle: CachedEpoBundle,
        ) : RefreshOutcome()

        data class AlreadyUpToDate(
            val bundle: CachedEpoBundle,
        ) : RefreshOutcome()

        data class SkippedCooldown(
            val bundle: CachedEpoBundle?,
        ) : RefreshOutcome()

        data class Failed(
            val message: String,
        ) : RefreshOutcome()
    }

    private val dataFile: File get() = File(cacheDir, DATA_FILE_NAME)
    private val manifestFile: File get() = File(cacheDir, MANIFEST_FILE_NAME)
    private val metaFile: File get() = File(cacheDir, META_FILE_NAME)

    private val lock = Any()
    private var isRefreshing = false
    private var lastCheckAttemptAtMs: Long? = null

    private val _cached = MutableStateFlow<CachedEpoBundle?>(null)

    /** 当前缓存（由 [loadCached] 初始值以及每次下载/对齐更新驱动）。 */
    val cached: StateFlow<CachedEpoBundle?> = _cached.asStateFlow()

    /** Swift 命名别名：`EpoCacheManager.shared.cached`。 */
    val cache: StateFlow<CachedEpoBundle?> get() = cached

    init {
        _cached.value =
            try {
                loadCached()
            } catch (_: Throwable) {
                null
            }
    }

    // ------------------------------------------------------------- 读取缓存

    /**
     * 从磁盘加载缓存；data 或 manifest 缺失/解码失败返回 null。
     * `fetchedAt` 取 `epo_meta.json`，缺失或损坏时回退为 manifest.generatedAt 的解析值，再失败为 0（对应 `.distantPast`）。
     */
    fun loadCached(): CachedEpoBundle? {
        val data =
            try {
                dataFile.readBytes()
            } catch (_: Throwable) {
                return null
            }
        val manifestText =
            try {
                manifestFile.readText(Charsets.UTF_8)
            } catch (_: Throwable) {
                return null
            }
        val manifest =
            try {
                EpoJson.decodeFromString(EpoManifest.serializer(), manifestText)
            } catch (_: Throwable) {
                return null
            }
        val fetchedAt = readMetaFetchedAt() ?: parseIsoToEpochMs(manifest.generatedAt) ?: 0L
        return CachedEpoBundle(data = data, manifest = manifest, fetchedAt = fetchedAt)
    }

    /** 重新从磁盘读取并同步到 [cached]。 */
    fun reload(): CachedEpoBundle? {
        val bundle = loadCached()
        _cached.value = bundle
        return bundle
    }

    // ------------------------------------------------------------- 刷新入口

    /**
     * 轻量检查 `/api/epo/manifest`（约 1 KB），仅在无缓存或服务端 `generatedAt`/字节数变化时下载完整 bundle。
     *
     * - 有缓存且非 [forceCheck] 时，距上次检查不足 [checkCooldownSeconds]（默认 900 s）直接
     *   [RefreshOutcome.SkippedCooldown]；已有刷新在跑时并发调用同样返回 SkippedCooldown。
     * - manifest 成功获取后立即记录 `lastCheckAttemptAt`（之后的 bundle 下载失败在冷却期内普通刷新会被跳过）。
     * - 未变化时只刷新 meta 的 fetchedAt / 内存 bundle，不发数据请求。
     * - 不抛异常：所有失败（含取消以外的 Throwable）→ [RefreshOutcome.Failed]。
     * - 与 Swift 的偏差：协程取消（[CancellationException]）会正常向上传播而不是转成 Failed。
     */
    suspend fun refreshIfStale(
        checkCooldownSeconds: Long = 15 * 60,
        forceCheck: Boolean = false,
    ): RefreshOutcome {
        val existing = withContext(ioDispatcher) { loadCached() }
        val acquired =
            synchronized(lock) {
                if (isRefreshing) {
                    false
                } else {
                    val last = lastCheckAttemptAtMs
                    if (!forceCheck &&
                        existing != null &&
                        last != null &&
                        clockMs() - last < checkCooldownSeconds * 1000L
                    ) {
                        false
                    } else {
                        isRefreshing = true
                        true
                    }
                }
            }
        if (!acquired) return RefreshOutcome.SkippedCooldown(existing)
        try {
            val (mData, remoteManifest) = fetchRemoteManifest()
            synchronized(lock) { lastCheckAttemptAtMs = clockMs() }

            if (existing != null &&
                existing.manifest.generatedAt == remoteManifest.generatedAt &&
                existing.data.size == remoteManifest.bytes &&
                remoteManifest.bytes > 0
            ) {
                // 服务端 bundle 未变化：只刷新本地检查时间，不重复下载 300+ KB。
                val now = clockMs()
                withContext(ioDispatcher) {
                    try {
                        writeAtomically(
                            metaFile,
                            EpoJson
                                .encodeToString(EpoCacheMeta.serializer(), EpoCacheMeta(now))
                                .toByteArray(Charsets.UTF_8),
                        )
                    } catch (_: Throwable) {
                        // meta 写失败忽略（同 Swift try?）。
                    }
                }
                val updated = CachedEpoBundle(existing.data, existing.manifest, now)
                _cached.value = updated
                return RefreshOutcome.AlreadyUpToDate(updated)
            }

            val bundle = downloadAndStore(mData, remoteManifest)
            return RefreshOutcome.Downloaded(bundle)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Throwable) {
            return RefreshOutcome.Failed(e.message ?: e.javaClass.simpleName)
        } finally {
            synchronized(lock) { isRefreshing = false }
        }
    }

    /**
     * 手动强制刷新：获取 manifest → 下载并落盘 → 更新 `lastCheckAttemptAt` → 返回 bundle。
     * 不受冷却限制；失败抛异常（[EpoError] / [IOException] 等）。
     */
    suspend fun fetchAndCache(): CachedEpoBundle {
        val (mData, manifest) = fetchRemoteManifest()
        val bundle = downloadAndStore(mData, manifest)
        synchronized(lock) { lastCheckAttemptAtMs = clockMs() }
        return bundle
    }

    // ------------------------------------------------------------- 网络/落盘

    private suspend fun fetchRemoteManifest(): Pair<ByteArray, EpoManifest> {
        val request =
            Request
                .Builder()
                .url(manifestUrl)
                .header("Cache-Control", "no-cache")
                .build()
        val callClient = client.newBuilder().callTimeout(MANIFEST_TIMEOUT_SEC, TimeUnit.SECONDS).build()
        val mData: ByteArray =
            try {
                awaitHttpResponse(callClient, request).use { resp ->
                    if (resp.code !in 200..299) {
                        throw EpoError.NetworkError("manifest HTTP ${resp.code}")
                    }
                    resp.body?.bytes() ?: ByteArray(0)
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: EpoError) {
                throw e
            } catch (e: IOException) {
                throw EpoError.NetworkError(e.message ?: e.javaClass.simpleName)
            }
        val manifest =
            try {
                EpoJson.decodeFromString(EpoManifest.serializer(), mData.toString(Charsets.UTF_8))
            } catch (e: CancellationException) {
                throw e
            } catch (e: Throwable) {
                throw EpoError.NetworkError("manifest JSON 解析失败: ${e.message ?: e.javaClass.simpleName}")
            }
        return mData to manifest
    }

    private suspend fun fetchEpoData(): ByteArray {
        val request =
            Request
                .Builder()
                .url(dataUrl)
                .header("Cache-Control", "no-cache")
                .build()
        val callClient = client.newBuilder().callTimeout(DATA_TIMEOUT_SEC, TimeUnit.SECONDS).build()
        return try {
            awaitHttpResponse(callClient, request).use { resp ->
                if (resp.code !in 200..299) {
                    throw EpoError.NetworkError("epo HTTP ${resp.code}")
                }
                resp.body?.bytes() ?: ByteArray(0)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: EpoError) {
            throw e
        } catch (e: IOException) {
            throw EpoError.NetworkError(e.message ?: e.javaClass.simpleName)
        }
    }

    private suspend fun downloadAndStore(
        manifestData: ByteArray,
        manifest: EpoManifest,
    ): CachedEpoBundle {
        val eData = fetchEpoData()
        if (eData.isEmpty() || eData.size % EpoCodec.RECORD_BYTES != 0) {
            throw EpoError.InvalidLength(eData.size)
        }
        if (manifest.bytes > 0 && manifest.bytes != eData.size) {
            // 服务端可能在两次请求之间滚动了 bundle：重取一次 manifest 对齐。
            val (mData2, manifest2) = fetchRemoteManifest()
            if (manifest2.bytes != 0 && manifest2.bytes != eData.size) {
                throw EpoError.InvalidLength(eData.size)
            }
            return persistCache(eData, mData2, manifest2)
        }
        return persistCache(eData, manifestData, manifest)
    }

    private suspend fun persistCache(
        eData: ByteArray,
        mData: ByteArray,
        manifest: EpoManifest,
    ): CachedEpoBundle {
        val now = clockMs()
        val bundle = CachedEpoBundle(data = eData, manifest = manifest, fetchedAt = now)
        withContext(ioDispatcher) {
            writeAtomically(dataFile, eData)
            writeAtomically(manifestFile, mData)
            writeAtomically(
                metaFile,
                EpoJson.encodeToString(EpoCacheMeta.serializer(), EpoCacheMeta(now)).toByteArray(Charsets.UTF_8),
            )
        }
        _cached.value = bundle
        return bundle
    }

    private fun readMetaFetchedAt(): Long? {
        val text =
            try {
                metaFile.readText(Charsets.UTF_8)
            } catch (_: Throwable) {
                return null
            }
        return parseMetaFetchedAt(text)
    }

    private fun parseMetaFetchedAt(text: String): Long? {
        val obj =
            try {
                EpoJson.parseToJsonElement(text).jsonObject
            } catch (_: Throwable) {
                return null
            }
        val prim = obj["fetchedAt"] as? JsonPrimitive ?: return null
        if (prim.isString) return null
        val long = prim.longOrNull
        if (long != null) {
            return if (long >= EPOCH_MS_THRESHOLD) {
                long
            } else {
                ((long + SWIFT_REFERENCE_DATE_UNIX_SEC) * 1000L)
            }
        }
        val dbl = prim.doubleOrNull ?: return null
        return if (dbl >= EPOCH_MS_THRESHOLD.toDouble()) {
            dbl.toLong()
        } else {
            ((dbl + SWIFT_REFERENCE_DATE_UNIX_SEC) * 1000.0).toLong()
        }
    }

    private fun parseIsoToEpochMs(text: String): Long? {
        if (text.isEmpty()) return null
        try {
            return Instant.parse(text).toEpochMilli()
        } catch (_: Throwable) {
        }
        try {
            return OffsetDateTime.parse(text).toInstant().toEpochMilli()
        } catch (_: Throwable) {
        }
        return null
    }

    private fun writeAtomically(
        target: File,
        bytes: ByteArray,
    ) {
        val dir = target.parentFile ?: cacheDir
        if (!dir.isDirectory && !dir.mkdirs() && !dir.isDirectory) {
            throw IOException("无法创建星历缓存目录: ${dir.path}")
        }
        val tmp = File(dir, target.name + ".tmp")
        try {
            FileOutputStream(tmp).use { out ->
                out.write(bytes)
                out.flush()
                try {
                    out.fd.sync()
                } catch (_: Throwable) {
                }
            }
            try {
                Files.move(
                    tmp.toPath(),
                    target.toPath(),
                    StandardCopyOption.REPLACE_EXISTING,
                    StandardCopyOption.ATOMIC_MOVE,
                )
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
        } catch (e: Throwable) {
            try {
                tmp.delete()
            } catch (_: Throwable) {
            }
            throw e
        }
    }

    companion object {
        const val DATA_FILE_NAME = "epo_bundle.bin"
        const val MANIFEST_FILE_NAME = "epo_manifest.json"
        const val META_FILE_NAME = "epo_meta.json"
        const val MANIFEST_TIMEOUT_SEC = 10L
        const val DATA_TIMEOUT_SEC = 25L

        private const val SWIFT_REFERENCE_DATE_UNIX_SEC = 978_307_200L
        private const val EPOCH_MS_THRESHOLD = 1_000_000_000_000L

        @Volatile
        private var instance: EpoCacheManager? = null

        private fun defaultClient(): OkHttpClient = OkHttpClient()

        /** 进程单例（首次调用时用 applicationContext 构造，缓存目录 `filesDir/epo`）。 */
        fun getInstance(context: Context): EpoCacheManager =
            instance ?: synchronized(this) {
                instance ?: EpoCacheManager(context).also { instance = it }
            }

        /** Swift 命名别名：`EpoCacheManager.shared`。 */
        fun shared(context: Context): EpoCacheManager = getInstance(context)

        /** 仅测试用：清空进程单例。 */
        internal fun resetInstanceForTests() {
            synchronized(this) { instance = null }
        }
    }
}
