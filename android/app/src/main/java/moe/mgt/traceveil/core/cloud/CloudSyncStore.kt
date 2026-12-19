package moe.mgt.traceveil.core.cloud

import android.content.Context
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import moe.mgt.traceveil.core.etl.RustCloudEtlAdapter
import moe.mgt.traceveil.core.native.FogRendererHandle
import moe.mgt.traceveil.core.native.RegionRendererHandle
import moe.mgt.traceveil.core.track.GpsPoint

/** Observable state of the cloud sync store (mirrors `@Published` properties of CloudSyncStore.swift:61-73). */
data class CloudSyncState(
    val stats: CloudBootstrapStats? = null,
    val tracks: List<CloudTrackMetadata> = emptyList(),
    val visitedRegions: List<CloudVisitedRegion> = emptyList(),
    val isRefreshing: Boolean = false,
    /** Epoch milliseconds; mirrors iOS `lastSyncedAt: Date?`. */
    val lastSyncedAtMillis: Long? = null,
    val activeIngestStage: String? = null,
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
 *   multipart `POST /api/tracks/upload` -> local cache/state update -> mark uploaded)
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
    private val ingestLock = Any()
    private val mvtScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mvtMemLock = Any()
    private val mvtMemCache = object : LinkedHashMap<String, ByteArray>(16, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ByteArray>?): Boolean =
            size > MVT_MEMORY_CACHE_LIMIT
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
            val decoded = runCatching {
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
                activeIngestStage = null,
                ingestingRecordIds = emptySet(),
                fogRevision = it.fogRevision + 1L,
            )
        }
        rebuildRegionHandle(emptyList())
    }

    private fun saveBootstrapCache(bootstrap: CloudBootstrapResponse) {
        runCatching {
            val data = CloudJson.encodeToString(CloudBootstrapResponse.serializer(), bootstrap)
                .toByteArray(Charsets.UTF_8)
            writeBytesAtomically(bootstrapFile, data)
        }
    }

    private fun saveFogCache(data: ByteArray, etag: String?) {
        fogBytes = data
        runCatching {
            writeBytesAtomically(fogFile, data)
            if (!etag.isNullOrEmpty()) {
                fogEtag = etag
                writeBytesAtomically(fogEtagFile, etag.toByteArray(Charsets.UTF_8))
            } else {
                fogEtag = null
                fogEtagFile.delete()
            }
        }
        replaceFogHandle(data)
        _state.update { it.copy(fogRevision = it.fogRevision + 1L) }
    }

    private fun replaceFogHandle(data: ByteArray) {
        val old = fogHandle
        fogHandle = null
        runCatching { old?.close() }
        fogHandle = fogHandleFactory?.let { factory -> runCatching { factory(data) }.getOrNull() }
    }

    private fun rebuildRegionHandle(regions: List<CloudVisitedRegion>) {
        val old = regionHandle
        regionHandle = null
        runCatching { old?.close() }
        regionHandle = regionHandleFactory?.let { factory -> runCatching { factory(regions) }.getOrNull() }
        _state.update { it.copy(regionRevision = it.regionRevision + 1L) }
    }

    // -----------------------------------------------------------------------
    // MVT version persistence (offline cold-start support)
    // -----------------------------------------------------------------------

    private fun loadPersistedMvtState() {
        val root = mvtCacheDirRaw
        val version = runCatching {
            File(root, MVT_VERSION_FILE).takeIf { it.isFile }?.readText(Charsets.UTF_8)?.trim()
        }.getOrNull()?.takeIf { it.isNotEmpty() }?.let { sanitizeMvtVersion(it) }
        val server = runCatching {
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

    private fun ensureMvtCacheServer(baseUrl: String?) {
        val expected = baseUrl?.trim()?.trimEnd('/')?.takeIf { it.isNotEmpty() } ?: return
        synchronized(mvtStateLock) {
            val stored = persistedMvtServerUrl
            if (stored != null && stored != expected) {
                clearMvtCacheLocked()
            }
        }
    }

    /** Records the server-confirmed MVT version together with the server that produced it. */
    private fun persistMvtVersionLocked(version: String, baseUrl: String) {
        val safeVer = sanitizeMvtVersion(version)
        val normalizedServer = baseUrl.trim().trimEnd('/')
        synchronized(mvtStateLock) {
            val storedServer = persistedMvtServerUrl
            if (storedServer != null && storedServer != normalizedServer) {
                clearMvtCacheLocked()
            }
            cachedMvtVersion = version
            persistedMvtVersion = safeVer
            persistedMvtServerUrl = normalizedServer
            runCatching {
                val root = mvtCacheDir
                writeBytesAtomically(
                    File(root, MVT_VERSION_FILE),
                    safeVer.toByteArray(Charsets.UTF_8),
                )
                writeBytesAtomically(
                    File(root, MVT_SERVER_FILE),
                    normalizedServer.toByteArray(Charsets.UTF_8),
                )
            }
        }
    }

    /**
     * Reads a cached MVT tile for [z]/[x]/[y], preferring [prefix] and falling back to any
     * version-prefixed file for the same tile (covers a missing/older `version.txt`).
     */
    private fun readMvtDiskTile(clampedZ: Int, x: Int, y: Int, prefix: String): ByteArray? {
        val root = mvtCacheDirRaw
        val suffix = "_${clampedZ}_${x}_${y}.mvt"
        val preferred = File(root, "${sanitizeMvtVersion(prefix)}$suffix")
        val preferredBytes = runCatching {
            if (preferred.isFile) preferred.readBytes() else null
        }.getOrNull()
        if (preferredBytes != null) return preferredBytes
        return runCatching {
            root.listFiles { f -> f.isFile && f.name.endsWith(suffix) }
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
        _state.update { it.copy(isRefreshing = true, syncError = null) }
        try {
            cloudStateMutex.withLock {
                val token = auth.validAccessToken(forceRefresh = false)
                val baseUrl = token.baseUrl
                ensureMvtCacheServer(baseUrl)

                // 1. /api/bootstrap
                val bootRequest = Request.Builder()
                    .url("$baseUrl/api/bootstrap")
                    .header("Accept", "application/json")
                    .get()
                    .build()
                val bootRes = executeAuthorized(bootRequest, timeouts.bootstrapMs)
                if (bootRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(bootRes.code, bootRes.body.utf8Text().take(200))
                }
                val decoded = try {
                    CloudJson.decodeFromString(CloudBootstrapResponse.serializer(), bootRes.body.utf8Text())
                } catch (e: Exception) {
                    throw CloudSyncError.InvalidResponse
                }
                _state.update {
                    it.copy(stats = decoded.stats, tracks = decoded.tracks, visitedRegions = decoded.regions)
                }
                rebuildRegionHandle(decoded.regions)
                saveBootstrapCache(decoded)
                trackStore?.reconcileWithCloudTracks(decoded.tracks)

                // 2. /api/fog (ETag aware)
                val fogRequestBuilder = Request.Builder().url("$baseUrl/api/fog").get()
                val etag = fogEtag
                if (!etag.isNullOrEmpty() && fogBytes.isNotEmpty()) {
                    fogRequestBuilder.header("If-None-Match", etag)
                }
                val fogRes = executeAuthorized(fogRequestBuilder.build(), timeouts.refreshFogMs)
                when {
                    fogRes.code == 304 -> Unit
                    fogRes.code in 200..299 -> saveFogCache(fogRes.body, fogRes.etag)
                    else -> throw CloudSyncError.HttpError(fogRes.code, "获取迷雾数据失败")
                }
                _state.update { it.copy(lastSyncedAtMillis = clock()) }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            _state.update { it.copy(syncError = e.message ?: e.toString()) }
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

    /**
     * Decodes one local record, builds the full cloud upload (GPSL0 v3, stats, fog delta,
     * best-effort region classification), POSTs `/api/tracks/upload`, updates caches/state
     * and marks the record uploaded. Throws on any fatal failure (matching iOS).
     */
    suspend fun ingestLocalTrack(record: CloudStoredRecord, trackStore: CloudTrackStore): CloudTrackMetadata {
        if (!auth.isSignedIn) throw CloudAuthError.NotSignedIn
        addIngesting(record.id)
        try {
            // Step 1: Rust decode + GPSL0 v3 encode + summary + Z15/Z21 fog rasterization (off main thread).
            setStage("Rust 正在解析、压缩并光栅化轨迹…")
            val etlOutput: EtlOutput = withContext(Dispatchers.Default) {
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

            // Steps 2-6 read-modify-write the shared fog/bootstrap/region state and are serialized
            // with refreshFromCloud so a concurrent refresh cannot overwrite the freshly merged fog.
            return cloudStateMutex.withLock {
                // Step 2: fetch fresh latest global fog so we never overwrite another client's fog.
                setStage("正在拉取最新云端迷雾…")
                val token = auth.validAccessToken(forceRefresh = false)
                val baseUrl = token.baseUrl
                ensureMvtCacheServer(baseUrl)
                val freshFog = fetchFreshFogBytes(baseUrl)
                val alreadyExistsInCloud = _state.value.tracks.any { it.id == etlOutput.trackId }

                // Step 3: merge Z15/Z21 fog (increment visit_count only for new tracks).
                setStage("正在合并 Z15/Z21 全局迷雾…")
                val mergedFog: ByteArray = withContext(Dispatchers.Default) {
                    etl.mergeFogPack(
                        baseFog = freshFog,
                        trackTilesBin = etlOutput.trackTilesBin,
                        incrementVisitCount = !alreadyExistsInCloud,
                    )
                }

                // Step 4: best-effort administrative region classification (MVT v2 + Rust PiP).
                var trackRegionsOut: List<List<Long>>? = null
                var visitedRegionsOut: List<CloudVisitedRegion>? = null
                if (etlOutput.tileHeaders.isNotEmpty()) {
                    setStage("正在匹配全球行政区划…")
                    val classified = bestEffortClassifyRegions(
                        baseUrl = baseUrl,
                        trackStartTime = etlOutput.summary.startTime,
                        trackEndTime = etlOutput.summary.endTime,
                        trackTilesBin = etlOutput.trackTilesBin,
                        tileHeaders = etlOutput.tileHeaders,
                        existingVisited = _state.value.visitedRegions,
                    )
                    if (classified != null) {
                        trackRegionsOut = classified.trackRegions
                        visitedRegionsOut = classified.visitedRegions
                    }
                }

                // Step 5: construct multipart/form-data and POST /api/tracks/upload.
                setStage("正在上传至云端…")
                val nowSec = clock() / 1000L
                val summary = etlOutput.summary
                val trackMeta = CloudTrackMetadata(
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
                val metaBody = UploadTrackMetaBody(
                    track = trackMeta,
                    tiles = etlOutput.tileHeaders.map { it.compactTuple() },
                    trackRegions = trackRegionsOut,
                    visitedRegions = visitedRegionsOut,
                )
                val metaJson = CloudJson.encodeToString(UploadTrackMetaBody.serializer(), metaBody)
                    .toByteArray(Charsets.UTF_8)
                val boundary = CloudMultipart.newBoundary()
                val multipart = CloudMultipart.buildUploadBody(
                    boundary = boundary,
                    gpsl0 = etlOutput.gpsl0Bytes,
                    gpsl0Filename = "${etlOutput.trackId}.gpsl0",
                    metaJson = metaJson,
                    fog = mergedFog.takeIf { it.size >= 16 },
                )
                val uploadRequest = Request.Builder()
                    .url("$baseUrl/api/tracks/upload")
                    .header("Accept", "application/json")
                    .post(multipart.toRequestBody("multipart/form-data; boundary=$boundary".toMediaType()))
                    .build()
                val uploadRes = executeAuthorized(uploadRequest, timeouts.uploadMs)
                if (uploadRes.code !in 200..299) {
                    throw CloudSyncError.HttpError(uploadRes.code, uploadRes.body.utf8Text().take(240))
                }
                val parsed = try {
                    CloudJson.decodeFromString(UploadTrackResponse.serializer(), uploadRes.body.utf8Text())
                } catch (e: Exception) {
                    throw CloudSyncError.InvalidResponse
                }
                val finalTrack = parsed.track ?: trackMeta

                // Step 6: update local caches immediately so the map reflects the new track at once.
                runCatching {
                    val file = File(tracksCacheDir, "${sanitizeTrackIdForPath(finalTrack.id)}.gpsl0")
                    writeBytesAtomically(file, etlOutput.gpsl0Bytes)
                }
                saveFogCache(mergedFog, etag = null)
                upsertTrackLocally(finalTrack, visitedRegionsOut)
                trackStore.markUploaded(record.id, finalTrack.id)
                _state.update { it.copy(lastSyncedAtMillis = clock()) }
                finalTrack
            }
        } finally {
            removeIngesting(record.id)
        }
    }

    /**
     * Sequentially ingests every local record whose `isUploaded` is false.
     * Failures do not stop the batch; returns the counts and the last error message.
     */
    suspend fun ingestAllPending(trackStore: CloudTrackStore): IngestAllResult {
        val pending = trackStore.tracks.filter { !it.isUploaded }
        var succeeded = 0
        var failed = 0
        var lastError: String? = null
        for (record in pending) {
            try {
                ingestLocalTrack(record, trackStore)
                succeeded += 1
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failed += 1
                lastError = e.message ?: e.toString()
            }
        }
        return IngestAllResult(succeeded, failed, lastError)
    }

    private fun addIngesting(recordId: String) {
        synchronized(ingestLock) {
            _state.update { it.copy(ingestingRecordIds = it.ingestingRecordIds + recordId, syncError = null) }
        }
    }

    private fun removeIngesting(recordId: String) {
        synchronized(ingestLock) {
            _state.update { state ->
                val next = state.ingestingRecordIds - recordId
                state.copy(
                    ingestingRecordIds = next,
                    activeIngestStage = if (next.isEmpty()) null else state.activeIngestStage,
                )
            }
        }
    }

    private fun setStage(stage: String) {
        _state.update { it.copy(activeIngestStage = stage) }
    }

    private fun upsertTrackLocally(track: CloudTrackMetadata, updatedRegions: List<CloudVisitedRegion>?) {
        val current = _state.value
        val nextTracks = (current.tracks.filter { it.id != track.id } + track).sortedWith(
            compareByDescending<CloudTrackMetadata> { it.date }.thenByDescending { it.startTime }
        )
        var nextRegions = current.visitedRegions
        if (!updatedRegions.isNullOrEmpty()) {
            val regMap = LinkedHashMap<Int, CloudVisitedRegion>()
            current.visitedRegions.forEach { regMap[it.rid] = it }
            updatedRegions.forEach { regMap[it.rid] = it }
            nextRegions = regMap.values.sortedWith(
                compareBy<CloudVisitedRegion> { it.level }
                    .thenByDescending { it.heat }
                    .thenByDescending { it.exploredAreaKm2 }
            )
        }
        val fogStats = fogStats
        val dates = nextTracks.map { it.date }.sorted()
        val nextStats = CloudBootstrapStats(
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
        _state.update { it.copy(tracks = nextTracks, visitedRegions = nextRegions, stats = nextStats) }
        if (!updatedRegions.isNullOrEmpty()) {
            rebuildRegionHandle(nextRegions)
        }
        saveBootstrapCache(CloudBootstrapResponse(nextStats, nextTracks, nextRegions))
    }

    // -----------------------------------------------------------------------
    // On-demand track points & spatial query (CloudSyncStore.swift:421-467)
    // -----------------------------------------------------------------------

    /** Returns full points for a cloud track: local `CloudCache/tracks/<id>.gpsl0` first, else download + cache. */
    suspend fun loadCloudTrackPoints(trackId: String): List<GpsPoint> {
        val safeId = sanitizeTrackIdForPath(trackId)
        val localFile = File(tracksCacheDir, "$safeId.gpsl0")
        if (localFile.exists() && localFile.length() > 0L) {
            val cached = runCatching { localFile.readBytes() }.getOrNull()
            if (cached != null && cached.isNotEmpty()) {
                return withContext(Dispatchers.Default) { etl.decodeTrack(cached) }
            }
        }
        val token = auth.validAccessToken(forceRefresh = false)
        val request = Request.Builder()
            .url("${token.baseUrl}/api/tracks/$safeId/gpsl0")
            .get()
            .build()
        val res = executeAuthorized(request, timeouts.trackPointsMs)
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "下载轨迹详情失败")
        }
        runCatching { writeBytesAtomically(localFile, res.body) }
        return withContext(Dispatchers.Default) { etl.decodeTrack(res.body) }
    }

    /** `POST /api/query-spatial` with the Z15 keys surrounding a WGS-84 coordinate. */
    suspend fun querySpatial(wgsLat: Double, wgsLon: Double, radiusTiles: Int = 1): List<SpatialQueryMatch> {
        val keys = CloudTileMath.z15TileKeysAround(wgsLat, wgsLon, radiusTiles)
        if (keys.isEmpty()) return emptyList()
        val token = auth.validAccessToken(forceRefresh = false)
        val body = CloudJson.encodeToString(SpatialQueryRequest.serializer(), SpatialQueryRequest(keys.toList()))
            .toByteArray(Charsets.UTF_8)
        val request = Request.Builder()
            .url("${token.baseUrl}/api/query-spatial")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .post(body.toRequestBody("application/json".toMediaType()))
            .build()
        val res = executeAuthorized(request, timeouts.spatialMs)
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "空间查询失败")
        }
        val parsed = try {
            CloudJson.decodeFromString(SpatialQueryResponse.serializer(), res.body.utf8Text())
        } catch (e: Exception) {
            throw CloudSyncError.InvalidResponse
        }
        return parsed.matches
    }

    // -----------------------------------------------------------------------
    // Private helpers (CloudSyncStore.swift:471-675)
    // -----------------------------------------------------------------------

    private data class HttpResult(val code: Int, val etag: String?, val body: ByteArray)

    private suspend fun executeAuthorized(request: Request, timeoutMs: Long): HttpResult =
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
        val request = Request.Builder().url("$baseUrl/api/fog").get().build()
        val res = executeAuthorized(request, timeouts.ingestFogMs)
        if (res.code !in 200..299) {
            throw CloudSyncError.HttpError(res.code, "拉取最新迷雾失败")
        }
        return res.body
    }

    private suspend fun fetchRegionsMetaData(baseUrl: String): ByteArray? {
        if (regionsMetaFile.exists()) {
            val cached = runCatching { regionsMetaFile.readBytes() }.getOrNull()
            if (cached != null && cached.size > 64) return cached
        }
        val request = Request.Builder().url("$baseUrl/api/regions/meta").get().build()
        val res = try {
            executeAuthorized(request, timeouts.regionsMetaMs)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return null
        }
        if (res.code !in 200..299 || res.body.size <= 64) return null
        runCatching { writeBytesAtomically(regionsMetaFile, res.body) }
        return res.body
    }

    private suspend fun fetchMvtVersion(baseUrl: String): String {
        cachedMvtVersion?.let { return it }
        return try {
            val request = Request.Builder().url("$baseUrl/api/regions/tiles/version").get().build()
            val res = executeAuthorized(request, timeouts.mvtVersionMs)
            if (res.code in 200..299) {
                val parsed = runCatching {
                    CloudJson.decodeFromString(RegionTileVersionResponse.serializer(), res.body.utf8Text())
                }.getOrNull()
                val version = parsed?.version
                if (!version.isNullOrEmpty()) {
                    persistMvtVersionLocked(version, baseUrl)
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
    fun cachedRegionMvtTileSync(z: Int, x: Int, y: Int): ByteArray? {
        val clampedZ = z.coerceIn(0, 10)
        val maxIdx = (1 shl clampedZ) - 1
        if (x < 0 || x > maxIdx || y < 0 || y > maxIdx) return ByteArray(0)
        val key = "${clampedZ}_${x}_${y}"
        return synchronized(mvtMemLock) { mvtMemCache[key] }
    }

    /**
     * Fetches an administrative region MVT tile (`z` clamped to 0..10) with memory cache,
     * disk cache, in-flight de-duplication and network fallback. Empty `ByteArray` means
     * ocean/empty tile or offline without cache.
     */
    suspend fun fetchRegionMvtTile(z: Int, x: Int, y: Int): ByteArray {
        val clampedZ = z.coerceIn(0, 10)
        val maxIdx = (1 shl clampedZ) - 1
        if (x < 0 || x > maxIdx || y < 0 || y > maxIdx) return ByteArray(0)
        ensureMvtCacheServer(auth.credentials?.url)
        val key = "${clampedZ}_${x}_${y}"
        synchronized(mvtMemLock) { mvtMemCache[key] }?.let { return it }

        var toAwait: Deferred<ByteArray>? = null
        var mine: Deferred<ByteArray>? = null
        synchronized(inFlightLock) {
            val existing = inFlightMvtTasks[key]
            if (existing != null) {
                toAwait = existing
            } else {
                val created = mvtScope.async { loadRegionMvtTile(clampedZ, x, y, key) }
                inFlightMvtTasks[key] = created
                mine = created
            }
        }
        val target = toAwait ?: mine!!
        return try {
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
    }

    private suspend fun loadRegionMvtTile(clampedZ: Int, x: Int, y: Int, key: String): ByteArray {
        ensureMvtCacheServer(auth.credentials?.url)
        val verPrefix = sanitizeMvtVersion(cachedMvtVersion ?: persistedMvtVersion ?: "v1")
        val cached = readMvtDiskTile(clampedZ, x, y, verPrefix)
        if (cached != null) {
            synchronized(mvtMemLock) { mvtMemCache[key] = cached }
            return cached
        }
        if (!auth.isSignedIn) return ByteArray(0)
        val token = try {
            auth.validAccessToken(forceRefresh = false)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return ByteArray(0)
        }
        val version = fetchMvtVersion(token.baseUrl)
        val safeVer = sanitizeMvtVersion(version)
        val verDiskFile = File(mvtCacheDir, "${safeVer}_${clampedZ}_${x}_${y}.mvt")
        val cached2 = runCatching { if (verDiskFile.exists()) verDiskFile.readBytes() else null }.getOrNull()
        if (cached2 != null) {
            synchronized(mvtMemLock) { mvtMemCache[key] = cached2 }
            return cached2
        }
        val request = try {
            Request.Builder().url("${token.baseUrl}/api/regions/tiles/$clampedZ/$x/$y.mvt").get().build()
        } catch (_: Exception) {
            return ByteArray(0)
        }
        val res = try {
            executeAuthorized(request, timeouts.regionTileMs)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            return ByteArray(0)
        }
        if (res.code == 204 || res.code == 404) {
            runCatching { writeBytesAtomically(verDiskFile, ByteArray(0)) }
            synchronized(mvtMemLock) { mvtMemCache[key] = ByteArray(0) }
            return ByteArray(0)
        }
        if (res.code in 200..299 && res.body.isNotEmpty()) {
            runCatching { writeBytesAtomically(verDiskFile, res.body) }
            synchronized(mvtMemLock) { mvtMemCache[key] = res.body }
            return res.body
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
    ): TrackRegionClassificationResult? {
        val metaData = fetchRegionsMetaData(baseUrl) ?: return null
        // Warm the MVT archive version in memory before fetching Z10 parent tiles.
        fetchMvtVersion(baseUrl)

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
            val x10 = ((z10Key ushr 16) and 0xFFFFL).toInt()
            val y10 = (z10Key and 0xFFFFL).toInt()
            val mvtData = fetchRegionMvtTile(10, x10, y10)
            if (mvtData.isEmpty()) continue
            val pairs = try {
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
        val requestJson = buildClassifyTrackRegionsRequest(
            trackStartTime = trackStartTime,
            trackEndTime = trackEndTime,
            tileKeyToRid = tileKeyToRid,
            metaFileData = metaData,
            existingVisited = existingVisited,
        )
        return try {
            withContext(Dispatchers.Default) {
                etl.classifyTrackRegions(requestJson, trackTilesBin)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
    }

    private fun writeBytesAtomically(file: File, bytes: ByteArray) {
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
        } finally {
            if (tmp.exists()) runCatching { tmp.delete() }
        }
    }

    private companion object {
        const val CACHE_DIR_NAME = "CloudCache"
        const val MVT_MEMORY_CACHE_LIMIT = 256
        const val MVT_VERSION_FILE = "version.txt"
        const val MVT_SERVER_FILE = "server.txt"
    }
}
