package moe.mgt.traceveil.core.epo

import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpServer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.OkHttpClient
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayOutputStream
import java.io.File
import java.net.InetSocketAddress
import java.util.Collections
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * EpoCacheManager 单测：用 JDK 内置 `com.sun.net.httpserver.HttpServer` 模拟
 * `/api/epo/manifest` 与 `/api/epo`，覆盖下载、落盘、冷却、ETag(generatedAt/bytes) 对齐、
 * 字节数不匹配重取、失败语义与并发。
 */
class EpoCacheManagerTest {
    @Rule
    @JvmField
    val tmp = TemporaryFolder()

    // ------------------------------------------------------ fake server

    private class FakeEpoServer {
        private val server: HttpServer = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        private val executor = Executors.newCachedThreadPool()
        val manifestHits = AtomicInteger()
        val dataHits = AtomicInteger()
        private val seenHeaders = ConcurrentHashMap<String, MutableList<String>>()

        @Volatile
        var manifestHandler: () -> Pair<Int, String> = { 500 to "unset" }

        @Volatile
        var dataHandler: () -> Pair<Int, ByteArray> = { 500 to ByteArray(0) }

        val baseUrl: String get() = "http://127.0.0.1:${server.address.port}"
        val manifestUrl: String get() = "$baseUrl/api/epo/manifest"
        val dataUrl: String get() = "$baseUrl/api/epo"

        init {
            server.executor = executor
            server.createContext("/api/epo/manifest") { ex -> handle(ex, manifestHits, "manifest") }
            server.createContext("/api/epo") { ex -> handle(ex, dataHits, "data") }
        }

        private fun handle(
            ex: HttpExchange,
            counter: AtomicInteger,
            kind: String,
        ) {
            counter.incrementAndGet()
            for ((k, v) in ex.requestHeaders) {
                seenHeaders.computeIfAbsent("$kind:$k") { Collections.synchronizedList(ArrayList()) }.addAll(v)
            }
            val (status, body) = if (kind == "manifest") manifestHandler() else dataHandler()
            val bytes: ByteArray =
                when (body) {
                    is ByteArray -> body
                    is String -> body.toByteArray(Charsets.UTF_8)
                    else -> ByteArray(0)
                }
            ex.responseHeaders.add("Content-Type", if (kind == "manifest") "application/json" else "application/octet-stream")
            if (bytes.isEmpty()) {
                ex.sendResponseHeaders(status, -1)
                ex.close()
            } else {
                ex.sendResponseHeaders(status, bytes.size.toLong())
                ex.responseBody.use { it.write(bytes) }
            }
        }

        fun headerValues(
            kind: String,
            name: String,
        ): List<String> =
            seenHeaders.entries
                .firstOrNull { it.key.startsWith("$kind:") && it.key.removePrefix("$kind:").equals(name, ignoreCase = true) }
                ?.value
                ?.toList() ?: emptyList()

        fun start() {
            server.start()
        }

        fun stop() {
            server.stop(0)
            executor.shutdownNow()
        }
    }

    private fun <T> withServer(block: (FakeEpoServer) -> T): T {
        val server = FakeEpoServer()
        server.start()
        try {
            return block(server)
        } finally {
            server.stop()
        }
    }

    // ------------------------------------------------------ helpers

    private fun concat(vararg arrays: ByteArray): ByteArray {
        val out = ByteArrayOutputStream(arrays.sumOf { it.size })
        for (a in arrays) out.write(a)
        return out.toByteArray()
    }

    private fun makeRecord(
        svid: Int,
        hour: Int,
        seed: Int,
    ): ByteArray {
        val rec = ByteArray(72)
        val body = ByteArray(64) { ((it * 29 + seed * 13 + 7) and 0xFF).toByte() }
        val w0 = ((svid and 0xFF) shl 24) or (hour and 0x00FFFFFF)
        EpoCodec.writeU32LE(rec, 0, w0)
        body.copyInto(rec, 4)
        var xor = 0
        for (w in 0 until 17) xor = xor xor EpoCodec.readU32LE(rec, w * 4)
        EpoCodec.writeU32LE(rec, 68, xor)
        return rec
    }

    private fun bundleData(
        count: Int,
        hourBase: Int = 1000,
        seed: Int = 1,
    ): ByteArray {
        val recs = (0 until count).map { i -> makeRecord(1 + (i % 32), hourBase + i, seed + i) }
        return concat(*recs.toTypedArray())
    }

    private fun manifestFor(
        generatedAt: String,
        data: ByteArray,
        validUntil: String? = "2027-01-02T00:00:00.000Z",
    ): EpoManifest =
        EpoManifest(
            generatedAt = generatedAt,
            bytes = data.size,
            records = data.size / 72,
            files = 1,
            validUntil = validUntil,
            sources =
                listOf(
                    EpoManifestSource(
                        name = "EPO_GR_3_1.DAT",
                        url = "http://example.invalid/EPO_GR_3_1.DAT",
                        etag = "\"etag\"",
                        offset = 0,
                        bytes = data.size,
                        records = data.size / 72,
                        sha256 = "00",
                    ),
                ),
        )

    private fun manifestJson(manifest: EpoManifest): String = EpoJson.encodeToString(EpoManifest.serializer(), manifest)

