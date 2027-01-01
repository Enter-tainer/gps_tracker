package moe.mgt.traceveil.core.cloud

import android.content.Context
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.jsonObject
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.etl.RustCloudEtlAdapter
import moe.mgt.traceveil.core.native.FogRendererHandle
import moe.mgt.traceveil.core.native.RegionRendererHandle
import moe.mgt.traceveil.core.track.GpsPoint
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong

/** Observable state of the cloud sync store (mirrors `@Published` properties of CloudSyncStore.swift:61-73). */
data class CloudSyncState(
    val stats: CloudBootstrapStats? = null,
    val tracks: List<CloudTrackMetadata> = emptyList(),
    val visitedRegions: List<CloudVisitedRegion> = emptyList(),
    val isRefreshing: Boolean = false,
    /** Epoch milliseconds; mirrors iOS `lastSyncedAt: Date?`. */
    val lastSyncedAtMillis: Long? = null,
    val activeIngestStage: String? = null,
    val rebuildStage: String? = null,
    val ingestingRecordIds: Set<String> = emptySet(),
    val syncError: String? = null,
    val fogRevision: Long = 0L,
    val regionRevision: Long = 0L,
)

/**
 * Per-operation network timeouts (milliseconds) for [CloudSyncStore]. Defaults mirror iOS
 * `URLRequest.timeoutInterval` values; tests may inject short values to exercise timeout
 * handling without waiting.
 */
data class CloudSyncTimeouts(
    val bootstrapMs: Long = 30_000L,
    val refreshFogMs: Long = 45_000L,
    val ingestFogMs: Long = 45_000L,
    val uploadMs: Long = 120_000L,
    val trackPointsMs: Long = 30_000L,
    val spatialMs: Long = 20_000L,
    val regionsMetaMs: Long = 30_000L,
    val mvtVersionMs: Long = 10_000L,
    val regionTileMs: Long = 20_000L,
)

/**
 * Android port of `ios/Traceveil/Core/CloudSyncStore.swift`.
 *
 * Responsibilities:
 * - refresh `/api/bootstrap` + ETag-aware `/api/fog` into `CloudCache/`
 * - local track ingestion (decode -> GPSL0 v3 -> summary -> Z15/Z21 fog rasterize ->
 *   merge into latest global fog -> best-effort administrative region classification ->
 *   single `POST /api/tracks/upload` or batch `POST /api/tracks/batch-upload` ->
 *   local cache/state update -> mark uploaded)
 * - on-demand `GET /api/tracks/{id}/gpsl0`
 * - `POST /api/query-spatial`
 * - administrative region MVT tile fetching/caching (0..10)
 *
 * Heavy Rust ETL work is delegated to [CloudEtl]; fog/region renderer handles are
 * produced by injected factories (wire `FogRendererHandle`/`RegionRendererHandle` there).
 */
