package moe.mgt.traceveil.core.cloud

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.yield
import moe.mgt.traceveil.core.track.GpsPoint
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.file.Files
import java.security.SecureRandom
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger

class CloudSyncStoreTest {
    // -----------------------------------------------------------------------
    // Fakes
    // -----------------------------------------------------------------------

    private class MemoryCredentialStore(
        var creds: CloudCredentials? = null,
    ) : CloudCredentialStore {
        var saves = 0

        override fun load(): CloudCredentials? = creds

        override fun save(credentials: CloudCredentials) {
            creds = credentials
            saves++
        }

        override fun clear() {
            creds = null
        }
    }

    private class MemoryUrlStore(
        var value: String? = null,
    ) : CloudServerUrlStore {
        override fun get(): String? = value

        override fun set(value: String) {
            this.value = value
        }
    }

    private inner class FakeEngine(
        val handler: suspend (Request, ByteArray) -> Response,
    ) : CloudHttpEngine {
        val requests = CopyOnWriteArrayList<Request>()
        val bodies = CopyOnWriteArrayList<ByteArray>()

        override suspend fun execute(request: Request): Response {
            val bytes = requestBytes(request)
            requests.add(request)
            bodies.add(bytes)
            return handler(request, bytes)
        }

        override suspend fun executeNoRedirect(request: Request): Response = execute(request)

        fun countPathSuffix(suffix: String): Int = requests.count { it.url.encodedPath.endsWith(suffix) }

        fun countMethodPath(
            method: String,
            path: String,
        ): Int = requests.count { it.method == method && it.url.encodedPath == path }
    }

    private data class TestRecord(
        override val id: String,
        override val sourceName: String,
        override var uploadedTrackId: String? = null,
    ) : CloudStoredRecord