    private fun newManager(
        server: FakeEpoServer?,
        cacheDir: File,
        clock: LongArray,
        manifestUrl: String = server!!.manifestUrl,
        dataUrl: String = server!!.dataUrl,
    ): EpoCacheManager =
        EpoCacheManager(
            cacheDir = cacheDir,
            client = OkHttpClient(),
            manifestUrl = manifestUrl,
            dataUrl = dataUrl,
            clockMs = { clock[0] },
        )

    private fun readMetaFetchedAt(cacheDir: File): Long {
        val text = File(cacheDir, "epo_meta.json").readText(Charsets.UTF_8)
        return Json
            .parseToJsonElement(text)
            .jsonObject["fetchedAt"]!!
            .jsonPrimitive.content
            .toLong()
    }

    private fun expectEpo(block: suspend () -> Unit): EpoError {
        try {
            runBlocking { block() }
        } catch (e: EpoError) {
            return e
        }
        fail("expected EpoError but nothing was thrown")
        throw AssertionError()
    }

    // ------------------------------------------------------ tests

    @Test
    fun fetchAndCacheDownloadsPersistsAndUpdatesFlow() {
        withServer { server ->
            val data = bundleData(4)
            val manifest = manifestFor("2026-12-18T18:00:18.852Z", data)
            val rawManifest = manifestJson(manifest)
            server.manifestHandler = { 200 to rawManifest }
            server.dataHandler = { 200 to data }

            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_766_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)
            assertNull(mgr.cached.value)
            assertNull(mgr.cache.value)
            assertNull(mgr.loadCached())
            assertEquals(0, server.manifestHits.get())

            val bundle = runBlocking { mgr.fetchAndCache() }
            assertArrayEquals(data, bundle.data)
            assertEquals(manifest, bundle.manifest)
            assertEquals(clock[0], bundle.fetchedAt)
            assertSame(bundle, mgr.cached.value)
            assertSame(bundle, mgr.cache.value)

            // 落盘文件（目录 filesDir/epo 下与 iOS 同名）
            assertEquals(72 * 4, File(cacheDir, "epo_bundle.bin").length().toInt())
            assertArrayEquals(data, File(cacheDir, "epo_bundle.bin").readBytes())
            assertEquals(rawManifest, File(cacheDir, "epo_manifest.json").readText(Charsets.UTF_8))
            assertEquals(clock[0], readMetaFetchedAt(cacheDir))
            assertEquals(
                setOf("epo_bundle.bin", "epo_manifest.json", "epo_meta.json"),
                cacheDir.listFiles()!!.map { it.name }.toSet(),
            )

            val loaded = mgr.loadCached()!!
            assertArrayEquals(data, loaded.data)
            assertEquals(manifest, loaded.manifest)
            assertEquals(clock[0], loaded.fetchedAt)

            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            assertEquals(listOf("no-cache"), server.headerValues("manifest", "Cache-Control"))
            assertEquals(listOf("no-cache"), server.headerValues("data", "Cache-Control"))
        }
    }

    @Test
    fun loadCachedHandlesMissingCorruptFilesAndFetchedAtFallbacks() {
        withServer { server ->
            val data = bundleData(3)
            val generatedAt = "2026-12-18T18:00:18.852Z"
            val manifest = manifestFor(generatedAt, data)
            server.manifestHandler = { 200 to manifestJson(manifest) }
            server.dataHandler = { 200 to data }

            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_766_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)
            assertNull("missing dir", mgr.loadCached())

            runBlocking { mgr.fetchAndCache() }
            assertNotNull(mgr.loadCached())

            // meta 缺失 → 回退 manifest.generatedAt
            val metaFile = File(cacheDir, "epo_meta.json")
            val savedMeta = metaFile.readText()
            assertTrue(metaFile.delete())
            val expectedFromIso =
                java.time.Instant
                    .parse(generatedAt)
                    .toEpochMilli()
            assertEquals(expectedFromIso, mgr.loadCached()!!.fetchedAt)

            // meta 损坏 → 同样回退
            metaFile.writeText("{oops")
            assertEquals(expectedFromIso, mgr.loadCached()!!.fetchedAt)

            // meta 为 Swift JSONEncoder 默认 Date 编码（2001-01-01 参考秒 Double）→ 兼容换算
            metaFile.writeText("{\"fetchedAt\":784000000.0}")
            assertEquals(((784000000.0 + 978_307_200.0) * 1000.0).toLong(), mgr.loadCached()!!.fetchedAt)

            // 恢复自有 meta 格式
            metaFile.writeText(savedMeta)
            assertEquals(clock[0], mgr.loadCached()!!.fetchedAt)

            // manifest 无小数秒也能解析 generatedAt
            val manifestFile = File(cacheDir, "epo_manifest.json")
            val savedManifest = manifestFile.readText()
            manifestFile.writeText(
                """{"generatedAt":"2026-12-18T18:00:18Z","bytes":216,"records":3,"files":1,"sources":[]}""",
            )
            metaFile.delete()
            val tolerant = mgr.loadCached()!!
            assertEquals("2026-12-18T18:00:18Z", tolerant.manifest.generatedAt)
            assertEquals(
                java.time.Instant
                    .parse("2026-12-18T18:00:18Z")
                    .toEpochMilli(),
                tolerant.fetchedAt,
            )
            assertNull(tolerant.manifest.validUntil)
            assertEquals(0, tolerant.manifest.sources.size)

            // 未知字段 + 缺失可选字段 + null validUntil：容错解码
            manifestFile.writeText(
                """
                {"generatedAt":"2026-12-18T18:00:18.852Z","bytes":216,"records":3,"files":2,
                 "validUntil":null,"extraTop":{"a":1},
                 "sources":[{"name":"EPO_GR_3_1.DAT","offset":0,"bytes":144,"records":2,"extraSource":true},
                            {"name":"EPO_GAL_7.DAT","url":null,"etag":null,"offset":144,"bytes":72,"records":1,"sha256":null}]}
                """.trimIndent(),
            )
            val tolerant2 = mgr.loadCached()!!
            assertEquals(2, tolerant2.manifest.files)
            assertNull(tolerant2.manifest.validUntil)
            assertEquals(2, tolerant2.manifest.sources.size)
            assertEquals("EPO_GAL_7.DAT", tolerant2.manifest.sources[1].name)
            assertNull(tolerant2.manifest.sources[1].url)
            assertEquals(144, tolerant2.manifest.sources[1].offset)

            // generatedAt 无法解析且无 meta → 0（对应 Date.distantPast）
            manifestFile.writeText("""{"generatedAt":"not-a-date","bytes":216,"records":3,"files":1,"sources":[]}""")
            assertEquals(0L, mgr.loadCached()!!.fetchedAt)

            // manifest 损坏 / data 缺失 → null
            manifestFile.writeText("not json")
            assertNull(mgr.loadCached())
            manifestFile.writeText(savedManifest)
            assertNotNull(mgr.loadCached())
            assertTrue(File(cacheDir, "epo_bundle.bin").delete())
            assertNull(mgr.loadCached())
        }
    }

    @Test
    fun refreshIfStaleDownloadsThenSkipsInCooldownAndDetectsRollover() {
        withServer { server ->
            val data1 = bundleData(3, hourBase = 1000, seed = 1)
            val gen1 = "2026-12-18T18:00:18.852Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen1, data1)) }
            server.dataHandler = { 200 to data1 }

            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)

            // 首次：无缓存 → 下载
            val first = runBlocking { mgr.refreshIfStale() }
            assertTrue(first is EpoCacheManager.RefreshOutcome.Downloaded)
            first as EpoCacheManager.RefreshOutcome.Downloaded
            assertArrayEquals(data1, first.bundle.data)
            assertEquals(gen1, first.bundle.manifest.generatedAt)
            assertEquals(clock[0], first.bundle.fetchedAt)
            assertSame(first.bundle, mgr.cached.value)
            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())

            // 冷却期内（< 900 s）→ SkippedCooldown，无任何 HTTP 请求
            clock[0] += 899_999
            val skipped = runBlocking { mgr.refreshIfStale() }
            assertTrue(skipped is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            skipped as EpoCacheManager.RefreshOutcome.SkippedCooldown
            assertNotNull(skipped.bundle)
            assertArrayEquals(data1, skipped.bundle!!.data)
            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())

            // 恰好 900 s（冷却边界）→ 只拉 manifest，内容未变 → AlreadyUpToDate，不重下数据
            clock[0] += 1
            val upToDate = runBlocking { mgr.refreshIfStale() }
            assertTrue(upToDate is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            upToDate as EpoCacheManager.RefreshOutcome.AlreadyUpToDate
            assertArrayEquals(data1, upToDate.bundle.data)
            assertEquals(gen1, upToDate.bundle.manifest.generatedAt)
            assertEquals(clock[0], upToDate.bundle.fetchedAt)
            assertSame(upToDate.bundle, mgr.cached.value)
            assertEquals(2, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            assertEquals(clock[0], readMetaFetchedAt(cacheDir))
            // data 与 raw manifest 文件未被重写/损坏
            assertArrayEquals(data1, File(cacheDir, "epo_bundle.bin").readBytes())
            assertEquals(manifestJson(manifestFor(gen1, data1)), File(cacheDir, "epo_manifest.json").readText())

            // 服务端滚动：新 generatedAt + 新 data
            val data2 = bundleData(5, hourBase = 5000, seed = 9)
            val gen2 = "2026-12-18T19:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen2, data2)) }
            server.dataHandler = { 200 to data2 }

            // 冷却期内即使服务端已更新也不会检查
            clock[0] += 10_000
            val stillSkipped = runBlocking { mgr.refreshIfStale() }
            assertTrue(stillSkipped is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertEquals(2, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())

            // 冷却到期 → 下载新 bundle 并更新
            clock[0] += 900_000
            val second = runBlocking { mgr.refreshIfStale() }
            assertTrue(second is EpoCacheManager.RefreshOutcome.Downloaded)
            second as EpoCacheManager.RefreshOutcome.Downloaded
            assertArrayEquals(data2, second.bundle.data)
            assertEquals(gen2, second.bundle.manifest.generatedAt)
            assertEquals(clock[0], second.bundle.fetchedAt)
            assertSame(second.bundle, mgr.cached.value)
            assertEquals(3, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())
            assertArrayEquals(data2, mgr.loadCached()!!.data)
            assertEquals(clock[0], mgr.loadCached()!!.fetchedAt)
            assertEquals(manifestJson(manifestFor(gen2, data2)), File(cacheDir, "epo_manifest.json").readText())
        }
    }

    @Test
    fun refreshOnlyChecksWhenGeneratedAtOrBytesChanged() {
        withServer { server ->
            val data = bundleData(3)
            val gen = "2026-12-18T18:00:18.852Z"
            val clock = longArrayOf(1_800_000_000_000L)
            val cacheDir = File(tmp.root, "epo")
            val mgr = newManager(server, cacheDir, clock)
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen, data)) }
            server.dataHandler = { 200 to data }
            assertTrue(runBlocking { mgr.refreshIfStale() } is EpoCacheManager.RefreshOutcome.Downloaded)
            assertEquals(1, server.dataHits.get())

            // generatedAt 变了但 bytes/len 相同 → 触发重新下载（ETag 仅看 generatedAt + 字节数）
            clock[0] += 1_000_000
            val genNew = "2026-12-18T19:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(genNew, data)) }
            val result = runBlocking { mgr.refreshIfStale() }
            assertTrue(result is EpoCacheManager.RefreshOutcome.Downloaded)
            result as EpoCacheManager.RefreshOutcome.Downloaded
            assertEquals(genNew, result.bundle.manifest.generatedAt)
            assertEquals(2, server.dataHits.get())

            // 仅 bytes 字段（远端声明）变了 → 触发下载；若实际字节数与新 manifest 不符 → 重取 manifest 后失败
            // 这里让 manifest.bytes 与实际一致但内容不同长度：新 data 5 条
            val data3 = bundleData(5)
            val gen3 = "2026-12-18T20:00:00.000Z"
            clock[0] += 1_000_000
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen3, data3)) }
            server.dataHandler = { 200 to data3 }
            val result3 = runBlocking { mgr.refreshIfStale() }
            assertTrue(result3 is EpoCacheManager.RefreshOutcome.Downloaded)
            result3 as EpoCacheManager.RefreshOutcome.Downloaded
            assertArrayEquals(data3, result3.bundle.data)
            assertEquals(3, server.dataHits.get())

            // 内容未变（同 generatedAt、同 bytes）→ AlreadyUpToDate
            clock[0] += 1_000_000
            val same = runBlocking { mgr.refreshIfStale() }
            assertTrue(same is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(3, server.dataHits.get())
        }
    }

    @Test
    fun forceCheckBypassesCooldownAndCustomCooldownIsHonored() {
        withServer { server ->
            val data1 = bundleData(2, seed = 1)
            val gen1 = "2026-12-18T18:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen1, data1)) }
            server.dataHandler = { 200 to data1 }
            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)

            assertTrue(runBlocking { mgr.refreshIfStale() } is EpoCacheManager.RefreshOutcome.Downloaded)
            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())

            // 冷却期内 forceCheck=true 且服务端未变 → AlreadyUpToDate
            clock[0] += 1000
            val forcedSame = runBlocking { mgr.refreshIfStale(forceCheck = true) }
            assertTrue(forcedSame is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(2, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            assertEquals(clock[0], (forcedSame as EpoCacheManager.RefreshOutcome.AlreadyUpToDate).bundle.fetchedAt)

            // 冷却期内 forceCheck=true 且服务端滚动 → 立即下载
            val data2 = bundleData(3, seed = 2)
            val gen2 = "2026-12-18T19:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen2, data2)) }
            server.dataHandler = { 200 to data2 }
            clock[0] += 1000
            val forcedNew = runBlocking { mgr.refreshIfStale(forceCheck = true) }
            assertTrue(forcedNew is EpoCacheManager.RefreshOutcome.Downloaded)
            assertArrayEquals(data2, (forcedNew as EpoCacheManager.RefreshOutcome.Downloaded).bundle.data)
            assertEquals(2, server.dataHits.get())

            // 自定义冷却秒数：1 s 后（不 force）允许再次检查；未变 → AlreadyUpToDate
            clock[0] += 1000
            val custom = runBlocking { mgr.refreshIfStale(checkCooldownSeconds = 1) }
            assertTrue(custom is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(4, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())

            // 同一冷却设置下 0.5 s 后 → skipped
            clock[0] += 500
            val skipped = runBlocking { mgr.refreshIfStale(checkCooldownSeconds = 1) }
            assertTrue(skipped is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertEquals(4, server.manifestHits.get())
        }
    }

    @Test
    fun manifestFailureDoesNotRecordAttemptButDataFailureDoes() {
        withServer { server ->
            val data = bundleData(2)
            val gen = "2026-12-18T18:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen, data)) }
            server.dataHandler = { 200 to data }
            val cacheDir = File(tmp.root, "epo")
            val t0 = 1_800_000_000_000L
            val clock = longArrayOf(t0)
            // 先写入一份旧缓存（其 lastCheckAttemptAt 在旧实例内存中）
            runBlocking { newManager(server, cacheDir, clock).fetchAndCache() }
            assertEquals(1, server.manifestHits.get())

            // 新实例：内存 lastCheckAttemptAt 为空，已有磁盘缓存
            server.manifestHandler = { 500 to "boom" }
            val clock2 = longArrayOf(t0 + 1000)
            val mgr = newManager(server, cacheDir, clock2)
            assertNotNull(mgr.cached.value) // 初始值来自磁盘

            val failed = runBlocking { mgr.refreshIfStale() }
            assertTrue(failed is EpoCacheManager.RefreshOutcome.Failed)
            assertEquals("星历下载失败: manifest HTTP 500", (failed as EpoCacheManager.RefreshOutcome.Failed).message)
            assertEquals(2, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            // 失败不清空已有缓存
            assertNotNull(mgr.cached.value)
            assertArrayEquals(data, mgr.loadCached()!!.data)

            // manifest 失败未记录 lastCheckAttemptAt：恢复后同实例再次 refresh（不 force）会立刻重试
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen, data)) }
            val retry = runBlocking { mgr.refreshIfStale() }
            assertTrue("manifest failure must not start cooldown, got $retry", retry is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(3, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            assertEquals(clock2[0], mgr.loadCached()!!.fetchedAt)

            // 本次 manifest 成功 → 记录 lastCheckAttemptAt → 同实例冷却期内跳过
            val afterOk = runBlocking { mgr.refreshIfStale() }
            assertTrue(afterOk is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertEquals(3, server.manifestHits.get())

            // 场景 2：manifest 成功（generatedAt 已变化 → 需要下载数据）但数据下载失败
            // → 已记录 lastCheckAttemptAt → 冷却期内普通刷新被跳过
            server.manifestHandler = { 200 to manifestJson(manifestFor("2026-12-18T19:10:00.000Z", data)) }
            server.dataHandler = { 503 to ByteArray(0) }
            val clock3 = longArrayOf(t0 + 2000)
            val mgr2 = newManager(server, cacheDir, clock3)
            val dataFail = runBlocking { mgr2.refreshIfStale() }
            assertTrue(dataFail is EpoCacheManager.RefreshOutcome.Failed)
            assertEquals("星历下载失败: epo HTTP 503", (dataFail as EpoCacheManager.RefreshOutcome.Failed).message)
            assertEquals(4, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())

            val skippedAfterDataFail = runBlocking { mgr2.refreshIfStale() }
            assertTrue(skippedAfterDataFail is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertNotNull((skippedAfterDataFail as EpoCacheManager.RefreshOutcome.SkippedCooldown).bundle)
            assertEquals(4, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())

            // forceCheck 可绕过冷却并成功拉取
            server.dataHandler = { 200 to bundleData(3, seed = 77) }
            val genNew = "2026-12-18T19:00:00.000Z"
            val dataNew = bundleData(3, seed = 77)
            server.manifestHandler = { 200 to manifestJson(manifestFor(genNew, dataNew)) }
            val forced = runBlocking { mgr2.refreshIfStale(forceCheck = true) }
            assertTrue(forced is EpoCacheManager.RefreshOutcome.Downloaded)
            assertArrayEquals(dataNew, (forced as EpoCacheManager.RefreshOutcome.Downloaded).bundle.data)
            assertEquals(5, server.manifestHits.get())
            assertEquals(3, server.dataHits.get())

            // 场景 3：无缓存时数据失败不清空（本无缓存），且因 existing==null 下一次普通刷新仍会重试
            val server2 = FakeEpoServer().also { it.start() }
            try {
                val emptyDir = File(tmp.root, "epo-nocache")
                val clock4 = longArrayOf(t0 + 3000)
                server2.manifestHandler = { 200 to manifestJson(manifestFor(gen, data)) }
                server2.dataHandler = { 500 to ByteArray(0) }
                val mgr3 = newManager(server2, emptyDir, clock4)
                val fail1 = runBlocking { mgr3.refreshIfStale() }
                assertTrue(fail1 is EpoCacheManager.RefreshOutcome.Failed)
                assertEquals("星历下载失败: epo HTTP 500", (fail1 as EpoCacheManager.RefreshOutcome.Failed).message)
                assertEquals(1, server2.manifestHits.get())
                assertEquals(1, server2.dataHits.get())

                val retryNoCache = runBlocking { mgr3.refreshIfStale() }
                assertTrue(retryNoCache is EpoCacheManager.RefreshOutcome.Failed)
                assertEquals(2, server2.manifestHits.get())
                assertEquals(2, server2.dataHits.get())

                server2.dataHandler = { 200 to data }
                val okAfter = runBlocking { mgr3.refreshIfStale() }
                assertTrue(okAfter is EpoCacheManager.RefreshOutcome.Downloaded)
                assertEquals(3, server2.manifestHits.get())
                assertEquals(3, server2.dataHits.get())
            } finally {
                server2.stop()
            }
        }
    }

    @Test
    fun manifestBytesMismatchRefetchesManifestOnceAndPersistsSecondManifest() {
        withServer { server ->
            val data = bundleData(4) // 288 B
            val manifestWrong = manifestFor("2026-12-18T18:00:00.000Z", data).copy(bytes = 999)
            val manifestRight = manifestFor("2026-12-18T19:00:00.000Z", data)
            val secondManifestRaw = manifestJson(manifestRight)
            server.manifestHandler = {
                if (server.manifestHits.get() == 1) 200 to manifestJson(manifestWrong) else 200 to secondManifestRaw
            }
            server.dataHandler = { 200 to data }

            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)
            val outcome = runBlocking { mgr.refreshIfStale(forceCheck = true) }
            assertTrue(outcome is EpoCacheManager.RefreshOutcome.Downloaded)
            val bundle = (outcome as EpoCacheManager.RefreshOutcome.Downloaded).bundle
            assertEquals("2026-12-18T19:00:00.000Z", bundle.manifest.generatedAt)
            assertArrayEquals(data, bundle.data)
            assertEquals(2, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            // 持久化的是第二次的原始 manifest 字节
            assertEquals(secondManifestRaw, File(cacheDir, "epo_manifest.json").readText())
            assertEquals("2026-12-18T19:00:00.000Z", mgr.loadCached()!!.manifest.generatedAt)
        }
    }

    @Test
    fun manifestBytesMismatchRetryAcceptsZeroBytesAndFailsWhenStillMismatched() {
        withServer { server ->
            val data = bundleData(4) // 288 B
            val clock = longArrayOf(1_800_000_000_000L)

            // 第二次 manifest.bytes == 0 → 视为未知长度，接受
            run {
                val wrong = manifestFor("2026-12-18T18:00:00.000Z", data).copy(bytes = 999)
                val relaxed = manifestFor("2026-12-18T19:30:00.000Z", data).copy(bytes = 0)
                val hitsBefore = server.manifestHits.get()
                server.manifestHandler = {
                    if (server.manifestHits.get() == hitsBefore + 1) 200 to manifestJson(wrong) else 200 to manifestJson(relaxed)
                }
                server.dataHandler = { 200 to data }
                val cacheDir = File(tmp.root, "epo-relaxed")
                val mgr = newManager(server, cacheDir, clock)
                val outcome = runBlocking { mgr.refreshIfStale(forceCheck = true) }
                assertTrue(outcome is EpoCacheManager.RefreshOutcome.Downloaded)
                val bundle = (outcome as EpoCacheManager.RefreshOutcome.Downloaded).bundle
                assertEquals("2026-12-18T19:30:00.000Z", bundle.manifest.generatedAt)
                assertEquals(0, bundle.manifest.bytes)
                assertEquals(manifestJson(relaxed), File(cacheDir, "epo_manifest.json").readText())
                assertEquals(2, server.manifestHits.get() - hitsBefore)
            }

            // 两次 manifest 都与实际字节数不符 → InvalidLength；已有旧缓存保持不变，且因 manifest 成功已记录冷却
            run {
                val populatedDir = File(tmp.root, "epo-relaxed")
                val oldBundle = mgrBundleFromDir(populatedDir, data)
                val hitsBefore = server.manifestHits.get()
                val dataHitsBefore = server.dataHits.get()
                val bad1 = manifestFor("2026-12-18T20:00:00.000Z", data).copy(bytes = 777)
                val bad2 = manifestFor("2026-12-18T20:05:00.000Z", data).copy(bytes = 888)
                server.manifestHandler = {
                    if (server.manifestHits.get() == hitsBefore + 1) 200 to manifestJson(bad1) else 200 to manifestJson(bad2)
                }
                val mgr = newManager(server, populatedDir, clock)
                assertNotNull("existing cache should seed flow", mgr.cached.value)
                val outcome = runBlocking { mgr.refreshIfStale(forceCheck = true) }
                assertTrue(outcome is EpoCacheManager.RefreshOutcome.Failed)
                assertEquals("EPO 数据长度无效 (288 B)", (outcome as EpoCacheManager.RefreshOutcome.Failed).message)
                assertEquals(2, server.manifestHits.get() - hitsBefore)
                assertEquals(1, server.dataHits.get() - dataHitsBefore)
                // 旧缓存保持不变
                val after = mgr.loadCached()!!
                assertArrayEquals(data, after.data)
                assertEquals(oldBundle.manifest.generatedAt, after.manifest.generatedAt)
                assertEquals("2026-12-18T19:30:00.000Z", after.manifest.generatedAt)
                // manifest 成功已经记录了 lastCheckAttemptAt → 冷却期内普通刷新被跳过
                val skipped = runBlocking { mgr.refreshIfStale() }
                assertTrue(skipped is EpoCacheManager.RefreshOutcome.SkippedCooldown)
                assertNotNull((skipped as EpoCacheManager.RefreshOutcome.SkippedCooldown).bundle)
                assertEquals(2, server.manifestHits.get() - hitsBefore)
            }
        }
    }

    private fun mgrBundleFromDir(
        dir: File,
        expectedData: ByteArray,
    ): CachedEpoBundle {
        val loaded = EpoCacheManager(cacheDir = dir).loadCached()
        assertNotNull("expected valid cache in ${dir.name}", loaded)
        assertArrayEquals(expectedData, loaded!!.data)
        return loaded
    }

    private fun assertFalseDirHasFiles(dir: File) {
        if (dir.exists()) {
            val files = dir.listFiles()?.filter { it.isFile } ?: emptyList()
            assertTrue("cache dir should have no persisted files, found $files", files.isEmpty())
        }
    }

    @Test
    fun invalidDataLengthFailsWithoutPersisting() {
        withServer { server ->
            val clock = longArrayOf(1_800_000_000_000L)
            val bad = ByteArray(100) // 非 72 倍数
            server.manifestHandler = { 200 to manifestJson(manifestFor("2026-12-18T18:00:00.000Z", bad)) }
            server.dataHandler = { 200 to bad }
            val cacheDir = File(tmp.root, "epo-badlen")
            val mgr = newManager(server, cacheDir, clock)
            val outcome = runBlocking { mgr.refreshIfStale(forceCheck = true) }
            assertTrue(outcome is EpoCacheManager.RefreshOutcome.Failed)
            assertEquals("EPO 数据长度无效 (100 B)", (outcome as EpoCacheManager.RefreshOutcome.Failed).message)
            assertFalseDirHasFiles(cacheDir)
            assertNull(mgr.cached.value)

            // 空 body（manifest.bytes 非 0）→ InvalidLength(0)
            server.dataHandler = { 200 to ByteArray(0) }
            val clock2 = longArrayOf(1_800_000_000_000L)
            val mgr2 = newManager(server, File(tmp.root, "epo-empty"), clock2)
            val outcome2 = runBlocking { mgr2.refreshIfStale(forceCheck = true) }
            assertTrue(outcome2 is EpoCacheManager.RefreshOutcome.Failed)
            assertEquals("EPO 数据长度无效 (0 B)", (outcome2 as EpoCacheManager.RefreshOutcome.Failed).message)

            // 数据长度合法（72 B）但 manifest.bytes 两次都与字节数不符 → 重取一次后 InvalidLength(72)
            val data72 = bundleData(1)
            server.dataHandler = { 200 to data72 }
            server.manifestHandler = { 200 to manifestJson(manifestFor("2026-12-18T18:00:00.000Z", data72).copy(bytes = 999)) }
            val clock3 = longArrayOf(1_800_000_000_000L)
            val hitsBefore = server.manifestHits.get()
            val mgr3 = newManager(server, File(tmp.root, "epo-72"), clock3)
            val outcome3 = runBlocking { mgr3.refreshIfStale(forceCheck = true) }
            assertTrue(outcome3 is EpoCacheManager.RefreshOutcome.Failed)
            assertEquals("EPO 数据长度无效 (72 B)", (outcome3 as EpoCacheManager.RefreshOutcome.Failed).message)
            assertEquals(2, server.manifestHits.get() - hitsBefore)
        }
    }

    @Test
    fun concurrentRefreshReturnsSkippedCooldownWhileFirstIsInFlight() {
        withServer { server ->
            val data = bundleData(2)
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            server.manifestHandler = {
                entered.countDown()
                release.await(10, TimeUnit.SECONDS)
                200 to manifestJson(manifestFor("2026-12-18T18:00:00.000Z", data))
            }
            server.dataHandler = { 200 to data }
            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)

            runBlocking {
                val first = async(Dispatchers.Default) { mgr.refreshIfStale(forceCheck = true) }
                try {
                    assertTrue("first refresh did not reach manifest request", entered.await(10, TimeUnit.SECONDS))
                    val second = mgr.refreshIfStale(forceCheck = true)
                    assertTrue(second is EpoCacheManager.RefreshOutcome.SkippedCooldown)
                    assertNull((second as EpoCacheManager.RefreshOutcome.SkippedCooldown).bundle)
                    // 第二次调用没有发起 HTTP 请求
                    assertEquals(1, server.manifestHits.get())
                    assertEquals(0, server.dataHits.get())
                } finally {
                    release.countDown()
                }
                val firstResult = first.await()
                assertTrue(firstResult is EpoCacheManager.RefreshOutcome.Downloaded)
            }
            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())
            assertNotNull(mgr.cached.value)
            assertNotNull(mgr.loadCached())

            // 第一次完成后 isRefreshing 已复位；冷却到期后普通刷新可再次检查
            clock[0] += 900_000
            val next = runBlocking { mgr.refreshIfStale() }
            assertTrue(next is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(2, server.manifestHits.get())
        }
    }

    @Test
    fun fetchAndCacheBypassesCooldownAndUpdatesLastAttempt() {
        withServer { server ->
            val data1 = bundleData(2, seed = 1)
            val gen1 = "2026-12-18T18:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen1, data1)) }
            server.dataHandler = { 200 to data1 }
            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)

            val b1 = runBlocking { mgr.fetchAndCache() }
            assertArrayEquals(data1, b1.data)
            assertEquals(1, server.manifestHits.get())
            assertEquals(1, server.dataHits.get())

            // fetchAndCache 之后冷却期内普通刷新 → skipped（不请求 manifest）
            val skipped = runBlocking { mgr.refreshIfStale() }
            assertTrue(skipped is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertEquals(1, server.manifestHits.get())

            // 服务端滚动后，冷却期内直接 fetchAndCache → 立即下载，不受冷却限制
            val data2 = bundleData(3, seed = 2)
            val gen2 = "2026-12-18T19:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen2, data2)) }
            server.dataHandler = { 200 to data2 }
            val b2 = runBlocking { mgr.fetchAndCache() }
            assertArrayEquals(data2, b2.data)
            assertEquals(gen2, b2.manifest.generatedAt)
            assertEquals(clock[0], b2.fetchedAt)
            assertEquals(2, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())
            assertSame(b2, mgr.cached.value)
            assertArrayEquals(data2, mgr.loadCached()!!.data)

            // fetchAndCache 更新 lastCheckAttemptAt：随后的普通刷新仍在冷却
            assertTrue(runBlocking { mgr.refreshIfStale() } is EpoCacheManager.RefreshOutcome.SkippedCooldown)
            assertEquals(2, server.manifestHits.get())

            // 冷却到期 → AlreadyUpToDate
            clock[0] += 900_000
            val upToDate = runBlocking { mgr.refreshIfStale() }
            assertTrue(upToDate is EpoCacheManager.RefreshOutcome.AlreadyUpToDate)
            assertEquals(3, server.manifestHits.get())
            assertEquals(2, server.dataHits.get())
        }
    }

    @Test
    fun fetchAndCacheThrowsNetworkAndDecodeErrors() {
        withServer { server ->
            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)

            server.manifestHandler = { 500 to "err" }
            val e1 = expectEpo { mgr.fetchAndCache() }
            assertTrue(e1 is EpoError.NetworkError)
            assertEquals("星历下载失败: manifest HTTP 500", e1.message)
            assertEquals(0, server.dataHits.get())
            assertFalseDirHasFiles(cacheDir)

            server.manifestHandler = { 200 to "not json" }
            val e2 = expectEpo { mgr.fetchAndCache() }
            assertTrue(e2 is EpoError.NetworkError)
            assertTrue(e2.message!!.startsWith("星历下载失败: manifest JSON 解析失败:"))
            assertEquals(0, server.dataHits.get())

            val data = bundleData(2)
            server.manifestHandler = { 200 to manifestJson(manifestFor("2026-12-18T18:00:00.000Z", data)) }
            server.dataHandler = { 404 to ByteArray(0) }
            val e3 = expectEpo { mgr.fetchAndCache() }
            assertTrue(e3 is EpoError.NetworkError)
            assertEquals("星历下载失败: epo HTTP 404", e3.message)
            assertFalseDirHasFiles(cacheDir)

            // data 200 但空 → InvalidLength(0)
            server.dataHandler = { 200 to ByteArray(0) }
            val e4 = expectEpo { mgr.fetchAndCache() }
            assertTrue(e4 is EpoError.InvalidLength)
            assertEquals(0, (e4 as EpoError.InvalidLength).length)
            assertFalseDirHasFiles(cacheDir)

            // 修复后可正常 fetchAndCache
            server.dataHandler = { 200 to data }
            val ok = runBlocking { mgr.fetchAndCache() }
            assertArrayEquals(data, ok.data)
            assertNotNull(mgr.loadCached())
        }
    }

    @Test
    fun cachedFlowSeedsFromDiskOnConstructionAndReloadReflectsDisk() {
        withServer { server ->
            val data = bundleData(2)
            val gen = "2026-12-18T18:00:00.000Z"
            server.manifestHandler = { 200 to manifestJson(manifestFor(gen, data)) }
            server.dataHandler = { 200 to data }
            val cacheDir = File(tmp.root, "epo")
            val t1 = 1_800_000_000_000L
            val clock1 = longArrayOf(t1)
            val mgr1 = newManager(server, cacheDir, clock1)
            runBlocking { mgr1.fetchAndCache() }

            // 新实例（模拟应用进程重启）：初始 StateFlow 来自磁盘
            val clock2 = longArrayOf(t1 + 60_000)
            val mgr2 = newManager(server, cacheDir, clock2)
            val seeded = mgr2.cached.value
            assertNotNull(seeded)
            assertArrayEquals(data, seeded!!.data)
            assertEquals(gen, seeded.manifest.generatedAt)
            assertEquals(t1, seeded.fetchedAt)

            // reload 反映磁盘变化
            File(cacheDir, "epo_manifest.json").writeText("broken")
            val reloaded = mgr2.reload()
            assertNull(reloaded)
            assertNull(mgr2.cached.value)
        }
    }

    @Test
    fun productionShapedManifestJsonIsAcceptedAndStoredVerbatim() {
        withServer { server ->
            val data = bundleData(2)
            val raw =
                """
                {"generatedAt":"2026-12-18T18:00:18.852Z","bytes":${data.size},"records":2,"files":7,
                 "validUntil":"2027-01-02T00:00:00.000Z","futureTopLevel":true,
                 "sources":[
                   {"name":"EPO_GR_3_1.DAT","url":"http://wpepodownload.mediatek.com/EPO_GR_3_1.DAT?vendor=QUECTEL&project=qgnss&device_id=0","etag":"\"647e26934133f0e506d4acf35c5d942d\"","offset":0,"bytes":${data.size},"records":2,"sha256":"8b4bbc5b20d0c78e94e26741409d4b8b4627a9c3d7e3fff3e5703ced9f6e4113","futureSourceField":"x"},
                   {"name":"EPO_GAL_7.DAT","offset":0,"bytes":72,"records":1}
                 ]}
                """.trimIndent()
            server.manifestHandler = { 200 to raw }
            server.dataHandler = { 200 to data }
            val cacheDir = File(tmp.root, "epo")
            val clock = longArrayOf(1_800_000_000_000L)
            val mgr = newManager(server, cacheDir, clock)
            val bundle = runBlocking { mgr.fetchAndCache() }
            val m = bundle.manifest
            assertEquals("2026-12-18T18:00:18.852Z", m.generatedAt)
            assertEquals(data.size, m.bytes)
            assertEquals(2, m.records)
            assertEquals(7, m.files)
            assertEquals("2027-01-02T00:00:00.000Z", m.validUntil)
            assertEquals(2, m.sources.size)
            assertEquals("EPO_GR_3_1.DAT", m.sources[0].name)
            assertEquals(0, m.sources[0].offset)
            assertEquals(data.size, m.sources[0].bytes)
            assertEquals(2, m.sources[0].records)
            assertEquals("8b4bbc5b20d0c78e94e26741409d4b8b4627a9c3d7e3fff3e5703ced9f6e4113", m.sources[0].sha256)
            assertNull(m.sources[1].url)
            assertNull(m.sources[1].etag)
            assertNull(m.sources[1].sha256)
            // 原始 JSON 原样落盘
            assertEquals(raw, File(cacheDir, "epo_manifest.json").readText(Charsets.UTF_8))
            assertEquals(m, mgr.loadCached()!!.manifest)
        }
    }

    @Test
    fun defaultUrlsAndSingletonAccessorsAreAvailable() {
        assertEquals("https://agnss.mgt.moe/api/epo", EpoCodec.DEFAULT_DATA_URL)
        assertEquals("https://agnss.mgt.moe/api/epo/manifest", EpoCodec.DEFAULT_MANIFEST_URL)
        // 单例仅在 Android 运行时可用（需要 Context）；这里验证测试注入构造器不依赖 Context。
        val mgr = EpoCacheManager(cacheDir = File(tmp.root, "plain"))
        assertNull(mgr.cached.value)
        assertNull(mgr.loadCached())
    }
}