class CloudSyncStore(
    private val auth: CloudAuthManager,
    private val etl: CloudEtl,
    private val cacheDir: File,
    private val fogHandleFactory: ((ByteArray) -> CloudFogHandle)? = null,
    private val regionHandleFactory: ((List<CloudVisitedRegion>) -> CloudRegionHandle)? = null,
    private val clock: () -> Long = System::currentTimeMillis,
    private val timeouts: CloudSyncTimeouts = CloudSyncTimeouts(),
) {
    constructor(
        context: Context,
        auth: CloudAuthManager,
        etl: CloudEtl,
        fogHandleFactory: ((ByteArray) -> CloudFogHandle)? = null,
        regionHandleFactory: ((List<CloudVisitedRegion>) -> CloudRegionHandle)? = null,
    ) : this(
        auth = auth,
        etl = etl,
        cacheDir = File(context.applicationContext.filesDir, CACHE_DIR_NAME),
        fogHandleFactory = fogHandleFactory,
        regionHandleFactory = regionHandleFactory,
    )

    /**
     * Production wiring: Rust ETL through [RustCloudEtlAdapter], and the native
     * `FogRendererHandle` / `RegionRendererHandle` (which implement [CloudFogHandle] /
     * [CloudRegionHandle]) as the tile renderer factories.
     */
    constructor(context: Context, auth: CloudAuthManager) : this(
        auth = auth,
        etl = RustCloudEtlAdapter(),
        cacheDir = File(context.applicationContext.filesDir, CACHE_DIR_NAME),
        fogHandleFactory = { data -> FogRendererHandle(data) },
        regionHandleFactory = { regions -> RegionRendererHandle(regions) },
    )

    private val _state = MutableStateFlow(CloudSyncState())
    val state: StateFlow<CloudSyncState> = _state.asStateFlow()

    val stats: CloudBootstrapStats? get() = _state.value.stats
    val tracks: List<CloudTrackMetadata> get() = _state.value.tracks
    val visitedRegions: List<CloudVisitedRegion> get() = _state.value.visitedRegions
    val isRefreshing: Boolean get() = _state.value.isRefreshing
    val lastSyncedAtMillis: Long? get() = _state.value.lastSyncedAtMillis
    val activeIngestStage: String? get() = _state.value.activeIngestStage
    val ingestingRecordIds: Set<String> get() = _state.value.ingestingRecordIds
    val fogRevision: Long get() = _state.value.fogRevision
    val regionRevision: Long get() = _state.value.regionRevision

    var syncError: String?
        get() = _state.value.syncError
        set(value) {
            _state.update { it.copy(syncError = value) }
        }

    /** Latest FGP1 global fog pack bytes (empty until loaded or refreshed). */
    @Volatile
    var fogBytes: ByteArray = ByteArray(0)
        private set

    /** Latest ETag for `/api/fog`; null after cache clear or a fog write without ETag. */
    @Volatile
    var fogEtag: String? = null
        private set

    /** Fog renderer handle when [fogHandleFactory] was supplied (native `FogRendererHandle` adapter). */
    @Volatile
    var fogHandle: CloudFogHandle? = null
        private set

    /** Region renderer handle when [regionHandleFactory] was supplied. */
    @Volatile
    var regionHandle: CloudRegionHandle? = null
        private set

    /** Stats of the current fog pack: native handle stats when wired, else FGP1 header fallback. */
    val fogStats: FogStats
        get() = fogHandle?.stats ?: parseFogHeaderStats(fogBytes)

    private val refreshMutex = Mutex()

    /** Serializes refresh vs ingest read-modify-write of cloud state, fog and bootstrap caches. */
    private val cloudStateMutex = Mutex()

    /**
     * Monotonic generation bumped at the start of [clearOfflineCache]. Async cache writers capture
     * it when they start and re-check it after every suspension / before committing, so work that
     * was in flight across a cache clear cannot resurrect old state or files.
     */
    private val cacheEpoch = AtomicLong(0L)

    private fun currentCacheEpoch(): Long = cacheEpoch.get()

    private fun isCacheEpochCurrent(epoch: Long): Boolean = cacheEpoch.get() == epoch

    private class CacheInvalidatedException : IOException("缓存已清除")

    private val ingestLock = Any()
    private val mvtScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mvtMemLock = Any()
    private val mvtMemCache =
        object : LinkedHashMap<String, ByteArray>(16, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ByteArray>?): Boolean = size > MVT_MEMORY_CACHE_LIMIT
        }
    private val inFlightLock = Any()
    private val inFlightMvtTasks = HashMap<String, Deferred<ByteArray>>()

    @Volatile
    private var cachedMvtVersion: String? = null

    /** Last version prefix persisted under `mvt/version.txt` (usable offline before version fetch). */
    @Volatile
    private var persistedMvtVersion: String? = null

    /** Server URL the on-disk MVT cache belongs to (`mvt/server.txt`). */
    @Volatile
    private var persistedMvtServerUrl: String? = null

    private val mvtStateLock = Any()

    private val tracksCacheDir: File
        get() = File(cacheDir, "tracks").also { if (!it.exists()) it.mkdirs() }
    private val mvtCacheDir: File
        get() = mvtCacheDirRaw.also { if (!it.exists()) it.mkdirs() }
    private val mvtCacheDirRaw: File
        get() = File(cacheDir, "mvt")
    private val bootstrapFile: File get() = File(cacheDir, "bootstrap.json")
    private val fogFile: File get() = File(cacheDir, "global-fog.bin")
    private val fogEtagFile: File get() = File(cacheDir, "fog.etag")
    private val regionsMetaFile: File get() = File(cacheDir, "regions-meta.json")

    init {
        runCatching { regionHandle = regionHandleFactory?.invoke(emptyList()) }
        runCatching { fogHandle = fogHandleFactory?.invoke(ByteArray(0)) }
        loadOfflineCache()
    }

    // -----------------------------------------------------------------------
    // Offline cache lifecycle (CloudSyncStore.swift:119-179)
    // -----------------------------------------------------------------------

    fun loadOfflineCache() {
        var lastSynced: Long? = _state.value.lastSyncedAtMillis
        if (bootstrapFile.exists()) {
            val decoded =
                runCatching {
                    CloudJson.decodeFromString(
                        CloudBootstrapResponse.serializer(),
                        bootstrapFile.readBytes().utf8Text(),
                    )
                }.getOrNull()
            if (decoded != null) {
                _state.update {
                    it.copy(
                        stats = decoded.stats,
                        tracks = decoded.tracks,
                        visitedRegions = decoded.regions,
                    )
                }
                rebuildRegionHandle(decoded.regions)
            }
            val modified = bootstrapFile.lastModified()
            if (modified > 0L) lastSynced = modified
        }
        if (fogFile.exists()) {
            val data = runCatching { fogFile.readBytes() }.getOrNull()
            if (data != null && data.isNotEmpty()) {
                fogBytes = data
                replaceFogHandle(data)
                _state.update { it.copy(fogRevision = it.fogRevision + 1L) }
            }
        }
        if (fogEtagFile.exists()) {
            fogEtag = runCatching { fogEtagFile.readText().trim() }.getOrNull()
        }
        loadPersistedMvtState()
        ensureMvtCacheServer(auth.credentials?.url)
        if (lastSynced != null) {
            _state.update { it.copy(lastSyncedAtMillis = lastSynced) }
        }
    }

    fun clearOfflineCache() {
        // Must happen before any state/disk mutation so concurrent writers observe the new epoch.
        cacheEpoch.incrementAndGet()
        runCatching { cacheDir.deleteRecursively() }
        synchronized(inFlightLock) {
            for (task in inFlightMvtTasks.values) task.cancel()
            inFlightMvtTasks.clear()
        }
        synchronized(mvtMemLock) { mvtMemCache.clear() }
        synchronized(mvtStateLock) {
            cachedMvtVersion = null
            persistedMvtVersion = null
            persistedMvtServerUrl = null
        }
        fogBytes = ByteArray(0)
        fogEtag = null
        replaceFogHandle(ByteArray(0))
        _state.update {
            it.copy(
                stats = null,
                tracks = emptyList(),
                visitedRegions = emptyList(),
                lastSyncedAtMillis = null,
                syncError = null,
                isRefreshing = false,
                activeIngestStage = null,
                ingestingRecordIds = emptySet(),
                fogRevision = it.fogRevision + 1L,
            )
        }
        rebuildRegionHandle(emptyList())
    }

    private fun saveBootstrapCache(
        bootstrap: CloudBootstrapResponse,
        epoch: Long? = null,
    ) {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        runCatching {
            val data =
                CloudJson
                    .encodeToString(CloudBootstrapResponse.serializer(), bootstrap)
                    .toByteArray(Charsets.UTF_8)
            writeBytesAtomically(bootstrapFile, data, epoch)
        }
    }

    private fun saveFogCache(
        data: ByteArray,
        etag: String?,
        epoch: Long? = null,
    ) {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        fogBytes = data
        runCatching {
            if (epoch != null && !isCacheEpochCurrent(epoch)) return@runCatching
            writeBytesAtomically(fogFile, data, epoch)
            if (!etag.isNullOrEmpty()) {
                if (epoch != null && !isCacheEpochCurrent(epoch)) return@runCatching
                fogEtag = etag
                writeBytesAtomically(fogEtagFile, etag.toByteArray(Charsets.UTF_8), epoch)
            } else {
                fogEtag = null
                fogEtagFile.delete()
            }
        }
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        replaceFogHandle(data, epoch)
        _state.update {
            if (epoch == null || isCacheEpochCurrent(epoch)) it.copy(fogRevision = it.fogRevision + 1L) else it
        }
    }

    private fun replaceFogHandle(
        data: ByteArray,
        epoch: Long? = null,
    ) {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        val old = fogHandle
        fogHandle = null
        runCatching { old?.close() }
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        fogHandle = fogHandleFactory?.let { factory -> runCatching { factory(data) }.getOrNull() }
    }

    private fun rebuildRegionHandle(
        regions: List<CloudVisitedRegion>,
        epoch: Long? = null,
    ): Boolean {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return false
        val old = regionHandle
        regionHandle = null
        runCatching { old?.close() }
        if (epoch != null && !isCacheEpochCurrent(epoch)) return false
        val next = regionHandleFactory?.let { factory -> runCatching { factory(regions) }.getOrNull() }
        if (epoch != null && !isCacheEpochCurrent(epoch)) {
            runCatching { next?.close() }
            return false
        }
        regionHandle = next
        _state.update {
            if (epoch == null || isCacheEpochCurrent(epoch)) it.copy(regionRevision = it.regionRevision + 1L) else it
        }
        return epoch == null || isCacheEpochCurrent(epoch)
    }

    // -----------------------------------------------------------------------
    // MVT version persistence (offline cold-start support)
    // -----------------------------------------------------------------------

    private fun loadPersistedMvtState() {
        val root = mvtCacheDirRaw
        val version =
            runCatching {
                File(root, MVT_VERSION_FILE).takeIf { it.isFile }?.readText(Charsets.UTF_8)?.trim()
            }.getOrNull()?.takeIf { it.isNotEmpty() }?.let { sanitizeMvtVersion(it) }
        val server =
            runCatching {
                File(root, MVT_SERVER_FILE).takeIf { it.isFile }?.readText(Charsets.UTF_8)?.trim()
            }.getOrNull()?.takeIf { it.isNotEmpty() }?.trimEnd('/')
        synchronized(mvtStateLock) {
            persistedMvtVersion = version
            persistedMvtServerUrl = server
        }
    }

    /**
     * Drops cached MVT tiles/version when the active credentials point at a different server
     * than the one that produced the on-disk MVT cache. Caller must hold [mvtStateLock].
     */
    private fun clearMvtCacheLocked() {
        runCatching { mvtCacheDirRaw.deleteRecursively() }
        cachedMvtVersion = null
        persistedMvtVersion = null
        persistedMvtServerUrl = null
        synchronized(mvtMemLock) { mvtMemCache.clear() }
    }

    private fun ensureMvtCacheServer(
        baseUrl: String?,
        epoch: Long? = null,
    ) {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return
        val expected = baseUrl?.trim()?.trimEnd('/')?.takeIf { it.isNotEmpty() } ?: return
        synchronized(mvtStateLock) {
            if (epoch != null && !isCacheEpochCurrent(epoch)) return
            val stored = persistedMvtServerUrl
            if (stored != null && stored != expected) {
                clearMvtCacheLocked()
            }
        }
    }

    /** Records the server-confirmed MVT version together with the server that produced it. */
    private fun persistMvtVersionLocked(
        version: String,
        baseUrl: String,
        epoch: Long = currentCacheEpoch(),
    ) {
        val safeVer = sanitizeMvtVersion(version)
        val normalizedServer = baseUrl.trim().trimEnd('/')
        synchronized(mvtStateLock) {
            if (!isCacheEpochCurrent(epoch)) return
            val storedServer = persistedMvtServerUrl
            if (storedServer != null && storedServer != normalizedServer) {
                clearMvtCacheLocked()
            }
            if (!isCacheEpochCurrent(epoch)) return
            cachedMvtVersion = version
            persistedMvtVersion = safeVer
            persistedMvtServerUrl = normalizedServer
            runCatching {
                val root = mvtCacheDir
                writeBytesAtomically(
                    File(root, MVT_VERSION_FILE),
                    safeVer.toByteArray(Charsets.UTF_8),
                    epoch,
                )
                if (!isCacheEpochCurrent(epoch)) return@runCatching
                writeBytesAtomically(
                    File(root, MVT_SERVER_FILE),
                    normalizedServer.toByteArray(Charsets.UTF_8),
                    epoch,
                )
            }
        }
    }

    /**
     * Reads a cached MVT tile for [z]/[x]/[y], preferring [prefix] and falling back to any
     * version-prefixed file for the same tile (covers a missing/older `version.txt`).
     */
    private fun readMvtDiskTile(
        clampedZ: Int,
        x: Int,
        y: Int,
        prefix: String,
        allowVersionFallback: Boolean,
    ): ByteArray? {
        val root = mvtCacheDirRaw
        val suffix = "_${clampedZ}_${x}_$y.mvt"
        val preferred = File(root, "${sanitizeMvtVersion(prefix)}$suffix")
        val preferredBytes =
            runCatching {
                if (preferred.isFile) preferred.readBytes() else null
            }.getOrNull()
        if (preferredBytes != null) return preferredBytes
        // Only legacy/unknown-version caches may locate a tile under an arbitrary old prefix.
        // Once a version is known, a miss for that exact prefix must go to the version/network
        // path instead of resurrecting stale bytes from another version.
        if (!allowVersionFallback) return null
        return runCatching {
            root
                .listFiles { f -> f.isFile && f.name.endsWith(suffix) }
                ?.sortedByDescending { it.lastModified() }
                ?.firstOrNull()
                ?.let { file -> if (file.isFile) file.readBytes() else null }
        }.getOrNull()
    }

    // -----------------------------------------------------------------------
    // Refresh (CloudSyncStore.swift:183-233)
    // -----------------------------------------------------------------------

    /**
     * Refreshes `/api/bootstrap` then `/api/fog` (ETag-aware). Never throws:
     * failures are written to [CloudSyncState.syncError]. Concurrent calls are dropped
     * while a refresh is in flight.
     */
    suspend fun refreshFromCloud(trackStore: CloudTrackStore? = null) {
        if (!auth.isSignedIn) return
        if (!refreshMutex.tryLock()) return
        val epoch = currentCacheEpoch()
        _state.update {
            if (isCacheEpochCurrent(epoch)) it.copy(isRefreshing = true, syncError = null) else it
        }
        try {
            cloudStateMutex.withLock {
                if (!isCacheEpochCurrent(epoch)) return@withLock
                val token = auth.validAccessToken(forceRefresh = false)
                if (!isCacheEpochCurrent(epoch)) return@withLock
                val baseUrl = token.baseUrl
                ensureMvtCacheServer(baseUrl, epoch)
                if (!isCacheEpochCurrent(epoch)) return@withLock

                // 1. /api/bootstrap
                val bootRequest =
                    Request
                        .Builder()
                        .url("$baseUrl/api/bootstrap")
                        .header("Accept", "application/json")
                        .get()
                        .build()
                val bootRes = executeAuthorized(bootRequest, timeouts.bootstrapMs)
                if (!isCacheEpochCurrent(epoch)) return@withLock
                if (bootRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(bootRes.code, bootRes.body.utf8Text().take(200))
                }
                val decoded =
                    try {
                        CloudJson.decodeFromString(CloudBootstrapResponse.serializer(), bootRes.body.utf8Text())
                    } catch (e: Exception) {
                        throw CloudSyncError.InvalidResponse
                    }
                if (!isCacheEpochCurrent(epoch)) return@withLock
                _state.update {
                    if (isCacheEpochCurrent(epoch)) {
                        it.copy(stats = decoded.stats, tracks = decoded.tracks, visitedRegions = decoded.regions)
                    } else {
                        it
                    }
                }
                if (!isCacheEpochCurrent(epoch)) return@withLock
                rebuildRegionHandle(decoded.regions, epoch)
                if (!isCacheEpochCurrent(epoch)) return@withLock
                saveBootstrapCache(decoded, epoch)
                if (!isCacheEpochCurrent(epoch)) return@withLock
                trackStore?.reconcileWithCloudTracks(decoded.tracks)
                if (!isCacheEpochCurrent(epoch)) return@withLock

                // 2. /api/fog (ETag aware)
                val fogRequestBuilder = Request.Builder().url("$baseUrl/api/fog").get()
                val etag = fogEtag
                if (!etag.isNullOrEmpty() && fogBytes.isNotEmpty()) {
                    fogRequestBuilder.header("If-None-Match", etag)
                }
                val fogRes = executeAuthorized(fogRequestBuilder.build(), timeouts.refreshFogMs)
                if (!isCacheEpochCurrent(epoch)) return@withLock
                when {
                    fogRes.code == 304 -> Unit
                    fogRes.code in 200..299 -> saveFogCache(fogRes.body, fogRes.etag, epoch)
                    else -> throw CloudSyncError.HttpError(fogRes.code, "获取迷雾数据失败")
                }
                if (!isCacheEpochCurrent(epoch)) return@withLock
                _state.update {
                    if (isCacheEpochCurrent(epoch)) it.copy(lastSyncedAtMillis = clock()) else it
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            _state.update {
                if (isCacheEpochCurrent(epoch)) it.copy(syncError = e.message ?: e.toString()) else it
            }
        } finally {
            _state.update { it.copy(isRefreshing = false) }
            refreshMutex.unlock()
        }
    }

    // -----------------------------------------------------------------------
    // Ingestion (CloudSyncStore.swift:235-417)
    // -----------------------------------------------------------------------

    private data class EtlOutput(
        val gpsl0Bytes: ByteArray,
        val summary: RustTrackSummary,
        val trackTilesBin: ByteArray,
        val tileHeaders: List<RasterizedTileHeader>,
        val trackId: String,
        val date: String,
        val title: String,
    )

    private data class PreparedBatchUpload(
        val record: CloudStoredRecord,
        val gpsl0Bytes: ByteArray,
        val trackTilesBin: ByteArray,
        val tileHeaders: List<RasterizedTileHeader>,
        val trackId: String,
        val trackMeta: CloudTrackMetadata,
        var trackRegions: List<List<Long>>? = null,
    )

    /**
     * Decodes one local record, builds the full cloud upload (GPSL0 v3, stats, fog delta,
     * best-effort region classification), POSTs `/api/tracks/upload`, updates caches/state
     * and marks the record uploaded. Throws on any fatal failure (matching iOS).
     */
    suspend fun ingestLocalTrack(
        record: CloudStoredRecord,
        trackStore: CloudTrackStore,
    ): CloudTrackMetadata {
        if (!auth.isSignedIn) throw CloudAuthError.NotSignedIn
        val epoch = currentCacheEpoch()
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        addIngesting(record.id, epoch)
        try {
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            // Step 1: Rust decode + GPSL0 v3 encode + summary + Z15/Z21 fog rasterization (off main thread).
            setStage("Rust 正在解析、压缩并光栅化轨迹…", epoch)
            val etlOutput: EtlOutput =
                withContext(Dispatchers.Default) {
                    val rawData = trackStore.readRawTrack(record)
                    val fileName = record.sourceName
                    val isGpsl0 = isGpsl0Bytes(rawData)
                    val points: List<GpsPoint> = etl.decodeTrack(rawData)
                    if (points.isEmpty()) throw CloudSyncError.EmptyTrack
                    val gpsl0Bytes = if (isGpsl0) rawData else etl.encodeGpsl0V3(points)
                    val summary = etl.computeSummary(points)
                    val trackTilesBin = etl.rasterizeTrackFogBin(points)
                    val tileHeaders = CloudTrackTiles.parseHeaders(trackTilesBin)
                    val inferred = inferTrackIdentity(fileName, points, nowMillis = clock())
                    EtlOutput(
                        gpsl0Bytes = gpsl0Bytes,
                        summary = summary,
                        trackTilesBin = trackTilesBin,
                        tileHeaders = tileHeaders,
                        trackId = inferred.id,
                        date = inferred.date,
                        title = inferred.title,
                    )
                }
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()

            // Steps 2-6 read-modify-write the shared fog/bootstrap/region state and are serialized
            // with refreshFromCloud so a concurrent refresh cannot overwrite the freshly merged fog.
            return cloudStateMutex.withLock {
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                // Step 2: fetch fresh latest global fog so we never overwrite another client's fog.
                setStage("正在拉取最新云端迷雾…", epoch)
                val token = auth.validAccessToken(forceRefresh = false)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                val baseUrl = token.baseUrl
                ensureMvtCacheServer(baseUrl, epoch)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                val freshFog = fetchFreshFogBytes(baseUrl)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                val alreadyExistsInCloud = _state.value.tracks.any { it.id == etlOutput.trackId }

                // Step 3: merge Z15/Z21 fog (increment visit_count only for new tracks).
                setStage("正在合并 Z15/Z21 全局迷雾…", epoch)
                val mergedFog: ByteArray =
                    withContext(Dispatchers.Default) {
                        etl.mergeFogPack(
                            baseFog = freshFog,
                            trackTilesBin = etlOutput.trackTilesBin,
                            incrementVisitCount = !alreadyExistsInCloud,
                        )
                    }
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()

                // Step 4: best-effort administrative region classification (MVT v2 + Rust PiP).
                var trackRegionsOut: List<List<Long>>? = null
                var visitedRegionsOut: List<CloudVisitedRegion>? = null
                if (etlOutput.tileHeaders.isNotEmpty()) {
                    setStage("正在匹配全球行政区划…", epoch)
                    val classified =
                        bestEffortClassifyRegions(
                            baseUrl = baseUrl,
                            trackStartTime = etlOutput.summary.startTime,
                            trackEndTime = etlOutput.summary.endTime,
                            trackTilesBin = etlOutput.trackTilesBin,
                            tileHeaders = etlOutput.tileHeaders,
                            existingVisited = _state.value.visitedRegions,
                            epoch = epoch,
                        )
                    if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                    if (classified != null) {
                        trackRegionsOut = classified.trackRegions
                        visitedRegionsOut = classified.visitedRegions
                    }
                }

                // Step 5: construct multipart/form-data and POST /api/tracks/upload.
                setStage("正在上传至云端…", epoch)
                val nowSec = clock() / 1000L
                val summary = etlOutput.summary
                val trackMeta =
                    CloudTrackMetadata(
                        id = etlOutput.trackId,
                        date = etlOutput.date,
                        title = etlOutput.title,
                        sourceFile = record.sourceName,
                        pointCount = summary.pointCount,
                        distanceM = summary.distanceM,
                        durationS = summary.durationS,
                        elevGainM = summary.elevGainM,
                        minEle = summary.minEle,
                        maxEle = summary.maxEle,
                        startTime = summary.startTime,
                        endTime = summary.endTime,
                        minLat = summary.minLat,
                        maxLat = summary.maxLat,
                        minLon = summary.minLon,
                        maxLon = summary.maxLon,
                        r2Key = "d1://track_blobs/${etlOutput.trackId}",
                        overviewCoords = summary.overviewCoords,
                        createdAt = nowSec,
                    )
                val metaBody =
                    UploadTrackMetaBody(
                        track = trackMeta,
                        tiles = etlOutput.tileHeaders.map { it.compactTuple() },
                        trackRegions = trackRegionsOut,
                        visitedRegions = visitedRegionsOut,
                    )
                val metaJson =
                    CloudJson
                        .encodeToString(UploadTrackMetaBody.serializer(), metaBody)
                        .toByteArray(Charsets.UTF_8)
                val boundary = CloudMultipart.newBoundary()
                val multipart =
                    CloudMultipart.buildUploadBody(
                        boundary = boundary,
                        gpsl0 = etlOutput.gpsl0Bytes,
                        gpsl0Filename = "${etlOutput.trackId}.gpsl0",
                        metaJson = metaJson,
                        fog = mergedFog.takeIf { it.size >= 16 },
                    )
                val uploadRequest =
                    Request
                        .Builder()
                        .url("$baseUrl/api/tracks/upload")
                        .header("Accept", "application/json")
                        .post(multipart.toRequestBody("multipart/form-data; boundary=$boundary".toMediaType()))
                        .build()
                val uploadRes = executeAuthorized(uploadRequest, timeouts.uploadMs)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                if (uploadRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(uploadRes.code, uploadRes.body.utf8Text().take(240))
                }
                val parsed =
                    try {
                        CloudJson.decodeFromString(UploadTrackResponse.serializer(), uploadRes.body.utf8Text())
                    } catch (e: Exception) {
                        throw CloudSyncError.InvalidResponse
                    }
                val finalTrack = parsed.track ?: trackMeta

                // Step 6: update local caches immediately so the map reflects the new track at once.
                currentCoroutineContext().ensureActive()
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                runCatching {
                    val file = File(tracksCacheDir, "${sanitizeTrackIdForPath(finalTrack.id)}.gpsl0")
                    writeBytesAtomically(file, etlOutput.gpsl0Bytes, epoch)
                }
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                saveFogCache(mergedFog, etag = null, epoch = epoch)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                upsertTrackLocally(finalTrack, visitedRegionsOut, epoch)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                trackStore.markUploaded(record.id, finalTrack.id)
                _state.update {
                    if (isCacheEpochCurrent(epoch)) it.copy(lastSyncedAtMillis = clock()) else it
                }
                finalTrack
            }
        } finally {
            removeIngesting(record.id, epoch)
        }
    }

    private suspend fun prepareBatchUpload(
        record: CloudStoredRecord,
        trackStore: CloudTrackStore,
        epoch: Long,
    ): PreparedBatchUpload {
        setStage("Rust 正在批量解析、压缩并光栅化轨迹…", epoch)
        val nowSec = clock() / 1000L
        return withContext(Dispatchers.Default) {
            val rawData = trackStore.readRawTrack(record)
            val fileName = record.sourceName
            val isGpsl0 = isGpsl0Bytes(rawData)
            val points: List<GpsPoint> = etl.decodeTrack(rawData)
            if (points.isEmpty()) throw CloudSyncError.EmptyTrack
            val gpsl0Bytes = if (isGpsl0) rawData else etl.encodeGpsl0V3(points)
            val summary = etl.computeSummary(points)
            val trackTilesBin = etl.rasterizeTrackFogBin(points)
            val tileHeaders = CloudTrackTiles.parseHeaders(trackTilesBin)
            val inferred = inferTrackIdentity(fileName, points, nowMillis = clock())
            val trackMeta =
                CloudTrackMetadata(
                    id = inferred.id,
                    date = inferred.date,
                    title = inferred.title,
                    sourceFile = fileName,
                    pointCount = summary.pointCount,
                    distanceM = summary.distanceM,
                    durationS = summary.durationS,
                    elevGainM = summary.elevGainM,
                    minEle = summary.minEle,
                    maxEle = summary.maxEle,
                    startTime = summary.startTime,
                    endTime = summary.endTime,
                    minLat = summary.minLat,
                    maxLat = summary.maxLat,
                    minLon = summary.minLon,
                    maxLon = summary.maxLon,
                    r2Key = "d1://track_blobs/${inferred.id}",
                    overviewCoords = summary.overviewCoords,
                    createdAt = nowSec,
                )
            PreparedBatchUpload(
                record = record,
                gpsl0Bytes = gpsl0Bytes,
                trackTilesBin = trackTilesBin,
                tileHeaders = tileHeaders,
                trackId = inferred.id,
                trackMeta = trackMeta,
            )
        }
    }

    private suspend fun uploadPreparedBatch(
        prepared: List<PreparedBatchUpload>,
        trackStore: CloudTrackStore,
        epoch: Long,
    ): List<CloudTrackMetadata> =
        cloudStateMutex.withLock {
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            setStage("正在拉取最新云端迷雾…", epoch)
            val token = auth.validAccessToken(forceRefresh = false)
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            val baseUrl = token.baseUrl
            ensureMvtCacheServer(baseUrl, epoch)
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            var mergedFog = fetchFreshFogBytes(baseUrl)
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()

            val knownIds = _state.value.tracks.mapTo(HashSet()) { it.id }
            setStage("正在合并 Z15/Z21 全局迷雾…", epoch)
            for (item in prepared) {
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                mergedFog =
                    withContext(Dispatchers.Default) {
                        etl.mergeFogPack(
                            baseFog = mergedFog,
                            trackTilesBin = item.trackTilesBin,
                            incrementVisitCount = knownIds.add(item.trackId),
                        )
                    }
            }

            var workingVisited = _state.value.visitedRegions
            var anyRegions = false
            for (item in prepared) {
                if (item.tileHeaders.isEmpty()) continue
                setStage("正在批量匹配全球行政区划…", epoch)
                val classified =
                    bestEffortClassifyRegions(
                        baseUrl = baseUrl,
                        trackStartTime = item.trackMeta.startTime,
                        trackEndTime = item.trackMeta.endTime,
                        trackTilesBin = item.trackTilesBin,
                        tileHeaders = item.tileHeaders,
                        existingVisited = workingVisited,
                        epoch = epoch,
                    )
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                if (classified != null) {
                    item.trackRegions = classified.trackRegions
                    workingVisited = classified.visitedRegions
                    anyRegions = true
                }
            }
            val visitedOut = workingVisited.takeIf { anyRegions }

            setStage("正在批量上传至云端…", epoch)
            val metaBody =
                UploadBatchMetaBody(
                    tracks =
                        prepared.map { item ->
                            UploadBatchTrackBody(
                                track = item.trackMeta,
                                tiles = item.tileHeaders.map { it.compactTuple() },
                                trackRegions = item.trackRegions,
                            )
                        },
                    visitedRegions = visitedOut,
                )
            val metaJson =
                CloudJson
                    .encodeToString(UploadBatchMetaBody.serializer(), metaBody)
                    .toByteArray(Charsets.UTF_8)
            val boundary = CloudMultipart.newBoundary()
            val multipart =
                CloudMultipart.buildBatchUploadBody(
                    boundary = boundary,
                    gpsl0Files =
                        prepared.map { item ->
                            "${item.trackId}.gpsl0" to item.gpsl0Bytes
                        },
                    metaJson = metaJson,
                    fog = mergedFog.takeIf { it.size >= 16 },
                )
            val uploadRequest =
                Request
                    .Builder()
                    .url("$baseUrl/api/tracks/batch-upload")
                    .header("Accept", "application/json")
                    .post(multipart.toRequestBody("multipart/form-data; boundary=$boundary".toMediaType()))
                    .build()
            val uploadRes = executeAuthorized(uploadRequest, timeouts.uploadMs)
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            if (uploadRes.code !in 200..299) {
                throw CloudSyncError.HttpError(uploadRes.code, uploadRes.body.utf8Text().take(240))
            }
            val parsed =
                try {
                    CloudJson.decodeFromString(UploadBatchResponse.serializer(), uploadRes.body.utf8Text())
                } catch (e: Exception) {
                    throw CloudSyncError.InvalidResponse
                }
            val finalTracks = parsed.tracks ?: throw CloudSyncError.InvalidResponse
            if (finalTracks.size != prepared.size) throw CloudSyncError.InvalidResponse

            currentCoroutineContext().ensureActive()
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            for (i in prepared.indices) {
                runCatching {
                    val file = File(tracksCacheDir, "${sanitizeTrackIdForPath(finalTracks[i].id)}.gpsl0")
                    writeBytesAtomically(file, prepared[i].gpsl0Bytes, epoch)
                }
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            }
            saveFogCache(mergedFog, etag = null, epoch = epoch)
            if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
            for (i in prepared.indices) {
                upsertTrackLocally(finalTracks[i], visitedOut, epoch)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                trackStore.markUploaded(prepared[i].record.id, finalTracks[i].id)
            }
            _state.update {
                if (isCacheEpochCurrent(epoch)) it.copy(lastSyncedAtMillis = clock()) else it
            }
            finalTracks
        }

    /**
     * Uploads every pending local record in batches through `POST /api/tracks/batch-upload`.
     * Per-record ETL failures do not stop the rest of the batch; a failed batch request fails all
     * tracks it carried. Returns the counts and last error message for the unchanged UI.
     */
    suspend fun ingestAllPending(trackStore: CloudTrackStore): IngestAllResult {
        val pending = trackStore.tracks.filter { !it.isUploaded }
        if (pending.isEmpty()) return IngestAllResult(0, 0, null)
        if (!auth.isSignedIn) {
            return IngestAllResult(0, pending.size, CloudAuthError.NotSignedIn.message)
        }
        var succeeded = 0
        var failed = 0
        var lastError: String? = null
        for (chunk in pending.chunked(BATCH_UPLOAD_LIMIT)) {
            val epoch = currentCacheEpoch()
            val prepared = ArrayList<PreparedBatchUpload>(chunk.size)
            val seenIds = HashSet<String>()
            for (record in chunk) addIngesting(record.id, epoch)
            try {
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                for (record in chunk) {
                    if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                    try {
                        val item = prepareBatchUpload(record, trackStore, epoch)
                        if (!seenIds.add(item.trackId)) {
                            throw IllegalStateException("同一批中存在重复轨迹 ID: ${item.trackId}")
                        }
                        prepared.add(item)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        failed += 1
                        lastError = e.message ?: e.toString()
                    }
                }
                if (prepared.isNotEmpty()) {
                    val uploaded = uploadPreparedBatch(prepared, trackStore, epoch)
                    succeeded += uploaded.size
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failed += prepared.size
                lastError = e.message ?: e.toString()
            } finally {
                for (record in chunk) removeIngesting(record.id, epoch)
            }
        }
        return IngestAllResult(succeeded, failed, lastError)
    }

    /**
     * Full cloud fog & visited-regions rebuild (matches Web `rebuildGlobalFogInBrowser`):
     * fetches `GET /api/tracks/all-gpsl0`, decodes & rasterizes every track into a fresh FGP1 fog
     * pack via Rust, PUTs `/api/fog`, classifies all Z15 tiles against Z10 region MVTs, runs Rust
     * `tv_rebuild_visited_regions_json`, PUTs `/api/regions/visited`, and refreshes local caches.
     */
    suspend fun rebuildGlobalFog(onProgress: ((String) -> Unit)? = null): FogStats {
        if (!auth.isSignedIn) throw CloudAuthError.NotSignedIn
        val epoch = currentCacheEpoch()
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()

        fun report(stage: String) {
            onProgress?.invoke(stage)
            _state.update { if (isCacheEpochCurrent(epoch)) it.copy(rebuildStage = stage, syncError = null) else it }
        }

        return try {
            cloudStateMutex.withLock {
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                report("拉取全量 GPSL0 轨迹真源…")
                val token = auth.validAccessToken(forceRefresh = false)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                val baseUrl = token.baseUrl
                ensureMvtCacheServer(baseUrl, epoch)

                val bundleReq =
                    Request
                        .Builder()
                        .url("$baseUrl/api/tracks/all-gpsl0")
                        .get()
                        .build()
                val bundleRes = executeAuthorized(bundleReq, timeouts.uploadMs)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                if (bundleRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(bundleRes.code, "拉取全量轨迹失败")
                }

                val entries =
                    withContext(Dispatchers.Default) {
                        parseAllGpsl0Bundle(bundleRes.body)
                    }
                val dateById = _state.value.tracks.associate { it.id to it.date }
                val utc8DateFmt = DateTimeFormatter.ofPattern("yyyy-MM-dd", Locale.US).withZone(ZoneOffset.ofHours(8))

                var fogBytes = ByteArray(0)
                val rebuildTracks = ArrayList<RebuildTrackPayload>(entries.size)
                val allTileKeys = LinkedHashSet<Long>()
                val total = entries.size

                for ((index, entry) in entries.withIndex()) {
                    currentCoroutineContext().ensureActive()
                    if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                    if (index == 0 || (index + 1) % 10 == 0 || index + 1 == total) {
                        report("正在重算迷雾 (${index + 1}/$total)…")
                    }
                    runCatching {
                        val safeId = sanitizeTrackIdForPath(entry.trackId)
                        writeBytesAtomically(File(tracksCacheDir, "$safeId.gpsl0"), entry.gpsl0Bytes, epoch)
                    }
                    val (nextFog, headers, inferredDate) =
                        withContext(Dispatchers.Default) {
                            val pts = etl.decodeTrack(entry.gpsl0Bytes)
                            val tilesBin = etl.rasterizeTrackFogBin(pts)
                            val tileHeaders = CloudTrackTiles.parseHeaders(tilesBin)
                            val merged = etl.mergeFogPack(fogBytes, tilesBin, incrementVisitCount = true)
                            val firstTs = pts.firstOrNull()?.timestamp ?: 0L
                            val date =
                                dateById[entry.trackId]
                                    ?: if (firstTs > 0L) utc8DateFmt.format(Instant.ofEpochSecond(firstTs)) else ""
                            Triple(merged, tileHeaders, date)
                        }
                    fogBytes = nextFog
                    rebuildTracks.add(RebuildTrackPayload(entry.trackId, inferredDate, headers))
                    for (h in headers) allTileKeys.add(h.tileKey)
                }

                if (fogBytes.size < 16) {
                    fogBytes =
                        byteArrayOf(
                            0x46,
                            0x47,
                            0x50,
                            0x31,
                            1,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                        )
                }

                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                report("正在写回全局迷雾 global-fog.bin…")
                val putFogReq =
                    Request
                        .Builder()
                        .url("$baseUrl/api/fog")
                        .put(fogBytes.toRequestBody("application/octet-stream".toMediaType()))
                        .build()
                val putFogRes = executeAuthorized(putFogReq, timeouts.uploadMs)
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                if (putFogRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(putFogRes.code, "写回全局迷雾失败")
                }
                saveFogCache(fogBytes, etag = null, epoch = epoch)

                var nextRegions = _state.value.visitedRegions
                if (allTileKeys.isNotEmpty()) {
                    runCatching {
                        val metaData = fetchRegionsMetaData(baseUrl, epoch)
                        if (metaData != null && metaData.size > 64 && isCacheEpochCurrent(epoch)) {
                            report("正在读取全球区县空间索引…")
                            val z10Groups = LinkedHashMap<Pair<Int, Int>, MutableList<Long>>()
                            for (key in allTileKeys) {
                                val tx = ((key ushr 16) and 0xFFFFL).toInt()
                                val ty = (key and 0xFFFFL).toInt()
                                z10Groups.getOrPut((tx shr 5) to (ty shr 5)) { mutableListOf() }.add(key)
                            }
                            val sem = Semaphore(6)
                            val tileKeyToRid = LinkedHashMap<Long, Long>()
                            val pairsList =
                                coroutineScope {
                                    z10Groups.entries
                                        .map { (parent, keys) ->
                                            async {
                                                sem.withPermit {
                                                    val mvt = fetchRegionMvtTile(10, parent.first, parent.second)
                                                    if (mvt.isEmpty()) {
                                                        emptyList()
                                                    } else {
                                                        withContext(Dispatchers.Default) {
                                                            etl.classifyMvtTile(mvt, keys.toLongArray())
                                                        }
                                                    }
                                                }
                                            }
                                        }.awaitAll()
                                }
                            for (pairs in pairsList) {
                                for ((k, rid) in pairs) tileKeyToRid[k] = rid
                            }
                            if (tileKeyToRid.isNotEmpty() && isCacheEpochCurrent(epoch)) {
                                report("正在聚合省/市/区县层级热力…")
                                val rebuiltJson =
                                    withContext(Dispatchers.Default) {
                                        val reqJson = buildRebuildVisitedRegionsRequest(rebuildTracks, tileKeyToRid, metaData)
                                        etl.rebuildVisitedRegionsRaw(reqJson, fogBytes)
                                    }
                                val putRegionsReq =
                                    Request
                                        .Builder()
                                        .url("$baseUrl/api/regions/visited")
                                        .header("Content-Type", "application/json")
                                        .put(rebuiltJson.toRequestBody("application/json".toMediaType()))
                                        .build()
                                val putRegionsRes = executeAuthorized(putRegionsReq, timeouts.uploadMs)
                                if (putRegionsRes.code in 200..299 && isCacheEpochCurrent(epoch)) {
                                    val root = CloudJson.parseToJsonElement(rebuiltJson.utf8Text()).jsonObject
                                    val visitedEl = root["visitedRegions"]
                                    if (visitedEl != null) {
                                        nextRegions =
                                            CloudJson.decodeFromJsonElement(
                                                ListSerializer(CloudVisitedRegion.serializer()),
                                                visitedEl,
                                            )
                                        rebuildRegionHandle(nextRegions, epoch)
                                    }
                                }
                            }
                        }
                    }
                }

                val statsNow = fogStats
                val current = _state.value
                val nextTracks = current.tracks
                val dates = nextTracks.map { it.date }.sorted()
                val nextStats =
                    CloudBootstrapStats(
                        trackCount = nextTracks.size,
                        totalPoints = nextTracks.sumOf { it.pointCount.toLong() },
                        totalDistanceM = Math.round(nextTracks.sumOf { it.distanceM }).toDouble(),
                        totalDurationS = nextTracks.sumOf { it.durationS },
                        totalElevGainM = Math.round(nextTracks.sumOf { it.elevGainM }).toDouble(),
                        firstDate = dates.firstOrNull(),
                        lastDate = dates.lastOrNull(),
                        visitedTilesZ15 = statsNow.tileCount.toInt(),
                        exploredCellsZ21 = statsNow.totalCells.toInt(),
                        exploredAreaKm2 = statsNow.exploredAreaKm2,
                    )
                if (isCacheEpochCurrent(epoch)) {
                    _state.update {
                        if (isCacheEpochCurrent(epoch)) {
                            it.copy(visitedRegions = nextRegions, stats = nextStats, lastSyncedAtMillis = clock())
                        } else {
                            it
                        }
                    }
                    saveBootstrapCache(CloudBootstrapResponse(nextStats, nextTracks, nextRegions), epoch)
                }
                statsNow
            }
        } finally {
            _state.update { if (isCacheEpochCurrent(epoch)) it.copy(rebuildStage = null) else it }
        }
    }

    private fun addIngesting(
        recordId: String,
        epoch: Long,
    ) {
        if (!isCacheEpochCurrent(epoch)) return
        synchronized(ingestLock) {
            if (!isCacheEpochCurrent(epoch)) return
            _state.update {
                if (isCacheEpochCurrent(epoch)) {
                    it.copy(ingestingRecordIds = it.ingestingRecordIds + recordId, syncError = null)
                } else {
                    it
                }
            }
        }
    }

    private fun removeIngesting(
        recordId: String,
        epoch: Long,
    ) {
        if (!isCacheEpochCurrent(epoch)) return
        synchronized(ingestLock) {
            if (!isCacheEpochCurrent(epoch)) return
            _state.update { state ->
                if (!isCacheEpochCurrent(epoch)) return@update state
                val next = state.ingestingRecordIds - recordId
                state.copy(
                    ingestingRecordIds = next,
                    activeIngestStage = if (next.isEmpty()) null else state.activeIngestStage,
                )
            }
        }
    }

    private fun setStage(
        stage: String,
        epoch: Long,
    ) {
        _state.update { if (isCacheEpochCurrent(epoch)) it.copy(activeIngestStage = stage) else it }
    }

    private fun upsertTrackLocally(
        track: CloudTrackMetadata,
        updatedRegions: List<CloudVisitedRegion>?,
        epoch: Long,
    ): Boolean {
        if (!isCacheEpochCurrent(epoch)) return false
        val current = _state.value
        val nextTracks =
            (current.tracks.filter { it.id != track.id } + track).sortedWith(
                compareByDescending<CloudTrackMetadata> { it.date }.thenByDescending { it.startTime },
            )
        var nextRegions = current.visitedRegions
        if (!updatedRegions.isNullOrEmpty()) {
            val regMap = LinkedHashMap<Int, CloudVisitedRegion>()
            current.visitedRegions.forEach { regMap[it.rid] = it }
            updatedRegions.forEach { regMap[it.rid] = it }
            nextRegions =
                regMap.values.sortedWith(
                    compareBy<CloudVisitedRegion> { it.level }
                        .thenByDescending { it.heat }
                        .thenByDescending { it.exploredAreaKm2 },
                )
        }
        val fogStats = fogStats
        val dates = nextTracks.map { it.date }.sorted()
        val nextStats =
            CloudBootstrapStats(
                trackCount = nextTracks.size,
                totalPoints = nextTracks.sumOf { it.pointCount.toLong() },
                totalDistanceM = Math.round(nextTracks.sumOf { it.distanceM }).toDouble(),
                totalDurationS = nextTracks.sumOf { it.durationS },
                totalElevGainM = Math.round(nextTracks.sumOf { it.elevGainM }).toDouble(),
                firstDate = dates.firstOrNull(),
                lastDate = dates.lastOrNull(),
                visitedTilesZ15 = fogStats.tileCount.toInt(),
                exploredCellsZ21 = fogStats.totalCells.toInt(),
                exploredAreaKm2 = fogStats.exploredAreaKm2,
            )
        if (!isCacheEpochCurrent(epoch)) return false
        _state.update {
            if (isCacheEpochCurrent(epoch)) {
                it.copy(tracks = nextTracks, visitedRegions = nextRegions, stats = nextStats)
            } else {
                it
            }
        }
        if (!isCacheEpochCurrent(epoch)) return false
        if (!updatedRegions.isNullOrEmpty()) {
            rebuildRegionHandle(nextRegions, epoch)
        }
        if (!isCacheEpochCurrent(epoch)) return false
        saveBootstrapCache(CloudBootstrapResponse(nextStats, nextTracks, nextRegions), epoch)
        return isCacheEpochCurrent(epoch)
    }

    // -----------------------------------------------------------------------
    // On-demand track points & spatial query (CloudSyncStore.swift:421-467)
    // -----------------------------------------------------------------------

    /** Returns full points for a cloud track: local `CloudCache/tracks/<id>.gpsl0` first, else download + cache. */
    suspend fun loadCloudTrackPoints(trackId: String): List<GpsPoint> {
        val epoch = currentCacheEpoch()
        val safeId = sanitizeTrackIdForPath(trackId)
        val localFile = File(tracksCacheDir, "$safeId.gpsl0")
        if (localFile.exists() && localFile.length() > 0L) {
            val cached = runCatching { localFile.readBytes() }.getOrNull()
            if (cached != null && cached.isNotEmpty()) {
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                val decoded = withContext(Dispatchers.Default) { etl.decodeTrack(cached) }
                if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
                return decoded
            }
        }
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        val token = auth.validAccessToken(forceRefresh = false)
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        val request =
            Request
                .Builder()
                .url("${token.baseUrl}/api/tracks/$safeId/gpsl0")
                .get()
                .build()
        val res = executeAuthorized(request, timeouts.trackPointsMs)
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "下载轨迹详情失败")
        }
        runCatching { writeBytesAtomically(localFile, res.body, epoch) }
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        val decoded = withContext(Dispatchers.Default) { etl.decodeTrack(res.body) }
        if (!isCacheEpochCurrent(epoch)) throw CacheInvalidatedException()
        return decoded
    }

    /** `POST /api/query-spatial` with the Z15 keys surrounding a WGS-84 coordinate. */
    suspend fun querySpatial(
        wgsLat: Double,
        wgsLon: Double,
        radiusTiles: Int = 1,
    ): List<SpatialQueryMatch> = querySpatialByTileKeys(CloudTileMath.z15TileKeysAround(wgsLat, wgsLon, radiusTiles).toList())

    /**
     * Point-radius spatial query with exact client-side point-to-segment verification
     * (matches Web `verifyPointSpatialMatches`).
     */
    suspend fun querySpatialVerified(
        wgsLat: Double,
        wgsLon: Double,
        radiusMeters: Double = 200.0,
    ): List<SpatialQueryMatch> {
        val keys = CoordTransform.z15TileKeysForPointRadius(wgsLat, wgsLon, radiusMeters)
        val candidates = querySpatialByTileKeys(keys)
        if (candidates.isEmpty()) return emptyList()
        val sem = Semaphore(6)
        val verified =
            coroutineScope {
                candidates
                    .map { cand ->
                        async {
                            sem.withPermit {
                                try {
                                    val pts = loadCloudTrackPoints(cand.trackId)
                                    withContext(Dispatchers.Default) {
                                        verifyPointSpatialMatch(wgsLat, wgsLon, radiusMeters, cand, pts)
                                    }
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (_: Exception) {
                                    cand
                                }
                            }
                        }
                    }.awaitAll()
            }
        return verified.filterNotNull().sortedByDescending { it.closestTs ?: it.firstTs }
    }

    /**
     * Bounding-box spatial query with exact client-side point-in-bbox verification
     * (matches Web `verifyBboxSpatialMatches`).
     */
    suspend fun querySpatialBboxVerified(
        minLat: Double,
        minLon: Double,
        maxLat: Double,
        maxLon: Double,
    ): List<SpatialQueryMatch> {
        val keys = CoordTransform.z15TileKeysForBbox(minLat, minLon, maxLat, maxLon)
        val candidates = querySpatialByTileKeys(keys)
        if (candidates.isEmpty()) return emptyList()
        val sem = Semaphore(6)
        val verified =
            coroutineScope {
                candidates
                    .map { cand ->
                        async {
                            sem.withPermit {
                                try {
                                    val pts = loadCloudTrackPoints(cand.trackId)
                                    withContext(Dispatchers.Default) {
                                        verifyBboxSpatialMatch(minLat, minLon, maxLat, maxLon, cand, pts)
                                    }
                                } catch (e: CancellationException) {
                                    throw e
                                } catch (_: Exception) {
                                    cand
                                }
                            }
                        }
                    }.awaitAll()
            }
        return verified.filterNotNull().sortedByDescending { it.firstTs }
    }

    private suspend fun querySpatialByTileKeys(keys: List<Long>): List<SpatialQueryMatch> {
        if (keys.isEmpty()) return emptyList()
        val token = auth.validAccessToken(forceRefresh = false)
        val body =
            CloudJson
                .encodeToString(SpatialQueryRequest.serializer(), SpatialQueryRequest(keys))
                .toByteArray(Charsets.UTF_8)
        val request =
            Request
                .Builder()
                .url("${token.baseUrl}/api/query-spatial")
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .post(body.toRequestBody("application/json".toMediaType()))
                .build()
        val res = executeAuthorized(request, timeouts.spatialMs)
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "空间查询失败")
        }
        val parsed =
            try {
                CloudJson.decodeFromString(SpatialQueryResponse.serializer(), res.body.utf8Text())
            } catch (e: Exception) {
                throw CloudSyncError.InvalidResponse
            }
        return parsed.matches
    }

    // -----------------------------------------------------------------------
    // Private helpers (CloudSyncStore.swift:471-675)
    // -----------------------------------------------------------------------

    private data class HttpResult(
        val code: Int,
        val etag: String?,
        val body: ByteArray,
    )

    private suspend fun executeAuthorized(
        request: Request,
        timeoutMs: Long,
    ): HttpResult =
        withContext(Dispatchers.IO) {
            try {
                withTimeout(timeoutMs) {
                    auth.authorizedData(request).use { resp ->
                        HttpResult(
                            code = resp.code,
                            etag = resp.header("ETag"),
                            body = resp.body?.bytes() ?: ByteArray(0),
                        )
                    }
                }
            } catch (e: TimeoutCancellationException) {
                // Only this request's own timeout is converted to a normal failure; an outer
                // cancellation (job cancelled by caller) leaves the context inactive and propagates.
                if (!currentCoroutineContext().isActive) throw e
                throw IOException("请求超时")
            }
        }

    private suspend fun fetchFreshFogBytes(baseUrl: String): ByteArray {
        val request =
            Request
                .Builder()
                .url("$baseUrl/api/fog")
                .get()
                .build()
        val res = executeAuthorized(request, timeouts.ingestFogMs)
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "拉取最新迷雾失败")
        }
        return res.body
    }

    private suspend fun fetchRegionsMetaData(
        baseUrl: String,
        epoch: Long = currentCacheEpoch(),
    ): ByteArray? {
        if (!isCacheEpochCurrent(epoch)) return null
        if (regionsMetaFile.exists()) {
            val cached = runCatching { regionsMetaFile.readBytes() }.getOrNull()
            if (cached != null && cached.size > 64 && isCacheEpochCurrent(epoch)) return cached
        }
        if (!isCacheEpochCurrent(epoch)) return null
        val request =
            Request
                .Builder()
                .url("$baseUrl/api/regions/meta")
                .get()
                .build()
        val res =
            try {
                executeAuthorized(request, timeouts.regionsMetaMs)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                return null
            }
        if (!isCacheEpochCurrent(epoch)) return null
        if (res.code !in 200..299 || res.body.size <= 64) return null
        runCatching { writeBytesAtomically(regionsMetaFile, res.body, epoch) }
        return if (isCacheEpochCurrent(epoch)) res.body else null
    }

    private suspend fun fetchMvtVersion(
        baseUrl: String,
        epoch: Long = currentCacheEpoch(),
    ): String {
        cachedMvtVersion?.let { return it }
        return try {
            val request =
                Request
                    .Builder()
                    .url("$baseUrl/api/regions/tiles/version")
                    .get()
                    .build()
            val res = executeAuthorized(request, timeouts.mvtVersionMs)
            if (!isCacheEpochCurrent(epoch)) return persistedMvtVersion ?: "v1"
            if (res.code in 200..299) {
                val parsed =
                    runCatching {
                        CloudJson.decodeFromString(RegionTileVersionResponse.serializer(), res.body.utf8Text())
                    }.getOrNull()
                val version = parsed?.version
                if (!version.isNullOrEmpty()) {
                    persistMvtVersionLocked(version, baseUrl, epoch)
                    version
                } else {
                    persistedMvtVersion ?: "v1"
                }
            } else {
                persistedMvtVersion ?: "v1"
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            persistedMvtVersion ?: "v1"
        }
    }

    /**
     * Synchronous memory-cache lookup for administrative MVT tiles (safe for render threads).
     * Returns `null` on a miss and an empty array for out-of-range or known-empty tiles.
     */
    fun cachedRegionMvtTileSync(
        z: Int,
        x: Int,
        y: Int,
    ): ByteArray? {
        val clampedZ = z.coerceIn(0, 10)
        val maxIdx = (1 shl clampedZ) - 1
        if (x < 0 || x > maxIdx || y < 0 || y > maxIdx) return ByteArray(0)
        val key = "${clampedZ}_${x}_$y"
        return synchronized(mvtMemLock) { mvtMemCache[key] }
    }

    /**
     * Fetches an administrative region MVT tile (`z` clamped to 0..10) with memory cache,
     * disk cache, in-flight de-duplication and network fallback. Empty `ByteArray` means
     * ocean/empty tile or offline without cache.
     */
    suspend fun fetchRegionMvtTile(
        z: Int,
        x: Int,
        y: Int,
    ): ByteArray {
        val epoch = currentCacheEpoch()
        val clampedZ = z.coerceIn(0, 10)
        val maxIdx = (1 shl clampedZ) - 1
        if (x < 0 || x > maxIdx || y < 0 || y > maxIdx) return ByteArray(0)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        ensureMvtCacheServer(auth.credentials?.url, epoch)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        val key = "${clampedZ}_${x}_$y"
        val memHit =
            synchronized(mvtMemLock) {
                if (isCacheEpochCurrent(epoch)) mvtMemCache[key] else null
            }
        if (memHit != null) return if (isCacheEpochCurrent(epoch)) memHit else ByteArray(0)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)

        var toAwait: Deferred<ByteArray>? = null
        var mine: Deferred<ByteArray>? = null
        var stale = false
        synchronized(inFlightLock) {
            if (!isCacheEpochCurrent(epoch)) {
                stale = true
            } else {
                val existing = inFlightMvtTasks[key]
                if (existing != null) {
                    toAwait = existing
                } else {
                    val created = mvtScope.async { loadRegionMvtTile(clampedZ, x, y, key, epoch) }
                    inFlightMvtTasks[key] = created
                    mine = created
                }
            }
        }
        if (stale) return ByteArray(0)
        val target = toAwait ?: mine ?: return ByteArray(0)
        val result =
            try {
                target.await()
            } catch (e: CancellationException) {
                if (!currentCoroutineContext().isActive) throw e
                ByteArray(0)
            } finally {
                val created = mine
                if (created != null) {
                    synchronized(inFlightLock) {
                        if (inFlightMvtTasks[key] === created) inFlightMvtTasks.remove(key)
                    }
                }
            }
        return if (isCacheEpochCurrent(epoch)) result else ByteArray(0)
    }

    private suspend fun loadRegionMvtTile(
        clampedZ: Int,
        x: Int,
        y: Int,
        key: String,
        epoch: Long,
    ): ByteArray {
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        ensureMvtCacheServer(auth.credentials?.url, epoch)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        val knownVersion = cachedMvtVersion != null || persistedMvtVersion != null
        val verPrefix = sanitizeMvtVersion(cachedMvtVersion ?: persistedMvtVersion ?: "v1")
        val cached = readMvtDiskTile(clampedZ, x, y, verPrefix, allowVersionFallback = !knownVersion)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        if (cached != null) {
            synchronized(mvtMemLock) {
                if (isCacheEpochCurrent(epoch)) mvtMemCache[key] = cached
            }
            return if (isCacheEpochCurrent(epoch)) cached else ByteArray(0)
        }
        if (!auth.isSignedIn) return ByteArray(0)
        val token =
            try {
                auth.validAccessToken(forceRefresh = false)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                return ByteArray(0)
            }
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        val version = fetchMvtVersion(token.baseUrl, epoch)
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        val safeVer = sanitizeMvtVersion(version)
        val verDiskFile = File(mvtCacheDir, "${safeVer}_${clampedZ}_${x}_$y.mvt")
        val cached2 = runCatching { if (verDiskFile.exists()) verDiskFile.readBytes() else null }.getOrNull()
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        if (cached2 != null) {
            synchronized(mvtMemLock) {
                if (isCacheEpochCurrent(epoch)) mvtMemCache[key] = cached2
            }
            return if (isCacheEpochCurrent(epoch)) cached2 else ByteArray(0)
        }
        val request =
            try {
                Request
                    .Builder()
                    .url("${token.baseUrl}/api/regions/tiles/$clampedZ/$x/$y.mvt")
                    .get()
                    .build()
            } catch (_: Exception) {
                return ByteArray(0)
            }
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        val res =
            try {
                executeAuthorized(request, timeouts.regionTileMs)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                return ByteArray(0)
            }
        if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
        currentCoroutineContext().ensureActive()
        if (res.code == 204 || res.code == 404) {
            runCatching { writeBytesAtomically(verDiskFile, ByteArray(0), epoch) }
            synchronized(mvtMemLock) {
                if (isCacheEpochCurrent(epoch)) mvtMemCache[key] = ByteArray(0)
            }
            return ByteArray(0)
        }
        if (res.code in 200..299 && res.body.isNotEmpty()) {
            runCatching { writeBytesAtomically(verDiskFile, res.body, epoch) }
            if (!isCacheEpochCurrent(epoch)) return ByteArray(0)
            synchronized(mvtMemLock) {
                if (isCacheEpochCurrent(epoch)) mvtMemCache[key] = res.body
            }
            return if (isCacheEpochCurrent(epoch)) res.body else ByteArray(0)
        }
        return ByteArray(0)
    }

    private suspend fun bestEffortClassifyRegions(
        baseUrl: String,
        trackStartTime: Long,
        trackEndTime: Long,
        trackTilesBin: ByteArray,
        tileHeaders: List<RasterizedTileHeader>,
        existingVisited: List<CloudVisitedRegion>,
        epoch: Long = currentCacheEpoch(),
    ): TrackRegionClassificationResult? {
        if (!isCacheEpochCurrent(epoch)) return null
        val metaData = fetchRegionsMetaData(baseUrl, epoch) ?: return null
        if (!isCacheEpochCurrent(epoch)) return null
        // Warm the MVT archive version in memory before fetching Z10 parent tiles.
        fetchMvtVersion(baseUrl, epoch)
        if (!isCacheEpochCurrent(epoch)) return null

        // Group Z15 tile keys by parent Z10 tile: x10 = tx15 >> 5, y10 = ty15 >> 5.
        val byZ10 = LinkedHashMap<Long, MutableList<Long>>()
        for (header in tileHeaders) {
            val x10 = header.tx ushr 5
            val y10 = header.ty ushr 5
            val z10Key = (x10.toLong() shl 16) or y10.toLong()
            byZ10.getOrPut(z10Key) { ArrayList() }.add(header.tileKey)
        }

        val tileKeyToRid = LinkedHashMap<Long, Long>()
        for ((z10Key, z15Keys) in byZ10) {
            if (!isCacheEpochCurrent(epoch)) return null
            val x10 = ((z10Key ushr 16) and 0xFFFFL).toInt()
            val y10 = (z10Key and 0xFFFFL).toInt()
            val mvtData = fetchRegionMvtTile(10, x10, y10)
            if (!isCacheEpochCurrent(epoch)) return null
            if (mvtData.isEmpty()) continue
            val pairs =
                try {
                    etl.classifyMvtTile(mvtData, z15Keys.toLongArray())
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    emptyList()
                }
            for ((tileKey, rid) in pairs) {
                tileKeyToRid[tileKey] = rid
            }
        }
        if (tileKeyToRid.isEmpty()) return null
        val requestJson =
            buildClassifyTrackRegionsRequest(
                trackStartTime = trackStartTime,
                trackEndTime = trackEndTime,
                tileKeyToRid = tileKeyToRid,
                metaFileData = metaData,
                existingVisited = existingVisited,
            )
        return try {
            val result =
                withContext(Dispatchers.Default) {
                    etl.classifyTrackRegions(requestJson, trackTilesBin)
                }
            if (isCacheEpochCurrent(epoch)) result else null
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }

    private fun writeBytesAtomically(
        file: File,
        bytes: ByteArray,
        epoch: Long? = null,
    ): Boolean {
        if (epoch != null && !isCacheEpochCurrent(epoch)) return false
        val parent = file.absoluteFile.parentFile ?: throw IOException("缓存文件缺少父目录: ${file.path}")
        if (!parent.isDirectory && !parent.mkdirs() && !parent.isDirectory) {
            throw IOException("无法创建缓存目录: ${parent.path}")
        }
        val tmp = File(parent, ".${file.name}.${System.nanoTime()}.${UUID.randomUUID()}.tmp")
        try {
            FileOutputStream(tmp).use { out ->
                out.write(bytes)
                out.flush()
                runCatching { out.fd.sync() }
            }
            if (epoch != null && !isCacheEpochCurrent(epoch)) return false
            try {
                Files.move(
                    tmp.toPath(),
                    file.toPath(),
                    StandardCopyOption.REPLACE_EXISTING,
                    StandardCopyOption.ATOMIC_MOVE,
                )
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
            return true
        } finally {
            if (tmp.exists()) runCatching { tmp.delete() }
        }
    }

    private companion object {
        const val CACHE_DIR_NAME = "CloudCache"
        const val BATCH_UPLOAD_LIMIT = 100
        const val MVT_MEMORY_CACHE_LIMIT = 256
        const val MVT_VERSION_FILE = "version.txt"
        const val MVT_SERVER_FILE = "server.txt"
    }
}