    private class FakeTrackStore(
        initial: List<TestRecord>,
        private val raw: (TestRecord) -> ByteArray,
    ) : CloudTrackStore {
        val list = initial.toMutableList()
        override val tracks: List<CloudStoredRecord> get() = list.toList()
        val markUploadedCalls = ArrayList<Pair<String, String>>()
        var reconciled: List<CloudTrackMetadata>? = null
        var reconcileCalls = 0
        var readCalls = 0

        override fun readRawTrack(record: CloudStoredRecord): ByteArray {
            readCalls++
            return raw(record as TestRecord)
        }

        override fun markUploaded(
            recordId: String,
            cloudTrackId: String,
        ) {
            markUploadedCalls.add(recordId to cloudTrackId)
            val idx = list.indexOfFirst { it.id == recordId }
            if (idx >= 0) list[idx] = list[idx].copy(uploadedTrackId = cloudTrackId)
        }

        override fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMetadata>) {
            reconcileCalls++
            reconciled = cloudTracks
        }
    }

    private inner class FakeEtl : CloudEtl {
        var points: List<GpsPoint> =
            listOf(
                GpsPoint(1746259200L, 312304000, 1214737000, 150),
                GpsPoint(1746259210L, 312304100, 1214737100, 160),
            )
        var summary: RustTrackSummary =
            RustTrackSummary(
                pointCount = 2,
                distanceM = 120.5,
                durationS = 10,
                elevGainM = 1.5,
                minEle = 15.0,
                maxEle = 17.0,
                startTime = 1746259200L,
                endTime = 1746259210L,
                minLat = 31.2304,
                maxLat = 31.23041,
                minLon = 121.4737,
                maxLon = 121.47371,
                overviewCoords = listOf(listOf(listOf(121.4737, 31.2304), listOf(121.47371, 31.23041))),
            )
        var tiles: ByteArray =
            tilesBin(
                RasterizedTileHeader(
                    tileKey = 1798321229L, // Z15 tx=27440, ty=13389 -> parent Z10 (857, 418)
                    pointCount = 2,
                    firstTs = 1746259200L,
                    lastTs = 1746259210L,
                ),
            )
        var merged: ByteArray = fgp1(tileCount = 2, totalCells = 50)
        var mvtPairs: List<Pair<Long, Long>> = listOf(1798321229L to 123L)
        var classification: TrackRegionClassificationResult =
            TrackRegionClassificationResult(
                trackRegions = listOf(listOf(123L, 2L, 1746259200L, 1746259210L)),
                visitedRegions = listOf(sampleRegion()),
            )
        var decodeCalls = 0
        var encodeCalls = 0
        var summaryCalls = 0
        var rasterCalls = 0
        var mergeCalls = 0
        var classifyMvtCalls = 0
        var classifyRegionsCalls = 0
        var lastDecoded: ByteArray? = null
        var lastEncoded: List<GpsPoint>? = null
        var lastMergeIncrement: Boolean? = null
        var lastMergeBase: ByteArray? = null
        var lastMergeTiles: ByteArray? = null
        var lastClassifyMvt: ByteArray? = null
        var lastClassifyKeys: LongArray? = null
        var lastClassifyReq: ByteArray? = null
        var lastClassifyTiles: ByteArray? = null
        var decodeError: ((ByteArray) -> Throwable?)? = null

        override suspend fun decodeTrack(bytes: ByteArray): List<GpsPoint> {
            decodeCalls++
            lastDecoded = bytes
            decodeError?.invoke(bytes)?.let { throw it }
            return points
        }

        override suspend fun encodeGpsl0V3(points: List<GpsPoint>): ByteArray {
            encodeCalls++
            lastEncoded = points
            return "GPSL0-NEW".toByteArray()
        }

        override suspend fun computeSummary(points: List<GpsPoint>): RustTrackSummary {
            summaryCalls++
            return summary
        }

        override suspend fun rasterizeTrackFogBin(points: List<GpsPoint>): ByteArray {
            rasterCalls++
            return tiles
        }

        override suspend fun mergeFogPack(
            baseFog: ByteArray,
            trackTilesBin: ByteArray,
            incrementVisitCount: Boolean,
        ): ByteArray {
            mergeCalls++
            lastMergeIncrement = incrementVisitCount
            lastMergeBase = baseFog
            lastMergeTiles = trackTilesBin
            return merged
        }

        override suspend fun classifyMvtTile(
            mvtData: ByteArray,
            z15Keys: LongArray,
        ): List<Pair<Long, Long>> {
            classifyMvtCalls++
            lastClassifyMvt = mvtData
            lastClassifyKeys = z15Keys
            val keySet = z15Keys.toSet()
            return mvtPairs.filter { it.first in keySet }
        }

        override suspend fun classifyTrackRegions(
            reqJson: ByteArray,
            trackTilesBin: ByteArray,
        ): TrackRegionClassificationResult {
            classifyRegionsCalls++
            lastClassifyReq = reqJson
            lastClassifyTiles = trackTilesBin
            return classification
        }
    }

    private val tempDirs = ArrayList<File>()
    private val fixedNowMs = 1_700_000_000_000L
    private val fixedNowSec = 1_700_000_000L
    private var clockMs: Long = fixedNowMs

    @After
    fun cleanup() {
        for (dir in tempDirs) dir.deleteRecursively()
        tempDirs.clear()
    }

    private fun newCacheDir(): File =
        Files
            .createTempDirectory("traceveil-cloud-test-")
            .toFile()
            .also {
                tempDirs.add(it)
                // CloudSyncStore expects cacheDir to be the CloudCache directory itself.
                File(it, "CloudCache").mkdirs()
            }.let { File(it, "CloudCache") }

    private fun validCredentials(
        accessToken: String = "tok",
        refreshToken: String? = "rt",
        expiresAt: Long = fixedNowSec + 3600L,
        url: String = "https://host.example",
    ) = CloudCredentials(
        url = url,
        localDev = false,
        resource = url,
        issuer = "https://team.cloudflareaccess.com",
        clientId = "cid",
        clientSecret = null,
        authorizationEndpoint = "https://team.cloudflareaccess.com/oauth/authorize",
        tokenEndpoint = "https://team.cloudflareaccess.com/oauth/token",
        registrationEndpoint = "https://team.cloudflareaccess.com/oauth/register",
        revocationEndpoint = null,
        redirectUri = "http://localhost:8400/callback",
        accessToken = accessToken,
        refreshToken = refreshToken,
        expiresAt = expiresAt,
        email = "me@example.com",
        sub = "sub-1",
        updatedAt = fixedNowSec,
    )

    private fun newAuth(
        engine: FakeEngine,
        creds: CloudCredentials? = validCredentials(),
    ): CloudAuthManager =
        CloudAuthManager(
            credentialStore = MemoryCredentialStore(creds),
            urlStore = MemoryUrlStore(),
            engine = engine,
            browserLauncher = null,
            clock = { clockMs },
            random = SecureRandom(),
        )

    private fun newStore(
        engine: FakeEngine,
        etl: CloudEtl? = null,
        cacheDir: File? = null,
        auth: CloudAuthManager? = null,
        timeouts: CloudSyncTimeouts? = null,
    ): CloudSyncStore =
        CloudSyncStore(
            auth = auth ?: newAuth(engine),
            etl = etl ?: FakeEtl(),
            cacheDir = cacheDir ?: newCacheDir(),
            clock = { clockMs },
            timeouts = timeouts ?: CloudSyncTimeouts(),
        )

    // -----------------------------------------------------------------------
    // Fixtures
    // -----------------------------------------------------------------------

    private fun fgp1(
        version: Int = 1,
        tileCount: Int = 1,
        totalCells: Int = 10,
    ): ByteArray {
        val out = ByteArray(16)
        "FGP1".toByteArray(Charsets.ISO_8859_1).copyInto(out, 0)
        putU32(out, 4, version.toLong())
        putU32(out, 8, tileCount.toLong())
        putU32(out, 12, totalCells.toLong())
        return out
    }

    private fun putU32(
        out: ByteArray,
        offset: Int,
        value: Long,
    ) {
        for (i in 0..3) out[offset + i] = ((value ushr (8 * i)) and 0xFF).toByte()
    }

    private fun tilesBin(vararg headers: RasterizedTileHeader): ByteArray {
        val out = ByteArrayOutputStream()
        CloudBytes.writeU32Le(out, headers.size.toLong())
        for (h in headers) {
            CloudBytes.writeU32Le(out, h.tileKey)
            CloudBytes.writeU32Le(out, h.pointCount)
            CloudBytes.writeU32Le(out, h.firstTs)
            CloudBytes.writeU32Le(out, h.lastTs)
            out.write(ByteArray(512))
        }
        return out.toByteArray()
    }

    private fun sampleRegion(
        rid: Int = 123,
        parentRid: Int? = null,
    ) = CloudVisitedRegion(
        rid = rid,
        level = 3,
        parentRid = parentRid,
        country = "CN",
        nameZh = "浦东新区",
        nameEn = "Pudong",
        directChildCount = 0,
        leafChildCount = 0,
        litDirectChildren = 0,
        litLeafChildren = 0,
        areaKm2 = 1210.4,
        exploredCells = 100,
        exploredAreaKm2 = 0.026,
        visitDays = 2,
        trackCount = 1,
        heat = 0.35,
        firstTs = 1746259200L,
        lastTs = 1746259210L,
        bbox = listOf(121.4, 31.0, 121.9, 31.4),
    )

    private fun regionJson(
        rid: Int = 123,
        parentRid: String = "null",
    ) =
        """{"rid":$rid,"level":3,"parentRid":$parentRid,"country":"CN","nameZh":"浦东新区","nameEn":"Pudong","directChildCount":0,"leafChildCount":0,"litDirectChildren":0,"litLeafChildren":0,"areaKm2":1210.4,"exploredCells":100,"exploredAreaKm2":0.026,"visitDays":2,"trackCount":1,"heat":0.35,"firstTs":1746259200,"lastTs":1746259210,"bbox":[121.4,31.0,121.9,31.4]}"""

    private fun trackJson(
        id: String = "t1",
        date: String = "2025-05-03",
        title: String = "Ride",
        source: String = "Ride.gpz",
        distanceM: Double = 1234.0,
        pointCount: Int = 120,
        r2Key: String = "d1://track_blobs/$id",
        createdAt: Long = 1746262800L,
    ) =
        """{"id":"$id","date":"$date","title":"$title","source_file":"$source","point_count":$pointCount,"distance_m":$distanceM,"duration_s":240,"elev_gain_m":15.0,"min_ele":5.0,"max_ele":20.0,"start_time":1746259200,"end_time":1746262800,"min_lat":31.0,"max_lat":31.1,"min_lon":121.0,"max_lon":121.2,"r2_key":"$r2Key","overview_coords":[[[121.0,31.0],[121.2,31.1]]],"created_at":$createdAt}"""

    private fun bootstrapJson(
        tracksJson: String = trackJson(),
        regionsJson: String = regionJson(),
    ) =
        """{"stats":{"trackCount":1,"totalPoints":120,"totalDistanceM":1234.0,"totalDurationS":240,"totalElevGainM":15.0,"firstDate":"2025-05-03","lastDate":"2025-05-03","visitedTilesZ15":7,"exploredCellsZ21":300,"exploredAreaKm2":0.078},"tracks":[$tracksJson],"regions":[$regionsJson]}"""

    private fun requestBytes(request: Request): ByteArray {
        val body = request.body ?: return ByteArray(0)
        val buffer = Buffer()
        body.writeTo(buffer)
        return buffer.readByteArray()
    }

    private fun response(
        request: Request,
        code: Int,
        body: ByteArray = ByteArray(0),
        contentType: String = "application/json",
        headers: Map<String, String> = emptyMap(),
    ): Response {
        val builder =
            Response
                .Builder()
                .request(request)
                .protocol(Protocol.HTTP_1_1)
                .code(code)
                .message(if (code in 200..299) "OK" else "ERR")
        headers.forEach { (k, v) -> builder.header(k, v) }
        builder.body(body.toResponseBody(contentType.toMediaType()))
        return builder.build()
    }

    private fun response(
        request: Request,
        code: Int,
        body: String,
        contentType: String = "application/json",
        headers: Map<String, String> = emptyMap(),
    ): Response = response(request, code, body.toByteArray(Charsets.UTF_8), contentType, headers)

    // -----------------------------------------------------------------------
    // 1. refreshFromCloud
    // -----------------------------------------------------------------------

    @Test
    fun refreshFromCloud_loadsBootstrapAndFog_etag304_offlineReload_andClear() =
        runBlocking {
            val fogFresh = fgp1(version = 1, tileCount = 1, totalCells = 10)
            val fogHeaders = ArrayList<String?>()
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/bootstrap" -> {
                            assertEquals("Bearer tok", req.header("Authorization"))
                            assertEquals("application/json", req.header("Accept"))
                            response(req, 200, bootstrapJson())
                        }

                        "/api/fog" -> {
                            fogHeaders.add(req.header("If-None-Match"))
                            assertEquals("Bearer tok", req.header("Authorization"))
                            if (req.header("If-None-Match") == null) {
                                response(req, 200, fogFresh, "application/octet-stream", mapOf("ETag" to "etag-1"))
                            } else {
                                response(req, 304, ByteArray(0), "application/octet-stream")
                            }
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val etl = FakeEtl()
            val store = newStore(engine, etl, cacheDir)
            val record = TestRecord("rec-1", "Ride.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }

            clockMs = fixedNowMs
            store.refreshFromCloud(trackStore)

            assertEquals("t1", store.tracks.first().id)
            assertEquals(1, store.stats?.trackCount)
            assertEquals(120L, store.stats?.totalPoints)
            assertEquals(listOf("t1"), store.tracks.map { it.id })
            assertEquals(listOf(123), store.visitedRegions.map { it.rid })
            assertEquals(listOf("t1"), trackStore.reconciled?.map { it.id })
            assertEquals(1, trackStore.reconcileCalls)
            assertArrayEquals(fogFresh, store.fogBytes)
            assertEquals("etag-1", store.fogEtag)
            assertEquals(1L, store.fogRevision)
            assertEquals(1L, store.regionRevision)
            assertEquals(fixedNowMs, store.lastSyncedAtMillis)
            assertFalse(store.isRefreshing)
            assertNull(store.syncError)
            assertTrue(File(cacheDir, "bootstrap.json").exists())
            assertArrayEquals(fogFresh, File(cacheDir, "global-fog.bin").readBytes())
            assertEquals("etag-1", File(cacheDir, "fog.etag").readText())
            assertEquals(listOf<String?>(null), fogHeaders)

            // Second refresh is a 304 conditional GET; fog revision must not change.
            clockMs = fixedNowMs + 5_000L
            store.refreshFromCloud(trackStore)
            assertEquals(listOf<String?>(null, "etag-1"), fogHeaders)
            assertArrayEquals(fogFresh, store.fogBytes)
            assertEquals(1L, store.fogRevision)
            assertEquals(fixedNowMs + 5_000L, store.lastSyncedAtMillis)
            assertEquals(2, engine.countMethodPath("GET", "/api/bootstrap"))
            assertEquals(2, engine.countMethodPath("GET", "/api/fog"))

            // A brand-new store on the same cache restores state from disk.
            val offlineEngine = FakeEngine { _, _ -> error("offline restart must not hit the network") }
            val rehydrated = newStore(offlineEngine, FakeEtl(), cacheDir)
            assertEquals(listOf("t1"), rehydrated.tracks.map { it.id })
            assertEquals(listOf(123), rehydrated.visitedRegions.map { it.rid })
            assertEquals(1, rehydrated.stats?.trackCount)
            assertEquals(300, rehydrated.stats?.exploredCellsZ21)
            assertArrayEquals(fogFresh, rehydrated.fogBytes)
            assertEquals("etag-1", rehydrated.fogEtag)
            assertEquals(1L, rehydrated.fogRevision)
            assertEquals(1L, rehydrated.regionRevision)
            assertEquals(File(cacheDir, "bootstrap.json").lastModified(), rehydrated.lastSyncedAtMillis)
            assertTrue(offlineEngine.requests.isEmpty())

            // clearOfflineCache wipes files and state, bumps revisions.
            rehydrated.clearOfflineCache()
            assertFalse(File(cacheDir, "bootstrap.json").exists())
            assertFalse(File(cacheDir, "global-fog.bin").exists())
            assertFalse(File(cacheDir, "fog.etag").exists())
            assertNull(rehydrated.stats)
            assertTrue(rehydrated.tracks.isEmpty())
            assertTrue(rehydrated.visitedRegions.isEmpty())
            assertTrue(rehydrated.fogBytes.isEmpty())
            assertNull(rehydrated.fogEtag)
            assertNull(rehydrated.lastSyncedAtMillis)
            assertNull(rehydrated.syncError)
            assertEquals(2L, rehydrated.fogRevision)
            assertEquals(2L, rehydrated.regionRevision)
        }

    @Test
    fun refreshFromCloud_httpError_setsSyncErrorAndStops() =
        runBlocking {
            val engine =
                FakeEngine { req, _ ->
                    if (req.url.encodedPath == "/api/bootstrap") response(req, 500, "server down") else error("fog must not be requested")
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, FakeEtl(), cacheDir)
            store.refreshFromCloud(null)
            assertEquals("云端请求失败 (HTTP 500): server down", store.syncError)
            assertFalse(store.isRefreshing)
            assertNull(store.stats)
            assertTrue(store.tracks.isEmpty())
            assertNull(store.lastSyncedAtMillis)
            assertFalse(File(cacheDir, "bootstrap.json").exists())
            assertEquals(0, engine.countPathSuffix("/api/fog"))
        }

    @Test
    fun refreshFromCloud_notSignedIn_isNoOp() =
        runBlocking {
            val engine = FakeEngine { _, _ -> error("no network expected") }
            val store = newStore(engine, FakeEtl(), newCacheDir(), auth = newAuth(engine, creds = null))
            store.refreshFromCloud(null)
            assertTrue(engine.requests.isEmpty())
            assertFalse(store.isRefreshing)
            assertNull(store.syncError)
        }

    // -----------------------------------------------------------------------
    // 2. ingestLocalTrack
    // -----------------------------------------------------------------------

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun ingestLocalTrack_fullSixStageFlow_uploadsMultipartAndUpdatesLocalState() =
        runBlocking {
            clockMs = fixedNowMs
            val freshFog = fgp1(version = 1, tileCount = 1, totalCells = 5)
            val mergedFog = fgp1(version = 1, tileCount = 2, totalCells = 50)
            val etl = FakeEtl().apply { merged = mergedFog }
            val metaJson = """{"rows":[[123,3,null,0,0,1210.4,1,"CN","浦东新区","Pudong",121.4,31.0,121.9,31.4]],"note":"regions-meta-cache-must-exceed-sixty-four-bytes-xxxxxxxx"}"""
            val uploadBodies = ArrayList<ByteArray>()
            val regMetaCalls = AtomicInteger(0)
            val versionCalls = AtomicInteger(0)
            val mvtCalls = AtomicInteger(0)
            val uploadCalls = AtomicInteger(0)
            val serverTrackJson =
                trackJson(
                    id = "server-id",
                    date = "2026-05-03",
                    title = "Server Title",
                    source = "Ride-20260503.gpz",
                    r2Key = "d1://track_blobs/server-id",
                )

            val engine =
                FakeEngine { req, body ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            assertEquals("Bearer tok", req.header("Authorization"))
                            response(req, 200, freshFog, "application/octet-stream", mapOf("ETag" to "etag-old"))
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/meta" -> {
                            regMetaCalls.incrementAndGet()
                            response(req, 200, metaJson)
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/tiles/version" -> {
                            versionCalls.incrementAndGet()
                            response(req, 200, """{"version":"v1","uploaded":"2026-05-03T00:00:00Z"}""")
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/tiles/10/857/418.mvt" -> {
                            mvtCalls.incrementAndGet()
                            response(req, 200, "MVT-DATA-857-418", "application/octet-stream")
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            uploadCalls.incrementAndGet()
                            uploadBodies.add(body)
                            response(req, 200, """{"ok":true,"track":$serverTrackJson}""")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val auth = newAuth(engine)
            val store = newStore(engine, etl, cacheDir, auth)
            val record = TestRecord("rec-1", "Ride-20260503.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { "RAW-GPZ-DATA".toByteArray() }

            val finalTrack = store.ingestLocalTrack(record, trackStore)

            // ETL calls
            assertEquals(1, etl.decodeCalls)
            assertArrayEquals("RAW-GPZ-DATA".toByteArray(), etl.lastDecoded)
            assertEquals(1, etl.encodeCalls) // not GPSL0 -> encoded to v3
            assertEquals(etl.points, etl.lastEncoded)
            assertEquals(1, etl.summaryCalls)
            assertEquals(1, etl.rasterCalls)
            assertEquals(1, etl.mergeCalls)
            assertEquals(true, etl.lastMergeIncrement) // not yet in cloud tracks
            assertArrayEquals(freshFog, etl.lastMergeBase)
            assertArrayEquals(etl.tiles, etl.lastMergeTiles)
            assertEquals(1, etl.classifyMvtCalls)
            assertArrayEquals("MVT-DATA-857-418".toByteArray(), etl.lastClassifyMvt)
            assertEquals(listOf(1798321229L), etl.lastClassifyKeys?.toList())
            assertEquals(1, etl.classifyRegionsCalls)
            assertArrayEquals(etl.tiles, etl.lastClassifyTiles)

            // Region classification request JSON
            val classifyReq = String(etl.lastClassifyReq!!, Charsets.UTF_8)
            assertTrue(classifyReq.contains("\"trackStartTime\":1746259200"))
            assertTrue(classifyReq.contains("\"trackEndTime\":1746259210"))
            assertTrue(classifyReq.contains("\"tileKeyToRid\":[[1798321229,123]]"))
            assertTrue(
                classifyReq.contains("\"metaFile\":{\"rows\":[[123,3,null,0,0,1210.4,1,\"CN\",\"浦东新区\",\"Pudong\",121.4,31.0,121.9,31.4]]"),
            )
            assertTrue(classifyReq.contains("\"existingVisited\":[]"))

            // Network calls
            assertEquals(1, regMetaCalls.get())
            assertEquals(1, versionCalls.get())
            assertEquals(1, mvtCalls.get())
            assertEquals(1, uploadCalls.get())
            // regions-meta.json cached on disk
            assertEquals(metaJson, File(cacheDir, "regions-meta.json").readText())

            // Multipart upload body
            val bodyBytes = uploadBodies.single()
            val bodyText = String(bodyBytes, Charsets.ISO_8859_1)
            val uploadReq = engine.requests.first { it.url.encodedPath == "/api/tracks/upload" }
            val contentType = uploadReq.body!!.contentType()!!.toString()
            assertTrue(contentType.startsWith("multipart/form-data; boundary=----TraceveilAndroid"))
            val boundary = contentType.substringAfter("boundary=")
            assertTrue(bodyText.endsWith("--$boundary--\r\n"))
            assertTrue(
                bodyText
                    .contains(
                        "Content-Disposition: form-data; name=\"gpsl0\"; filename=\"ride-20260503.gpsl0\"\r\nContent-Type: application/octet-stream\r\n\r\nGPSL0-NEW\r\n",
                    ),
            )
            // meta part has no Content-Type header
            val metaHeader = "Content-Disposition: form-data; name=\"meta\"\r\n\r\n"
            val metaDispositionIdx = bodyText.indexOf(metaHeader)
            assertTrue(metaDispositionIdx >= 0)
            val prevBoundaryIdx = bodyText.lastIndexOf("\r\n--$boundary\r\n", metaDispositionIdx)
            assertTrue(prevBoundaryIdx >= 0)
            assertFalse(
                "meta part must not have a Content-Type header",
                bodyText.substring(prevBoundaryIdx, metaDispositionIdx).contains("Content-Type"),
            )
            val metaStart = metaDispositionIdx + metaHeader.length
            val metaEnd = bodyText.indexOf("\r\n--$boundary", metaStart)
            val metaJsonSent = bodyText.substring(metaStart, metaEnd)
            assertTrue(metaJsonSent.contains("\"id\":\"ride-20260503\""))
            assertTrue(metaJsonSent.contains("\"date\":\"2026-05-03\""))
            assertTrue(metaJsonSent.contains("\"title\":\"2026-05-03\""))
            assertTrue(metaJsonSent.contains("\"source_file\":\"Ride-20260503.gpz\""))
            assertTrue(metaJsonSent.contains("\"point_count\":2"))
            assertTrue(metaJsonSent.contains("\"distance_m\":120.5"))
            assertTrue(metaJsonSent.contains("\"duration_s\":10"))
            assertTrue(metaJsonSent.contains("\"elev_gain_m\":1.5"))
            assertTrue(metaJsonSent.contains("\"start_time\":1746259200"))
            assertTrue(metaJsonSent.contains("\"end_time\":1746259210"))
            assertTrue(metaJsonSent.contains("\"r2_key\":\"d1://track_blobs/ride-20260503\""))
            assertTrue(metaJsonSent.contains("\"overview_coords\":[[[121.4737,31.2304],[121.47371,31.23041]]]"))
            assertTrue(metaJsonSent.contains("\"created_at\":1700000000"))
            assertTrue(metaJsonSent.contains("\"tiles\":[[1798321229,2,1746259200,1746259210]]"))
            assertTrue(metaJsonSent.contains("\"trackRegions\":[[123,2,1746259200,1746259210]]"))
            assertTrue(metaJsonSent.contains("\"parentRid\":null"))
            // fog part carries the merged pack
            assertTrue(
                bodyText
                    .contains(
                        "Content-Disposition: form-data; name=\"fog\"; filename=\"global-fog.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                    ),
            )
            val fogPartIndex = bodyText.indexOf("filename=\"global-fog.bin\"")
            val fogDataStart = bodyText.indexOf("\r\n\r\n", fogPartIndex) + 4
            assertArrayEquals(mergedFog, bodyBytes.copyOfRange(fogDataStart, fogDataStart + mergedFog.size))

            // Local state after upload
            assertEquals("server-id", finalTrack.id)
            assertEquals("Server Title", finalTrack.title)
            assertEquals(listOf("rec-1" to "server-id"), trackStore.markUploadedCalls)
            assertTrue(record.uploadedTrackId == null) // original record unchanged; store list updated
            assertEquals("server-id", (trackStore.list.first()).uploadedTrackId)

            // Cache files & memory
            assertArrayEquals("GPSL0-NEW".toByteArray(), File(cacheDir, "tracks/server-id.gpsl0").readBytes())
            assertArrayEquals(mergedFog, File(cacheDir, "global-fog.bin").readBytes())
            assertFalse("upload with fog clears ETag and deletes fog.etag", File(cacheDir, "fog.etag").exists())
            assertNull(store.fogEtag)
            assertArrayEquals(mergedFog, store.fogBytes)

            val state = store.state.value
            assertEquals(listOf("server-id"), state.tracks.map { it.id })
            assertEquals(listOf(123), state.visitedRegions.map { it.rid })
            assertTrue(state.ingestingRecordIds.isEmpty())
            assertNull(state.activeIngestStage)
            assertNull(state.syncError)
            assertEquals(fixedNowMs, state.lastSyncedAtMillis)
            val stats = state.stats!!
            assertEquals(1, stats.trackCount)
            // Stats are recomputed from the metadata returned by the server (`finalTrack`), not the local summary.
            assertEquals(120L, stats.totalPoints)
            assertEquals(1234.0, stats.totalDistanceM, 0.0)
            assertEquals(240L, stats.totalDurationS)
            assertEquals(15.0, stats.totalElevGainM, 0.0)
            assertEquals("2026-05-03", stats.firstDate)
            assertEquals("2026-05-03", stats.lastDate)
            assertEquals(2, stats.visitedTilesZ15) // from merged FGP1 fallback header
            assertEquals(50, stats.exploredCellsZ21)
            assertEquals(0.0, stats.exploredAreaKm2, 0.0)
            assertEquals(1L, state.regionRevision)
            assertEquals(1L, state.fogRevision)

            // bootstrap.json updated with server track + region list
            val saved =
                CloudJson.decodeFromString(
                    CloudBootstrapResponse.serializer(),
                    File(cacheDir, "bootstrap.json").readText(),
                )
            assertEquals(listOf("server-id"), saved.tracks.map { it.id })
            assertEquals(listOf(123), saved.regions.map { it.rid })
            assertTrue(File(cacheDir, "bootstrap.json").readText().contains("\"parentRid\":null"))
        }

    @Test
    fun ingestLocalTrack_gpsl0SourceReused_optionalRegionsOmitted_andExistingTrackDoesNotIncrementVisit() =
        runBlocking {
            clockMs = fixedNowMs
            val rawGpsl0 = "GPSL0-RAW-DATA".toByteArray()
            val freshFog = fgp1(tileCount = 1, totalCells = 10)
            val mergedFog = fgp1(tileCount = 1, totalCells = 20)
            val etl =
                FakeEtl().apply {
                    tiles = ByteArray(4) // count=0 -> no tile headers -> region classification skipped
                    merged = mergedFog
                }
            val fogCalls = AtomicInteger(0)
            val uploadBodies = ArrayList<ByteArray>()
            val serverTrackJson = trackJson(id = "ride-20260503", date = "2026-05-03", title = "Server", source = "Ride-20260503.gpz")
            val engine =
                FakeEngine { req, body ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/bootstrap" -> {
                            response(
                                req,
                                200,
                                bootstrapJson(
                                    tracksJson =
                                        trackJson(
                                            id = "ride-20260503",
                                            date = "2026-05-03",
                                            title = "Existing",
                                            source = "Ride-20260503.gpz",
                                        ),
                                ),
                            )
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            fogCalls.incrementAndGet()
                            if (req.header("If-None-Match") != null) {
                                response(req, 304, ByteArray(0), "application/octet-stream")
                            } else {
                                response(req, 200, freshFog, "application/octet-stream", mapOf("ETag" to "etag-1"))
                            }
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            uploadBodies.add(body)
                            response(req, 200, """{"ok":true,"track":$serverTrackJson}""")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url} (regions must not be fetched)")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)
            // Seed cloud track list so track id already exists in cloud.
            store.refreshFromCloud(null)
            assertEquals(listOf("ride-20260503"), store.tracks.map { it.id })
            val fogCallsBeforeIngest = fogCalls.get()

            val record = TestRecord("rec-2", "Ride-20260503.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { rawGpsl0 }
            val finalTrack = store.ingestLocalTrack(record, trackStore)

            assertEquals("ride-20260503", finalTrack.id)
            assertEquals(0, etl.encodeCalls) // already GPSL0: reuse bytes untouched
            assertTrue(etl.lastEncoded == null)
            assertArrayEquals(rawGpsl0, etl.lastDecoded)
            assertEquals(1, etl.rasterCalls)
            assertEquals(1, etl.mergeCalls)
            assertEquals(false, etl.lastMergeIncrement) // existing track id in cloud -> no visit_count bump
            assertEquals(0, etl.classifyRegionsCalls)
            assertEquals(0, etl.classifyMvtCalls)
            assertEquals(fogCallsBeforeIngest + 1, fogCalls.get()) // ingest always fetches fresh fog unconditionally
            val ingestFogReq = engine.requests.last { it.url.encodedPath == "/api/fog" }
            assertNull("ingest fog refresh must not send If-None-Match", ingestFogReq.header("If-None-Match"))

            val bodyText = String(uploadBodies.single(), Charsets.ISO_8859_1)
            assertTrue(
                bodyText.contains("filename=\"ride-20260503.gpsl0\"\r\nContent-Type: application/octet-stream\r\n\r\nGPSL0-RAW-DATA\r\n"),
            )
            val metaHeader = "Content-Disposition: form-data; name=\"meta\"\r\n\r\n"
            val metaStart = bodyText.indexOf(metaHeader) + metaHeader.length
            val metaEnd = bodyText.indexOf("\r\n--", metaStart)
            val metaJsonSent = bodyText.substring(metaStart, metaEnd)
            assertFalse(metaJsonSent.contains("trackRegions"))
            assertFalse(metaJsonSent.contains("visitedRegions"))
            assertTrue(metaJsonSent.contains("\"tiles\":[]"))
            // gpsl0 cache uses raw source bytes
            assertArrayEquals(rawGpsl0, File(cacheDir, "tracks/ride-20260503.gpsl0").readBytes())
            // Upload clears etag from the earlier refresh
            assertNull(store.fogEtag)
            assertFalse(File(cacheDir, "fog.etag").exists())
            assertEquals(listOf("rec-2" to "ride-20260503"), trackStore.markUploadedCalls)
            // Region list untouched (bootstrap region 123 remains)
            assertEquals(listOf(123), store.visitedRegions.map { it.rid })
        }

    @Test
    fun ingestLocalTrack_emptyTrack_throwsAndLeavesNoSideEffects() =
        runBlocking {
            val engine = FakeEngine { _, _ -> error("no network expected") }
            val etl = FakeEtl().apply { points = emptyList() }
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)
            val record = TestRecord("rec-3", "Empty.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }
            val error =
                try {
                    store.ingestLocalTrack(record, trackStore)
                    throw AssertionError("expected CloudSyncError.EmptyTrack")
                } catch (e: CloudSyncError) {
                    e
                }
            assertTrue(error is CloudSyncError.EmptyTrack)
            assertEquals("轨迹中无有效坐标点", error.message)
            assertEquals(1, etl.decodeCalls)
            assertEquals(0, etl.encodeCalls)
            assertEquals(0, etl.rasterCalls)
            assertEquals(0, etl.mergeCalls)
            assertTrue(engine.requests.isEmpty())
            assertTrue(trackStore.markUploadedCalls.isEmpty())
            assertTrue(store.ingestingRecordIds.isEmpty())
            assertNull(store.activeIngestStage)
            assertFalse(File(cacheDir, "tracks").exists())
        }

    @Test
    fun ingestAllPending_continuesAfterFailureAndSummarizes() =
        runBlocking {
            clockMs = fixedNowMs
            val etl =
                FakeEtl().apply {
                    tiles = ByteArray(4) // no tile headers -> skip optional region classification
                    decodeError = { bytes ->
                        if (bytes.contentEquals(byteArrayOf(9))) CloudEtlException("bad etl") else null
                    }
                }
            val uploadCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, body ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, fgp1(), "application/octet-stream", mapOf("ETag" to "e"))
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/batch-upload" -> {
                            uploadCalls.incrementAndGet()
                            assertTrue(String(body, Charsets.ISO_8859_1).contains("filename=\"good.gpsl0\""))
                            val uploaded =
                                trackJson(id = "good", date = "2026-05-03", title = "T", source = "good.gpz")
                            val payload = """{"ok":true,"count":1,"tracks":[$uploaded]}"""
                            response(req, 200, payload)
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/meta" -> {
                            response(req, 200, """{"rows":[],"note":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}""")
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/tiles/version" -> {
                            response(req, 200, """{"version":"v1"}""")
                        }

                        req.method == "GET" && req.url.encodedPath.endsWith(".mvt") -> {
                            response(req, 200, "MVT")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)
            val bad = TestRecord("bad", "bad.gpz")
            val good = TestRecord("good", "good.gpz")
            val done = TestRecord("done", "done.gpz", uploadedTrackId = "remote-done")
            val trackStore =
                FakeTrackStore(listOf(bad, good, done)) { rec ->
                    if (rec.id == "bad") byteArrayOf(9) else byteArrayOf(1)
                }
            val result = store.ingestAllPending(trackStore)
            assertEquals(1, result.succeeded)
            assertEquals(1, result.failed)
            assertEquals("bad etl", result.lastError)
            assertEquals(1, uploadCalls.get()) // one request carried the one valid pending track
            assertEquals(listOf("good" to "good"), trackStore.markUploadedCalls)
            assertTrue(store.ingestingRecordIds.isEmpty())
            assertNull(store.activeIngestStage)
            assertEquals(1, store.tracks.size)
        }

    @Test
    fun ingestAllPending_uploadsAllPreparedTracksInOneBatchRequest() =
        runBlocking {
            clockMs = fixedNowMs
            val etl =
                FakeEtl().apply {
                    tiles = ByteArray(4) // no tile headers -> skip optional region classification
                }
            var batchBody = ""
            val engine =
                FakeEngine { req, body ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, fgp1(), "application/octet-stream", mapOf("ETag" to "e"))
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/batch-upload" -> {
                            batchBody = String(body, Charsets.ISO_8859_1)
                            val firstUploaded =
                                trackJson(
                                    id = "20260101",
                                    date = "2026-01-01",
                                    title = "2026-01-01",
                                    source = "20260101.gpz",
                                )
                            val secondUploaded =
                                trackJson(
                                    id = "20260102",
                                    date = "2026-01-02",
                                    title = "2026-01-02",
                                    source = "20260102.gpz",
                                )
                            val payload = """{"ok":true,"count":2,"tracks":[$firstUploaded,$secondUploaded]}"""
                            response(req, 200, payload)
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)
            val first = TestRecord("rec-1", "20260101.gpz")
            val second = TestRecord("rec-2", "20260102.gpz")
            val trackStore = FakeTrackStore(listOf(first, second)) { byteArrayOf(1) }

            val result = store.ingestAllPending(trackStore)

            assertEquals(2, result.succeeded)
            assertEquals(0, result.failed)
            assertNull(result.lastError)
            assertEquals(1, engine.countPathSuffix("/api/tracks/batch-upload"))
            assertEquals(0, engine.countPathSuffix("/api/tracks/upload"))
            assertEquals(1, engine.countPathSuffix("/api/fog"))
            assertEquals(2, etl.mergeCalls)
            assertEquals(2, Regex("name=\"gpsl0\"").findAll(batchBody).count())
            assertTrue(batchBody.contains("filename=\"20260101.gpsl0\""))
            assertTrue(batchBody.contains("filename=\"20260102.gpsl0\""))
            assertTrue(batchBody.contains("\"tracks\":["))
            assertEquals(listOf("rec-1" to "20260101", "rec-2" to "20260102"), trackStore.markUploadedCalls)
            assertEquals(listOf("20260102", "20260101"), store.tracks.map { it.id })
            assertTrue(store.ingestingRecordIds.isEmpty())
            assertNull(store.activeIngestStage)
        }

    // -----------------------------------------------------------------------
    // 3. querySpatial / track points / MVT tiles
    // -----------------------------------------------------------------------

    @Test
    fun querySpatial_postsNineZ15KeysAndParsesMatches() =
        runBlocking {
            var postedBody: ByteArray? = null
            val engine =
                FakeEngine { req, body ->
                    assertEquals("/api/query-spatial", req.url.encodedPath)
                    assertEquals("POST", req.method)
                    assertEquals("Bearer tok", req.header("Authorization"))
                    assertEquals("application/json", req.header("Content-Type"))
                    assertEquals("application/json", req.header("Accept"))
                    postedBody = body
                    response(
                        req,
                        200,
                        """{"matches":[{"trackId":"b","matchedPoints":4,"firstTs":20,"lastTs":30,"minDistanceM":12.5},{"trackId":"a","matchedPoints":2,"firstTs":10,"lastTs":15}]}""",
                    )
                }
            val store = newStore(engine, FakeEtl(), newCacheDir())
            val matches = store.querySpatial(31.2304, 121.4737, radiusTiles = 1)
            assertEquals(listOf("b", "a"), matches.map { it.trackId })
            assertEquals(4L, matches[0].matchedPoints)
            assertEquals(20L, matches[0].firstTs)
            assertEquals(
                """{"tileKeys":[1798255692,1798255693,1798255694,1798321228,1798321229,1798321230,1798386764,1798386765,1798386766]}""",
                String(postedBody!!, Charsets.UTF_8),
            )
            assertEquals(1, engine.requests.size)
        }

    @Test
    fun querySpatial_httpError_throwsWithIosMessage() =
        runBlocking {
            val engine = FakeEngine { req, _ -> response(req, 400, """{"error":"Invalid JSON body"}""") }
            val store = newStore(engine, FakeEtl(), newCacheDir())
            val e =
                try {
                    store.querySpatial(31.2304, 121.4737, 1)
                    throw AssertionError("expected http error")
                } catch (e: CloudSyncError.HttpError) {
                    e
                }
            assertEquals(400, e.code)
            assertEquals("云端请求失败 (HTTP 400): 空间查询失败", e.message)
        }

    @Test
    fun loadCloudTrackPoints_downloadsThenUsesDiskCache_andReports404() =
        runBlocking {
            val gpsl0Bytes = "GPSL0-POINTS".toByteArray()
            var notFound = false
            val engine =
                FakeEngine { req, _ ->
                    assertEquals("Bearer tok", req.header("Authorization"))
                    when (req.url.encodedPath) {
                        "/api/tracks/edge-1/gpsl0" -> {
                            if (notFound) {
                                response(req, 404, """{"error":"Track archive not found"}""")
                            } else {
                                response(req, 200, gpsl0Bytes, "application/octet-stream")
                            }
                        }

                        "/api/tracks/missingid/gpsl0" -> {
                            response(req, 404, """{"error":"Track archive not found"}""")
                        }

                        else -> {
                            error("unexpected ${req.url}")
                        }
                    }
                }
            val etl = FakeEtl()
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)

            val first = store.loadCloudTrackPoints("edge-1")
            assertEquals(etl.points, first)
            assertArrayEquals(gpsl0Bytes, etl.lastDecoded)
            assertEquals(1, engine.requests.size)
            assertArrayEquals(gpsl0Bytes, File(cacheDir, "tracks/edge-1.gpsl0").readBytes())

            // Second call served from disk cache with no network request
            val second = store.loadCloudTrackPoints("edge-1")
            assertEquals(etl.points, second)
            assertEquals(1, engine.requests.size)
            assertEquals(2, etl.decodeCalls)

            // sanitizeTrackIdForPath strips characters not in [A-Za-z0-9_.-]
            notFound = true
            val e =
                try {
                    store.loadCloudTrackPoints("missing/id")
                    throw AssertionError("expected http error")
                } catch (e: CloudSyncError.HttpError) {
                    e
                }
            assertEquals(404, e.code)
            assertEquals("云端请求失败 (HTTP 404): 下载轨迹详情失败", e.message)
            assertEquals(
                "/api/tracks/missingid/gpsl0",
                engine.requests
                    .last()
                    .url.encodedPath,
            )
        }

    @Test
    fun fetchRegionMvtTile_inFlightDedup_memoryDiskCache_204_andOfflineDiskHit() =
        runBlocking {
            val gate = CompletableDeferred<Unit>()
            val tileCalls = AtomicInteger(0)
            val versionCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    when {
                        req.url.encodedPath == "/api/regions/tiles/10/857/418.mvt" -> {
                            tileCalls.incrementAndGet()
                            gate.await()
                            response(req, 200, "MVT-857-418", "application/octet-stream")
                        }

                        req.url.encodedPath == "/api/regions/tiles/10/1/1.mvt" -> {
                            response(req, 204, ByteArray(0), "application/octet-stream")
                        }

                        req.url.encodedPath == "/api/regions/tiles/version" -> {
                            versionCalls.incrementAndGet()
                            response(req, 200, """{"version":"v1","uploaded":"2026-05-03T00:00:00Z"}""")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, FakeEtl(), cacheDir)
            assertNull(store.cachedRegionMvtTileSync(10, 857, 418))
            assertArrayEquals(ByteArray(0), store.cachedRegionMvtTileSync(10, 9999, 0)) // out of range -> empty array, not null
            assertNull(store.cachedRegionMvtTileSync(11, 0, 0)) // z clamped to 10, cold cache -> miss

            val d1 = async(Dispatchers.Default) { store.fetchRegionMvtTile(10, 857, 418) }
            val d2 = async(Dispatchers.Default) { store.fetchRegionMvtTile(10, 857, 418) }
            withTimeout(5_000) {
                while (tileCalls.get() == 0) yield()
            }
            delay(80)
            assertEquals("concurrent tile requests share one in-flight task", 1, tileCalls.get())
            gate.complete(Unit)
            assertArrayEquals("MVT-857-418".toByteArray(), d1.await())
            assertArrayEquals("MVT-857-418".toByteArray(), d2.await())
            assertEquals(1, tileCalls.get())
            assertEquals(1, versionCalls.get())
            assertArrayEquals("MVT-857-418".toByteArray(), store.cachedRegionMvtTileSync(10, 857, 418))
            assertArrayEquals("MVT-857-418".toByteArray(), File(cacheDir, "mvt/v1_10_857_418.mvt").readBytes())

            // Third call is served from memory
            assertArrayEquals("MVT-857-418".toByteArray(), store.fetchRegionMvtTile(10, 857, 418))
            assertEquals(1, tileCalls.get())

            // 204 -> cached empty tile on disk and in memory
            assertArrayEquals(ByteArray(0), store.fetchRegionMvtTile(10, 1, 1))
            assertNotNull(store.cachedRegionMvtTileSync(10, 1, 1))
            assertArrayEquals(ByteArray(0), store.cachedRegionMvtTileSync(10, 1, 1))
            assertTrue(File(cacheDir, "mvt/v1_10_1_1.mvt").exists())
            assertEquals(0L, File(cacheDir, "mvt/v1_10_1_1.mvt").length())

            // Out-of-range / negative coordinates never touch the network
            val before = engine.requests.size
            assertArrayEquals(ByteArray(0), store.fetchRegionMvtTile(10, 5000, 0))
            assertArrayEquals(ByteArray(0), store.fetchRegionMvtTile(10, -1, 0))
            assertEquals(before, engine.requests.size)

            // New store (cold memory) serves 10/857/418 from disk cache even when offline.
            val offlineEngine = FakeEngine { _, _ -> error("disk cache must satisfy tile request") }
            val offline = newStore(offlineEngine, FakeEtl(), cacheDir)
            assertArrayEquals("MVT-857-418".toByteArray(), offline.fetchRegionMvtTile(10, 857, 418))
            assertTrue(offlineEngine.requests.isEmpty())
            // 204 tile disk cache also restores the known-empty entry.
            assertArrayEquals(ByteArray(0), offline.fetchRegionMvtTile(10, 1, 1))
            assertTrue(offlineEngine.requests.isEmpty())
        }

    // -----------------------------------------------------------------------
    // Timeout vs cancellation
    // -----------------------------------------------------------------------

    @Test
    fun refreshFromCloud_bootstrapTimeout_setsSyncErrorAndStops() =
        runBlocking {
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/bootstrap" -> {
                            delay(10_000)
                            response(req, 200, bootstrapJson())
                        }

                        "/api/fog" -> {
                            error("fog must not be requested after bootstrap timeout")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val store =
                newStore(
                    engine,
                    FakeEtl(),
                    newCacheDir(),
                    timeouts = CloudSyncTimeouts(bootstrapMs = 60L),
                )
            val started = System.nanoTime()
            store.refreshFromCloud(null)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("timeout should complete quickly, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals("请求超时", store.syncError)
            assertFalse(store.isRefreshing)
            assertNull(store.stats)
            assertNull(store.lastSyncedAtMillis)
            assertEquals(1, engine.countMethodPath("GET", "/api/bootstrap"))
            assertEquals(0, engine.countMethodPath("GET", "/api/fog"))
        }

    @Test
    fun refreshFromCloud_fogTimeout_setsSyncErrorAfterBootstrap() =
        runBlocking {
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/bootstrap" -> {
                            response(req, 200, bootstrapJson())
                        }

                        "/api/fog" -> {
                            delay(10_000)
                            response(req, 200, fgp1(), "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val store =
                newStore(
                    engine,
                    FakeEtl(),
                    newCacheDir(),
                    timeouts = CloudSyncTimeouts(refreshFogMs = 60L),
                )
            val started = System.nanoTime()
            store.refreshFromCloud(null)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("timeout should complete quickly, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals("请求超时", store.syncError)
            assertFalse(store.isRefreshing)
            assertNotNull(store.stats)
            assertEquals(listOf("t1"), store.tracks.map { it.id })
            assertNull(store.lastSyncedAtMillis)
            assertTrue(store.fogBytes.isEmpty())
        }

    @Test
    fun refreshFromCloud_parentCancellationPropagatesWithoutSyncError() =
        runBlocking {
            val calls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    if (calls.getAndIncrement() == 0) delay(10_000)
                    response(req, 200, bootstrapJson())
                }
            val store = newStore(engine, FakeEtl(), newCacheDir())

            val outcome =
                withTimeoutOrNull(80L) {
                    store.refreshFromCloud(null)
                    "completed"
                }

            assertNull("outer cancellation must not be converted into a normal success", outcome)
            assertFalse(store.isRefreshing)
            assertNull("parent cancellation must not set syncError", store.syncError)
            assertNull(store.stats)
            // The refresh mutex must have been released: a subsequent refresh works.
            store.refreshFromCloud(null)
            assertNull(store.syncError)
            assertNotNull(store.stats)
        }

    // -----------------------------------------------------------------------
    // Optional region timeout during ingest must remain best-effort
    // -----------------------------------------------------------------------

    @Test
    fun ingestLocalTrack_optionalRegionMetaTimeout_stillUploads() =
        runBlocking {
            val freshFog = fgp1(tileCount = 1, totalCells = 5)
            val mergedFog = fgp1(tileCount = 2, totalCells = 50)
            val etl = FakeEtl().apply { merged = mergedFog }
            val uploadBodies = ArrayList<String>()
            val engine =
                FakeEngine { req, body ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, freshFog, "application/octet-stream")
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/meta" -> {
                            delay(10_000)
                            response(req, 200, """{"rows":[]}""")
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            uploadBodies.add(String(body, Charsets.ISO_8859_1))
                            response(
                                req,
                                200,
                                """{"ok":true,"track":${trackJson(
                                    id = "server-meta-timeout",
                                    date = "2026-05-03",
                                    title = "T",
                                    source = "Ride.gpz",
                                )}}""",
                            )
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val store =
                newStore(
                    engine,
                    etl,
                    newCacheDir(),
                    timeouts = CloudSyncTimeouts(regionsMetaMs = 60L),
                )
            val record = TestRecord("rec-meta-timeout", "Ride.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }

            val started = System.nanoTime()
            val finalTrack = store.ingestLocalTrack(record, trackStore)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("ingest should not wait for the full optional timeout, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals("server-meta-timeout", finalTrack.id)
            assertEquals(1, uploadBodies.size)
            assertFalse(uploadBodies.single().contains("trackRegions"))
            assertFalse(uploadBodies.single().contains("visitedRegions"))
            assertEquals(1, etl.mergeCalls)
            assertEquals(0, etl.classifyRegionsCalls)
            assertEquals(0, etl.classifyMvtCalls)
            assertEquals(listOf("rec-meta-timeout" to "server-meta-timeout"), trackStore.markUploadedCalls)
            assertArrayEquals(mergedFog, store.fogBytes)
            assertEquals(listOf("server-meta-timeout"), store.tracks.map { it.id })
            assertNull(store.activeIngestStage)
            assertTrue(store.ingestingRecordIds.isEmpty())
        }

    @Test
    @Suppress("ktlint:standard:max-line-length")
    fun ingestLocalTrack_mvtVersionTimeout_isBestEffortAndUploads() =
        runBlocking {
            val freshFog = fgp1(tileCount = 1, totalCells = 5)
            val mergedFog = fgp1(tileCount = 2, totalCells = 50)
            val etl = FakeEtl().apply { merged = mergedFog }
            val metaJson = """{"rows":[[123,3,null,0,0,1210.4,1,"CN","浦东新区","Pudong",121.4,31.0,121.9,31.4]],"note":"regions-meta-cache-must-exceed-sixty-four-bytes-xxxxxxxx"}"""
            val versionCalls = AtomicInteger(0)
            val uploadCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, freshFog, "application/octet-stream")
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/meta" -> {
                            response(req, 200, metaJson)
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/tiles/version" -> {
                            versionCalls.incrementAndGet()
                            delay(10_000)
                            response(req, 200, """{"version":"never"}""")
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/regions/tiles/10/857/418.mvt" -> {
                            response(req, 204, ByteArray(0), "application/octet-stream")
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            uploadCalls.incrementAndGet()
                            response(
                                req,
                                200,
                                """{"ok":true,"track":${trackJson(
                                    id = "server-version-timeout",
                                    date = "2026-05-03",
                                    title = "T",
                                    source = "Ride.gpz",
                                )}}""",
                            )
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val store =
                newStore(
                    engine,
                    etl,
                    newCacheDir(),
                    timeouts = CloudSyncTimeouts(regionsMetaMs = 500L, mvtVersionMs = 60L, regionTileMs = 500L),
                )
            val record = TestRecord("rec-version-timeout", "Ride.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }

            val started = System.nanoTime()
            val finalTrack = store.ingestLocalTrack(record, trackStore)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("optional version timeouts must not block upload indefinitely, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals("server-version-timeout", finalTrack.id)
            assertEquals(1, uploadCalls.get())
            assertTrue("version endpoint should have timed out at least once", versionCalls.get() >= 1)
            assertEquals(0, etl.classifyRegionsCalls)
            assertEquals(listOf("rec-version-timeout" to "server-version-timeout"), trackStore.markUploadedCalls)
            assertArrayEquals(mergedFog, store.fogBytes)
            assertEquals(listOf("server-version-timeout"), store.tracks.map { it.id })
            assertNull(store.activeIngestStage)
            assertTrue(store.ingestingRecordIds.isEmpty())
        }

    @Test
    fun ingestAllPending_uploadTimeoutCountsWholeBatchAsFailed() =
        runBlocking {
            val uploadCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, fgp1(), "application/octet-stream")
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/batch-upload" -> {
                            uploadCalls.incrementAndGet()
                            delay(10_000)
                            response(req, 200, """{"ok":true,"tracks":[]}""")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val etl = FakeEtl().apply { tiles = ByteArray(4) } // no tile headers -> skip optional region classification
            val store =
                newStore(
                    engine,
                    etl,
                    newCacheDir(),
                    timeouts = CloudSyncTimeouts(uploadMs = 80L),
                )
            val bad = TestRecord("bad", "bad.gpz")
            val good = TestRecord("good", "good.gpz")
            val trackStore = FakeTrackStore(listOf(bad, good)) { ByteArray(0) }

            val started = System.nanoTime()
            val result = store.ingestAllPending(trackStore)
            val elapsedMs = (System.nanoTime() - started) / 1_000_000L

            assertTrue("timed-out upload should not stall the batch, took ${elapsedMs}ms", elapsedMs < 3_000L)
            assertEquals(0, result.succeeded)
            assertEquals(2, result.failed)
            assertEquals("请求超时", result.lastError)
            assertEquals(1, uploadCalls.get())
            assertTrue(trackStore.markUploadedCalls.isEmpty())
            assertTrue(store.tracks.isEmpty())
            assertNull(store.activeIngestStage)
            assertTrue(store.ingestingRecordIds.isEmpty())
        }

    // -----------------------------------------------------------------------
    // MVT version persistence / server change
    // -----------------------------------------------------------------------

    @Test
    fun mvtVersionPersisted_coldStartOfflineFindsNonV1_andClearResets() =
        runBlocking {
            var version = "v2026-12/qa"
            var payload = "MVT-NONV1".toByteArray()
            val versionCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/regions/tiles/version" -> {
                            versionCalls.incrementAndGet()
                            response(req, 200, """{"version":"$version"}""")
                        }

                        "/api/regions/tiles/10/857/418.mvt" -> {
                            response(req, 200, payload, "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, FakeEtl(), cacheDir)
            assertArrayEquals(payload, store.fetchRegionMvtTile(10, 857, 418))
            assertEquals("v2026-12_qa", File(cacheDir, "mvt/version.txt").readText())
            assertEquals("https://host.example", File(cacheDir, "mvt/server.txt").readText())
            assertArrayEquals(payload, File(cacheDir, "mvt/v2026-12_qa_10_857_418.mvt").readBytes())

            val offlineEngine = FakeEngine { _, _ -> error("offline cold start must not hit network") }
            val offline = newStore(offlineEngine, FakeEtl(), cacheDir)
            assertArrayEquals(payload, offline.fetchRegionMvtTile(10, 857, 418))
            assertTrue(offlineEngine.requests.isEmpty())

            // Even without version.txt, the tile suffix locates a cached non-v1 tile offline.
            assertTrue(File(cacheDir, "mvt/version.txt").delete())
            val offlineNoVersion = newStore(offlineEngine, FakeEtl(), cacheDir)
            assertArrayEquals(payload, offlineNoVersion.fetchRegionMvtTile(10, 857, 418))
            assertTrue(offlineEngine.requests.isEmpty())

            // Clearing drops persisted version/server markers, disk tiles and the in-memory version.
            store.clearOfflineCache()
            assertFalse(File(cacheDir, "mvt/version.txt").exists())
            assertFalse(File(cacheDir, "mvt/server.txt").exists())
            assertFalse(File(cacheDir, "mvt/v2026-12_qa_10_857_418.mvt").exists())

            version = "v2027-01"
            payload = "MVT-NEW".toByteArray()
            assertArrayEquals(payload, store.fetchRegionMvtTile(10, 857, 418))
            assertEquals("v2027-01", File(cacheDir, "mvt/version.txt").readText())
            assertEquals(2, versionCalls.get())
            assertArrayEquals(payload, File(cacheDir, "mvt/v2027-01_10_857_418.mvt").readBytes())
        }

    @Test
    fun mvtCache_serverChangeClearsPreviousServerCache() =
        runBlocking {
            val engineA =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/regions/tiles/version" -> {
                            response(req, 200, """{"version":"vA"}""")
                        }

                        "/api/regions/tiles/10/857/418.mvt" -> {
                            response(req, 200, "A-TILE", "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val storeA = newStore(engineA, FakeEtl(), cacheDir)
            assertArrayEquals("A-TILE".toByteArray(), storeA.fetchRegionMvtTile(10, 857, 418))
            assertTrue(File(cacheDir, "mvt/version.txt").exists())
            assertTrue(File(cacheDir, "mvt/server.txt").exists())

            val engineB =
                FakeEngine { req, _ ->
                    assertEquals("other.example", req.url.host)
                    when (req.url.encodedPath) {
                        "/api/regions/tiles/version" -> {
                            response(req, 200, """{"version":"vB"}""")
                        }

                        "/api/regions/tiles/10/857/418.mvt" -> {
                            response(req, 204, ByteArray(0), "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val storeB =
                newStore(
                    engineB,
                    FakeEtl(),
                    cacheDir,
                    auth = newAuth(engineB, validCredentials(url = "https://other.example")),
                )
            // The constructor detects the server mismatch and drops old MVT version/disk data.
            assertFalse(File(cacheDir, "mvt/version.txt").exists())
            assertFalse(File(cacheDir, "mvt/vA_10_857_418.mvt").exists())

            assertArrayEquals(ByteArray(0), storeB.fetchRegionMvtTile(10, 857, 418))
            assertTrue(engineB.requests.any { it.url.host == "other.example" && it.url.encodedPath == "/api/regions/tiles/version" })
            assertEquals("vB", File(cacheDir, "mvt/version.txt").readText())
            assertEquals("https://other.example", File(cacheDir, "mvt/server.txt").readText())
        }

    // -----------------------------------------------------------------------
    // Refresh/ingest serialization
    // -----------------------------------------------------------------------

    @Test
    fun refreshAndIngest_areSerialized_soRefreshWaitsForIngestCommit() =
        runBlocking {
            val freshFog = fgp1(tileCount = 1, totalCells = 5)
            val mergedFog = fgp1(tileCount = 2, totalCells = 50)
            val serverAfterFog = fgp1(tileCount = 3, totalCells = 90)
            val uploadGate = CompletableDeferred<Unit>()
            val fogCalls = AtomicInteger(0)
            val bootstrapCalls = AtomicInteger(0)
            val events = CopyOnWriteArrayList<String>()
            val engine =
                FakeEngine { req, _ ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            val n = fogCalls.incrementAndGet()
                            events.add("fog-$n")
                            if (n == 1) {
                                response(req, 200, freshFog, "application/octet-stream")
                            } else {
                                response(req, 200, serverAfterFog, "application/octet-stream", mapOf("ETag" to "etag-after"))
                            }
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            events.add("upload-start")
                            uploadGate.await()
                            events.add("upload-end")
                            response(
                                req,
                                200,
                                """{"ok":true,"track":${trackJson(
                                    id = "server-ingest",
                                    date = "2026-05-03",
                                    title = "T",
                                    source = "Ride.gpz",
                                )}}""",
                            )
                        }

                        req.method == "GET" && req.url.encodedPath == "/api/bootstrap" -> {
                            bootstrapCalls.incrementAndGet()
                            events.add("bootstrap")
                            response(
                                req,
                                200,
                                bootstrapJson(
                                    tracksJson = trackJson(id = "server-ingest", date = "2026-05-03", title = "T", source = "Ride.gpz"),
                                    regionsJson = "",
                                ),
                            )
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val etl =
                FakeEtl().apply {
                    tiles = ByteArray(4)
                    merged = mergedFog
                }
            val store = newStore(engine, etl, newCacheDir())
            val record = TestRecord("rec-serial", "Ride.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }

            val ingestJob = async(Dispatchers.Default) { store.ingestLocalTrack(record, trackStore) }
            withTimeout(5_000L) {
                while (!events.contains("upload-start")) delay(5)
            }
            val refreshJob = async(Dispatchers.Default) { store.refreshFromCloud(null) }
            delay(100)
            assertEquals("refresh must wait while ingest holds the shared cloud-state commit lock", 0, bootstrapCalls.get())

            uploadGate.complete(Unit)
            assertEquals("server-ingest", ingestJob.await().id)
            refreshJob.await()

            assertEquals(listOf("fog-1", "upload-start", "upload-end", "bootstrap", "fog-2"), events.toList())
            assertEquals(1, bootstrapCalls.get())
            assertNull(store.syncError)
            assertFalse(store.isRefreshing)
            assertEquals(listOf("server-ingest"), store.tracks.map { it.id })
            assertArrayEquals(serverAfterFog, store.fogBytes)
            assertTrue(store.ingestingRecordIds.isEmpty())
            assertNull(store.activeIngestStage)
        }

    // -----------------------------------------------------------------------
    // clearOfflineCache epoch guards
    // -----------------------------------------------------------------------

    @Test
    fun clearOfflineCache_duringRefresh_discardsLateBootstrap() =
        runBlocking {
            val bootstrapStarted = CompletableDeferred<Unit>()
            val releaseBootstrap = CompletableDeferred<Unit>()
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/bootstrap" -> {
                            bootstrapStarted.complete(Unit)
                            releaseBootstrap.await()
                            response(req, 200, bootstrapJson())
                        }

                        "/api/fog" -> {
                            error("stale refresh must not fetch fog after a cache clear")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, FakeEtl(), cacheDir)
            val refreshJob = async(Dispatchers.Default) { store.refreshFromCloud(null) }
            withTimeout(5_000L) { bootstrapStarted.await() }

            store.clearOfflineCache()
            releaseBootstrap.complete(Unit)
            refreshJob.await()

            assertNull("late bootstrap must not resurrect stats", store.stats)
            assertTrue(store.tracks.isEmpty())
            assertTrue(store.visitedRegions.isEmpty())
            assertTrue(store.fogBytes.isEmpty())
            assertNull(store.lastSyncedAtMillis)
            assertNull(store.syncError)
            assertFalse(store.isRefreshing)
            assertFalse(File(cacheDir, "bootstrap.json").exists())
            assertFalse(File(cacheDir, "global-fog.bin").exists())
            assertFalse(File(cacheDir, "mvt").exists())
            assertEquals(0, engine.countMethodPath("GET", "/api/fog"))
        }

    @Test
    fun clearOfflineCache_duringRefreshFailure_doesNotSetSyncError() =
        runBlocking {
            val bootstrapStarted = CompletableDeferred<Unit>()
            val releaseBootstrap = CompletableDeferred<Unit>()
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/bootstrap" -> {
                            bootstrapStarted.complete(Unit)
                            releaseBootstrap.await()
                            response(req, 500, """{"error":"stale failure"}""")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val store = newStore(engine, FakeEtl(), newCacheDir())
            val refreshJob = async(Dispatchers.Default) { store.refreshFromCloud(null) }
            withTimeout(5_000L) { bootstrapStarted.await() }

            store.clearOfflineCache()
            releaseBootstrap.complete(Unit)
            refreshJob.await()

            assertNull("stale error must not overwrite cleared syncError", store.syncError)
            assertNull(store.stats)
            assertFalse(store.isRefreshing)
        }

    @Test
    fun clearOfflineCache_duringIngestUpload_discardsLateCommit() =
        runBlocking {
            val uploadStarted = CompletableDeferred<Unit>()
            val releaseUpload = CompletableDeferred<Unit>()
            val engine =
                FakeEngine { req, _ ->
                    when {
                        req.method == "GET" && req.url.encodedPath == "/api/fog" -> {
                            response(req, 200, fgp1(tileCount = 1, totalCells = 5), "application/octet-stream")
                        }

                        req.method == "POST" && req.url.encodedPath == "/api/tracks/upload" -> {
                            uploadStarted.complete(Unit)
                            releaseUpload.await()
                            response(
                                req,
                                200,
                                """{"ok":true,"track":${trackJson(
                                    id = "server-stale",
                                    date = "2026-05-03",
                                    title = "Stale",
                                    source = "Ride.gpz",
                                )}}""",
                            )
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val etl = FakeEtl().apply { tiles = ByteArray(4) }
            val cacheDir = newCacheDir()
            val store = newStore(engine, etl, cacheDir)
            val record = TestRecord("rec-stale", "Ride.gpz")
            val trackStore = FakeTrackStore(listOf(record)) { ByteArray(0) }
            val ingestJob =
                async(Dispatchers.Default) {
                    runCatching { store.ingestLocalTrack(record, trackStore) }
                }
            withTimeout(5_000L) { uploadStarted.await() }

            store.clearOfflineCache()
            releaseUpload.complete(Unit)
            val outcome = ingestJob.await()

            assertTrue("stale ingest must be discarded, got $outcome", outcome.isFailure)
            assertTrue(store.tracks.isEmpty())
            assertNull(store.stats)
            assertTrue(store.visitedRegions.isEmpty())
            assertTrue(store.fogBytes.isEmpty())
            assertNull(store.lastSyncedAtMillis)
            assertNull(store.activeIngestStage)
            assertTrue(store.ingestingRecordIds.isEmpty())
            assertTrue("local uploaded marker must not be set after clear", trackStore.markUploadedCalls.isEmpty())
            assertFalse(File(cacheDir, "tracks/server-stale.gpsl0").exists())
            assertFalse(File(cacheDir, "bootstrap.json").exists())
            assertFalse(File(cacheDir, "global-fog.bin").exists())
            assertFalse(File(cacheDir, "mvt").exists())
        }

    @Test
    fun clearOfflineCache_duringMvtFetch_discardsLateTileWrite() =
        runBlocking {
            val tileStarted = CompletableDeferred<Unit>()
            val releaseTile = CompletableDeferred<Unit>()
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/regions/tiles/version" -> {
                            response(req, 200, """{"version":"v-stale"}""")
                        }

                        "/api/regions/tiles/10/857/418.mvt" -> {
                            tileStarted.complete(Unit)
                            releaseTile.await()
                            response(req, 200, "STALE-TILE", "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            val store = newStore(engine, FakeEtl(), cacheDir)
            val fetchJob = async(Dispatchers.Default) { store.fetchRegionMvtTile(10, 857, 418) }
            withTimeout(5_000L) { tileStarted.await() }

            store.clearOfflineCache()
            releaseTile.complete(Unit)
            val result = fetchJob.await()

            assertTrue("stale MVT result must be discarded", result.isEmpty())
            assertNull(store.cachedRegionMvtTileSync(10, 857, 418))
            assertFalse(File(cacheDir, "mvt").exists())
            assertFalse(File(cacheDir, "mvt/version.txt").exists())
            assertFalse(File(cacheDir, "mvt/server.txt").exists())
        }

    @Test
    fun mvtDiskFallbackScanIsDisabledOnceVersionIsKnown() =
        runBlocking {
            val versionCalls = AtomicInteger(0)
            val staleKeyTileCalls = AtomicInteger(0)
            val engine =
                FakeEngine { req, _ ->
                    when (req.url.encodedPath) {
                        "/api/regions/tiles/version" -> {
                            versionCalls.incrementAndGet()
                            response(req, 200, """{"version":"v2"}""")
                        }

                        "/api/regions/tiles/10/1/1.mvt" -> {
                            response(req, 204, ByteArray(0), "application/octet-stream")
                        }

                        "/api/regions/tiles/10/857/418.mvt" -> {
                            staleKeyTileCalls.incrementAndGet()
                            response(req, 200, "FRESH-V2", "application/octet-stream")
                        }

                        else -> {
                            error("unexpected ${req.method} ${req.url}")
                        }
                    }
                }
            val cacheDir = newCacheDir()
            File(cacheDir, "mvt").mkdirs()
            File(cacheDir, "mvt/v1_10_857_418.mvt").writeBytes("STALE-V1".toByteArray())
            val store = newStore(engine, FakeEtl(), cacheDir)

            // Establish the known version using a tile that has no conflicting old version file.
            assertArrayEquals(ByteArray(0), store.fetchRegionMvtTile(10, 1, 1))
            assertEquals(1, versionCalls.get())
            // The stale v1 file must not satisfy a v2 cache lookup.
            assertArrayEquals("FRESH-V2".toByteArray(), store.fetchRegionMvtTile(10, 857, 418))
            assertEquals(1, staleKeyTileCalls.get())
            assertEquals(1, versionCalls.get())
            assertArrayEquals("FRESH-V2".toByteArray(), File(cacheDir, "mvt/v2_10_857_418.mvt").readBytes())
        }
}
