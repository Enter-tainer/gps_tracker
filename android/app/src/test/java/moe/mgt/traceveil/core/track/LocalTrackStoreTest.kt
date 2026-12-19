package moe.mgt.traceveil.core.track

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.double
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import moe.mgt.traceveil.core.cloud.CloudStoredRecord
import moe.mgt.traceveil.core.cloud.CloudTrackMetadata
import moe.mgt.traceveil.core.native.NativeFfi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.UUID
import kotlin.math.floor
import kotlin.math.min

class LocalTrackStoreTest {
    @get:Rule
    val temp = TemporaryFolder()

    // ---- Fixture helpers ----------------------------------------------------------------------

    private fun samplePoints(
        n: Int,
        t0: Long = 1_710_000_000L,
    ): List<GpsPoint> =
        (0 until n).map { i ->
            val lat = 31.2304 + i * 0.00008
            val lon = 121.4737 + i * 0.00006
            val alt = 15.0 + (i / 4)
            GpsPoint(
                timestamp = t0 + i * 2L,
                lat1e7 = Math.round(lat * 1e7).toInt(),
                lon1e7 = Math.round(lon * 1e7).toInt(),
                alt1e1 = Math.round(alt * 10.0).toInt(),
            )
        }

    private fun varintS32(value: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        var u = (value shl 1) xor (value shr 31)
        while ((u and 0x7F.inv()) != 0) {
            out.write((u and 0x7F) or 0x80)
            u = u ushr 7
        }
        out.write(u and 0x7F)
        return out.toByteArray()
    }

    private fun i32le(v: Int): ByteArray =
        byteArrayOf(
            (v and 0xFF).toByte(),
            ((v ushr 8) and 0xFF).toByte(),
            ((v ushr 16) and 0xFF).toByte(),
            ((v ushr 24) and 0xFF).toByte(),
        )

    private fun encodeGpzV2(points: List<GpsPoint>): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        var prev: GpsPoint? = null
        var deltaRun = 0
        for (pt in points) {
            val p = prev
            if (p == null || deltaRun >= 64) {
                out.write(0xFE)
                out.write(i32le(pt.timestamp.toInt()))
                out.write(i32le(pt.lat1e7))
                out.write(i32le(pt.lon1e7))
                out.write(i32le(pt.alt1e1))
                prev = pt
                deltaRun = 0
                continue
            }
            val dts = (pt.timestamp - p.timestamp).toInt()
            val dlat = pt.lat1e7 - p.lat1e7
            val dlon = pt.lon1e7 - p.lon1e7
            val dalt = pt.alt1e1 - p.alt1e1
            var flags = 0
            if (dts != 0) flags = flags or 0x08
            if (dlat != 0) flags = flags or 0x04
            if (dlon != 0) flags = flags or 0x02
            if (dalt != 0) flags = flags or 0x01
            out.write(0x10 or flags)
            if (dts != 0) out.write(varintS32(dts))
            if (dlat != 0) out.write(varintS32(dlat))
            if (dlon != 0) out.write(varintS32(dlon))
            if (dalt != 0) out.write(varintS32(dalt))
            prev = pt
            deltaRun += 1
        }
        return out.toByteArray()
    }

    private fun gpsl0VectorBytes(): ByteArray {
        val hex =
            "4750534c300000000200120064000000060000000080000000000a163543f1014ee15f38" +
                "00f1536506199761aef4" +
                "00f15365207c2f00645ab9001e02020200004e1a437f640000"
        return ByteArray(hex.length / 2) { i -> hex.substring(i * 2, i * 2 + 2).toInt(16).toByte() }
    }

    private fun cloudMetadata(
        id: String,
        sourceFile: String? = null,
        createdAt: Long = -1L,
    ): CloudTrackMetadata =
        CloudTrackMetadata(
            id = id,
            date = "2025-05-03",
            title = id,
            sourceFile = sourceFile ?: "$id.gpz",
            pointCount = 10,
            distanceM = 100.0,
            durationS = 60,
            elevGainM = 2.5,
            minEle = 10.0,
            maxEle = 20.0,
            startTime = 1_700_000_000,
            endTime = 1_700_000_060,
            minLat = 31.2,
            maxLat = 31.3,
            minLon = 121.4,
            maxLon = 121.5,
            r2Key = "tracks/$id.gpsl0",
            overviewCoords = emptyList(),
            createdAt = createdAt,
        )

    private suspend fun expectCodecError(block: suspend () -> Unit): TrackCodecException {
        try {
            block()
        } catch (e: TrackCodecException) {
            return e
        }
        throw AssertionError("expected TrackCodecException")
    }

    // ---- Layout / save / reload ---------------------------------------------------------------

    @Test
    fun saveDownloadedGpzWritesPerUuidLayoutAndIosCompatibleMeta(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("files")
            val store = LocalTrackStore(filesDir)
            assertTrue(store.tracks.value.isEmpty())
            assertTrue(store.tracksDirectory.isDirectory)
            assertEquals(File(filesDir, "tracks").canonicalFile, store.tracksDirectory.canonicalFile)

            val pts = samplePoints(200)
            val raw = encodeGpzV2(pts)
            val record = store.saveDownloaded("2025-05-03_Shanghai.gpz", raw)

            assertEquals("2025-05-03_Shanghai.gpz", record.sourceName)
            assertEquals("2025-05-03_Shanghai", record.displayTitle)
            assertEquals("raw.gpz", record.rawFilename)
            assertEquals("track.gpx", record.gpxFilename)
            assertEquals(raw.size, record.rawByteCount)
            assertFalse(record.isCompressedSource)
            assertFalse(record.isUploaded)
            assertNull(record.uploadedTrackId)
            assertNull(record.uploadedAt)
            assertEquals(200, record.stats.pointCount)
            assertEquals(398L, record.stats.durationSeconds)
            assertEquals(1_710_000_000L, record.stats.startTimestamp)
            assertEquals(1_710_000_398L, record.stats.endTimestamp)
            assertEquals(listOf(record), store.tracks.value)

            val dir = File(store.tracksDirectory, record.id.toString())
            assertTrue(dir.isDirectory)
            assertEquals(listOf("meta.json", "raw.gpz", "track.gpx"), dir.list()!!.sorted())
            assertTrue(store.rawFile(record).isFile)
            assertTrue(store.rawFile(record).readBytes().contentEquals(raw))
            val gpx = store.gpxFile(record)
            assertNotNull(gpx)
            assertTrue(gpx!!.isFile)
            assertEquals("track.gpx", gpx.name)
            assertEquals(store.gpxFile(record), store.gpxFile(store.rawFile(record)))
            val gpxText = gpx.readText(Charsets.UTF_8)
            assertEquals(TrackCodec.toGpxString(pts, "2025-05-03_Shanghai"), gpxText)
            assertTrue(gpxText.contains("<name>2025-05-03_Shanghai</name>"))
            assertTrue(gpxText.contains("creator=\"Traceveil Android\""))
            assertEquals(200, Regex("<trkpt ").findAll(gpxText).count())
            assertTrue(TrackCodec.toGpxString(pts, "x").startsWith("<?xml"))

            // Preview downsampling: exactly 160 points (iOS parity), first/last preserved, index = round(i*step).
            val preview = record.previewCoords
            assertEquals(160, preview.size)
            assertEquals(LocalTrackStore.DEFAULT_PREVIEW_MAX_COUNT, preview.size)
            val step = (pts.size - 1).toDouble() / 159.0
            for (i in 0 until 160) {
                val idx = min(pts.size - 1, floor(i * step + 0.5).toInt())
                assertEquals(pts[idx].latitude, preview[i].lat, 0.0)
                assertEquals(pts[idx].longitude, preview[i].lon, 0.0)
            }
            assertEquals(pts.first().latitude, preview.first().lat, 0.0)
            assertEquals(pts.last().longitude, preview.last().lon, 0.0)

            // meta.json: Swift key names, Foundation Date numbers, null optionals omitted.
            val metaText = File(dir, "meta.json").readText(Charsets.UTF_8)
            val meta = Json.parseToJsonElement(metaText).jsonObject
            assertEquals(
                setOf(
                    "id",
                    "sourceName",
                    "rawFilename",
                    "gpxFilename",
                    "downloadedAt",
                    "rawByteCount",
                    "isCompressedSource",
                    "stats",
                    "previewCoords",
                ),
                meta.keys,
            )
            assertEquals(record.id.toString().uppercase(Locale.US), meta["id"]!!.jsonPrimitive.content)
            assertEquals("2025-05-03_Shanghai.gpz", meta["sourceName"]!!.jsonPrimitive.content)
            assertEquals("raw.gpz", meta["rawFilename"]!!.jsonPrimitive.content)
            assertEquals("track.gpx", meta["gpxFilename"]!!.jsonPrimitive.content)
            assertEquals(record.rawByteCount, meta["rawByteCount"]!!.jsonPrimitive.int)
            assertFalse(meta["isCompressedSource"]!!.jsonPrimitive.boolean)
            assertEquals(record.downloadedAt / 1000.0 - 978_307_200.0, meta["downloadedAt"]!!.jsonPrimitive.double, 1e-6)
            assertFalse(metaText.contains("uploadedTrackId"))
            assertFalse(metaText.contains("uploadedAt"))
            assertFalse(metaText.contains("null"))

            val statsObj = meta["stats"]!!.jsonObject
            assertEquals(
                setOf("pointCount", "distanceMeters", "durationSeconds", "elevationGainMeters", "startTimestamp", "endTimestamp"),
                statsObj.keys,
            )
            assertEquals(200, statsObj["pointCount"]!!.jsonPrimitive.int)
            assertEquals(398L, statsObj["durationSeconds"]!!.jsonPrimitive.content.toLong())
            assertEquals(1_710_000_000L, statsObj["startTimestamp"]!!.jsonPrimitive.content.toLong())
            assertEquals(1_710_000_398L, statsObj["endTimestamp"]!!.jsonPrimitive.content.toLong())
            assertEquals(record.stats.distanceMeters, statsObj["distanceMeters"]!!.jsonPrimitive.double, 0.0)

            val previewJson = meta["previewCoords"]!!.jsonArray
            assertEquals(160, previewJson.size)
            val firstPreview = previewJson[0].jsonObject
            assertEquals(setOf("lat", "lon"), firstPreview.keys)
            assertEquals(pts.first().latitude, firstPreview["lat"]!!.jsonPrimitive.double, 0.0)

            // Fresh instance rescans tracks/ and reconstructs the identical record.
            val reloaded = LocalTrackStore(filesDir)
            assertEquals(listOf(record), reloaded.tracks.value)
            assertEquals(pts, reloaded.loadFullPoints(record))
            assertTrue(reloaded.readRawBytes(record).contentEquals(raw))

            // loadFullPoints returns [] when the raw file is gone.
            store.rawFile(record).delete()
            assertTrue(store.loadFullPoints(record).isEmpty())
            assertThrows(IOException::class.java) { store.readRawBytes(record) }
        }

    @Test
    fun saveDownloadedGpsl0CanonicalVectorThroughNativeOrFailsCleanlyWithoutIt(): Unit =
        runBlocking {
            val vector = gpsl0VectorBytes()
            assertEquals(71, vector.size)
            val expected =
                listOf(
                    GpsPoint(1_700_000_000L, 311_196_800, 1_214_730_000, 150),
                    GpsPoint(1_700_000_001L, 311_196_900, 1_214_730_100, 150),
                    GpsPoint(1_700_000_002L, 311_197_000, 1_214_730_200, 150),
                    GpsPoint(1_700_000_003L, 311_197_000, 1_214_730_200, 150),
                    GpsPoint(1_700_000_004L, 311_197_100, 1_214_730_300, 160),
                    GpsPoint(1_700_000_006L, 311_197_300, 1_214_730_500, 170),
                )
            val filesDir = temp.newFolder("gpsl0files")
            val store = LocalTrackStore(filesDir)
            if (NativeFfi.isAvailable()) {
                assertTrue(TrackCodec.isGpsl0(vector))
                assertEquals(6, TrackCodec.decodeTrack(vector).size)
                assertEquals(expected, TrackCodec.decodeTrack(vector))

                val record = store.saveDownloaded("canonical.gpsl0", vector)
                assertEquals("raw.gpsl0", record.rawFilename)
                assertEquals("track.gpx", record.gpxFilename)
                assertTrue(record.isCompressedSource)
                assertEquals("canonical", record.displayTitle)
                assertEquals(vector.size, record.rawByteCount)
                assertEquals(6, record.stats.pointCount)
                assertEquals(6L, record.stats.durationSeconds)
                assertEquals(6, record.previewCoords.size)
                assertEquals(expected.first().latitude, record.previewCoords.first().lat, 0.0)

                val dir = File(store.tracksDirectory, record.id.toString())
                assertEquals(listOf("meta.json", "raw.gpsl0", "track.gpx"), dir.list()!!.sorted())
                val rawText = File(dir, "raw.gpsl0").readBytes()
                assertTrue(rawText.contentEquals(vector))
                val metaText = File(dir, "meta.json").readText(Charsets.UTF_8)
                assertTrue(metaText.contains("\"rawFilename\":\"raw.gpsl0\""))
                assertTrue(metaText.contains("\"isCompressedSource\":true"))
                assertTrue(metaText.contains("\"gpxFilename\":\"track.gpx\""))
                assertTrue(store.gpxFile(record)!!.readText().contains("canonical"))

                val reloaded = LocalTrackStore(filesDir)
                assertEquals(listOf(record), reloaded.tracks.value)
                assertEquals(expected, reloaded.loadFullPoints(record))
            } else {
                // Without the Rust library GPSL0 cannot be decoded: explicit TrackCodecException, no files left behind.
                val ex = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeTrack(vector) }
                assertTrue(ex.message!!.startsWith("GPSL0 解码失败"))
                val saveEx = expectCodecError { store.saveDownloaded("canonical.gpsl0", vector) }
                assertTrue(saveEx.message!!.startsWith("GPSL0 解码失败"))
                assertTrue(store.tracks.value.isEmpty())
                assertEquals(0, store.tracksDirectory.listFiles()!!.size)
            }
        }

    @Test
    fun corruptAndEmptyInputsThrowWithoutLeavingDirectories(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("corrupt")
            val store = LocalTrackStore(filesDir)

            val emptyEx = expectCodecError { store.saveDownloaded("empty.gpz", ByteArray(0)) }
            assertEquals("轨迹文件为空", emptyEx.message)

            val garbageEx = expectCodecError { store.saveDownloaded("garbage.gpz", byteArrayOf(1, 2, 3, 4)) }
            assertTrue(garbageEx.message!!.startsWith("GPZ 解码失败"))

            val badGpsl0 = "GPSL0\u0000\u0000\u0000broken".toByteArray(Charsets.ISO_8859_1)
            val gpsl0Ex = expectCodecError { store.saveDownloaded("broken.gpsl0", badGpsl0) }
            assertTrue(gpsl0Ex.message!!.startsWith("GPSL0 解码失败"))

            // Truncated GPSL0 header only
            val shortGpsl0 = "GPSL0".toByteArray(Charsets.US_ASCII)
            val shortEx = expectCodecError { store.saveDownloaded("short.gpsl0", shortGpsl0) }
            assertTrue(shortEx.message!!.startsWith("GPSL0 解码失败"))

            assertTrue(store.tracks.value.isEmpty())
            assertEquals(0, store.tracksDirectory.listFiles()!!.size)
        }

    @Test
    fun previewDownsamplingRulesAndHalfUpRounding() {
        assertTrue(LocalTrackStore.downsamplePreview(emptyList()).isEmpty())
        val pts = samplePoints(6)
        assertEquals(6, LocalTrackStore.downsamplePreview(pts, 10).size)
        assertEquals(1, LocalTrackStore.downsamplePreview(pts, 1).size)
        assertEquals(pts[0].latitude, LocalTrackStore.downsamplePreview(pts, 1)[0].lat, 0.0)

        // 6 points -> 3: step = 5/2 = 2.5; indices round(0), round(2.5)=3 (half-up, NOT banker's 2), 5.
        val sampled = LocalTrackStore.downsamplePreview(pts, 3)
        assertEquals(3, sampled.size)
        assertEquals(pts[0].latitude, sampled[0].lat, 0.0)
        assertEquals(pts[3].latitude, sampled[1].lat, 0.0)
        assertEquals(pts[5].latitude, sampled[2].lat, 0.0)

        val many = samplePoints(1000)
        assertEquals(160, LocalTrackStore.downsamplePreview(many).size)
        assertEquals(160, LocalTrackStore.DEFAULT_PREVIEW_MAX_COUNT)
        assertEquals(160, LocalTrackStore.LEGACY_IOS_PREVIEW_MAX_COUNT)
        assertEquals(160, LocalTrackStore.downsamplePreview(many, LocalTrackStore.LEGACY_IOS_PREVIEW_MAX_COUNT).size)
        assertEquals(many.first().latitude, LocalTrackStore.downsamplePreview(many)[0].lat, 0.0)
        assertEquals(many.last().latitude, LocalTrackStore.downsamplePreview(many).last().lat, 0.0)
        assertEquals(many.last().longitude, LocalTrackStore.downsamplePreview(many).last().lon, 0.0)

        // Hard cap: exactly 160 points stay untouched (no downsampling); 161 points are capped at 160.
        val exactly = samplePoints(160)
        val uncapped = LocalTrackStore.downsamplePreview(exactly)
        assertEquals(160, uncapped.size)
        for (i in exactly.indices) assertEquals(exactly[i].latitude, uncapped[i].lat, 0.0)
        val overByOne = LocalTrackStore.downsamplePreview(samplePoints(161))
        assertEquals(160, overByOne.size)
        val pts161 = samplePoints(161)
        assertEquals(pts161.first().latitude, overByOne.first().lat, 0.0)
        assertEquals(pts161.last().longitude, overByOne.last().lon, 0.0)
        // Explicit maxCount still honoured below/above the default.
        assertEquals(50, LocalTrackStore.downsamplePreview(many, 50).size)
        assertEquals(200, LocalTrackStore.downsamplePreview(samplePoints(200), 200).size)

        assertThrows(IllegalArgumentException::class.java) { LocalTrackStore.downsamplePreview(many, 0) }
    }

    @Test
    fun displayTitleAndPathHelpersMatchFoundationBehaviour() {
        assertEquals("2025-05-03_Shanghai", titleWithoutExtension("2025-05-03_Shanghai.gpz"))
        assertEquals("a.b", titleWithoutExtension("a.b.gpz"))
        assertEquals("noext", titleWithoutExtension("noext"))
        assertEquals("dir/sub/file", titleWithoutExtension("dir/sub/file.gpsl0"))
        assertEquals("dir.v1/file", titleWithoutExtension("dir.v1/file"))
        assertEquals(".hidden", titleWithoutExtension(".hidden"))
        assertEquals("trailing", titleWithoutExtension("trailing."))
    }

    // ---- Delete / markUploaded / reload -------------------------------------------------------

    @Test
    fun deleteMarkUploadedRefreshAndReload(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("ops")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(16))

            val first = store.saveDownloaded("first.gpz", raw)
            Thread.sleep(5)
            val second = store.saveDownloaded("second.gpz", raw)
            assertEquals(listOf(second, first), store.tracks.value)

            // markUploaded persists meta.json and updates the flow at the same position.
            val marked = store.markUploaded(first.id, "cloud-abc", 1_700_000_000_000L)
            assertNotNull(marked)
            assertEquals("cloud-abc", marked!!.uploadedTrackId)
            assertEquals(1_700_000_000_000L, marked.uploadedAt)
            assertTrue(marked.isUploaded)
            assertEquals(listOf(second, marked), store.tracks.value)
            val markedMeta = File(File(store.tracksDirectory, first.id.toString()), "meta.json").readText()
            assertTrue(markedMeta.contains("\"uploadedTrackId\":\"cloud-abc\""))
            assertTrue(markedMeta.contains("\"uploadedAt\":"))
            assertNull(store.markUploaded(UUID.randomUUID(), "cloud-none"))

            // Fresh instance sees the persisted upload info.
            assertEquals(listOf(second, marked), LocalTrackStore(filesDir).tracks.value)

            // Refresh re-scans the disk.
            val third = store.saveDownloaded("third.gpz", raw)
            assertEquals(3, store.tracks.value.size)
            val reloaded = LocalTrackStore(filesDir)
            val refreshed = store.refresh()
            assertEquals(3, refreshed.size)
            assertEquals(
                reloaded.tracks.value
                    .map { it.id }
                    .toSet(),
                refreshed.map { it.id }.toSet(),
            )
            assertEquals(
                store.tracks.value
                    .map { it.id }
                    .toSet(),
                refreshed.map { it.id }.toSet(),
            )

            // Delete removes raw + gpx + meta directory and updates the flow.
            val secondDir = File(store.tracksDirectory, second.id.toString())
            assertTrue(secondDir.isDirectory)
            assertTrue(store.delete(second))
            assertFalse(secondDir.exists())
            assertFalse(store.delete(second)) // already gone
            assertEquals(2, store.tracks.value.size)
            assertTrue(store.tracks.value.none { it.id == second.id })
            assertTrue(store.tracks.value.any { it.id == third.id })
            assertTrue(store.deleteById(marked.id))
            assertFalse(store.deleteById(UUID.randomUUID()))
            assertEquals(listOf(third.id), store.tracks.value.map { it.id })
            assertEquals(listOf(third.id), LocalTrackStore(filesDir).tracks.value.map { it.id })

            // Traversal-ish names in a forged record are rejected / never escape the directory.
            val forged = marked.copy(rawFilename = "../outside.gpz", gpxFilename = "../../outside.gpx")
            assertThrows(IllegalArgumentException::class.java) { store.rawFile(forged) }
            assertNull(store.gpxFile(forged))
        }

    @Test
    fun refreshSkipsCorruptOrForeignMetaAndKeepsRawFiles(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("scan")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(8))
            val rec = store.saveDownloaded("good.gpz", raw)
            val tracksDir = store.tracksDirectory

            // Corrupt meta.json next to a raw file -> skipped, raw kept.
            val corruptDir = File(tracksDir, UUID.randomUUID().toString()).also { it.mkdirs() }
            File(corruptDir, "meta.json").writeText("{ this is not json")
            File(corruptDir, "raw.gpz").writeBytes(raw)

            // Directory without meta.json -> skipped.
            val emptyDir = File(tracksDir, UUID.randomUUID().toString()).also { it.mkdirs() }
            File(emptyDir, "raw.gpz").writeBytes(raw)

            // Valid record JSON in a directory whose name does not match its id -> skipped.
            val goodMeta = File(File(tracksDir, rec.id.toString()), "meta.json").readText()
            val foreignDir = File(tracksDir, UUID.randomUUID().toString()).also { it.mkdirs() }
            File(foreignDir, "meta.json").writeText(goodMeta)

            val refreshed = store.refresh()
            assertEquals(listOf(rec.id), refreshed.map { it.id })
            assertEquals(listOf(rec), store.tracks.value)
            assertTrue(File(corruptDir, "raw.gpz").isFile)
            assertTrue(File(corruptDir, "meta.json").isFile)
            assertTrue(File(emptyDir, "raw.gpz").isFile)

            // Blocking variant behaves the same.
            assertEquals(listOf(rec.id), store.refreshBlocking().map { it.id })

            // Removing the record directory makes the next scan drop the record.
            File(tracksDir, rec.id.toString()).deleteRecursively()
            assertTrue(store.refresh().isEmpty())
            assertTrue(store.tracks.value.isEmpty())
        }

    // ---- Reconciliation -----------------------------------------------------------------------

    @Test
    fun reconcileWithCloudTracksMatchesSwiftLogic(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("reconcile")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(8))

            val a = store.saveDownloaded("2025-05-03_Shanghai.gpz", raw).also { Thread.sleep(3) }
            val b = store.saveDownloaded("Trip: Day 1.gpz", raw).also { Thread.sleep(3) }
            val c = store.saveDownloaded("無題.gpz", raw).also { Thread.sleep(3) }
            val d = store.saveDownloaded("already.gpz", raw).also { Thread.sleep(3) }
            val e = store.saveDownloaded("Day 1 (final).gpz", raw).also { Thread.sleep(3) }
            val f = store.saveDownloaded("Unmatched.gpz", raw)
            store.markUploaded(d.id, "cloud-old", 1_600_000_000_000L)

            assertEquals("Trip: Day 1", b.displayTitle)
            assertEquals("無題", c.displayTitle)

            val cloud =
                listOf(
                    CloudTrackMatch(id = "2025-05-03_Shanghai", sourceFile = "renamed-on-device.gpz", createdAt = 1_700_000_100L),
                    // duplicate id: first occurrence wins
                    CloudTrackMatch(id = "2025-05-03_Shanghai", sourceFile = "renamed-again.gpz", createdAt = 1_999_999_999L),
                    // b: candidate "Trip__Day_1" not in byId; matches by source_file (first source_file entry wins)
                    CloudTrackMatch(id = "some-other-id", sourceFile = "Trip: Day 1.gpz", createdAt = 1_700_000_200L),
                    CloudTrackMatch(id = "other-id-2", sourceFile = "Trip: Day 1.gpz", createdAt = 1_700_000_300L),
                    // c: two non-ASCII chars -> two underscores
                    CloudTrackMatch(id = "__", sourceFile = null, createdAt = 1_700_000_400L),
                    // e: spaces and parentheses each become "_"
                    CloudTrackMatch(id = "Day_1__final_", sourceFile = "ignored.gpz", createdAt = 1_700_000_500L),
                    // d: already uploaded -> must not be overwritten
                    CloudTrackMatch(id = "already", sourceFile = "already.gpz", createdAt = 1_800_000_000L),
                )

            val changed = store.reconcileWithCloudTracks(cloud)
            assertEquals(4, changed)

            val byId = store.tracks.value.associateBy { it.id }
            assertEquals("2025-05-03_Shanghai", byId[a.id]!!.uploadedTrackId)
            assertEquals(1_700_000_100_000L, byId[a.id]!!.uploadedAt)
            assertEquals("some-other-id", byId[b.id]!!.uploadedTrackId)
            assertEquals(1_700_000_200_000L, byId[b.id]!!.uploadedAt)
            assertEquals("__", byId[c.id]!!.uploadedTrackId)
            assertEquals(1_700_000_400_000L, byId[c.id]!!.uploadedAt)
            assertEquals("cloud-old", byId[d.id]!!.uploadedTrackId)
            assertEquals(1_600_000_000_000L, byId[d.id]!!.uploadedAt)
            assertEquals("Day_1__final_", byId[e.id]!!.uploadedTrackId)
            assertEquals(1_700_000_500_000L, byId[e.id]!!.uploadedAt)
            assertNull(byId[f.id]!!.uploadedTrackId)

            // Persisted to each meta.json; fresh instance sees the reconciled state.
            val reloaded = LocalTrackStore(filesDir).tracks.value.associateBy { it.id }
            assertEquals(byId, reloaded)
            // Second pass changes nothing.
            assertEquals(0, store.reconcileWithCloudTracks(cloud))
            // Empty cloud list is a no-op.
            assertEquals(0, store.reconcileWithCloudTracks(emptyList()))
        }

    @Test
    fun reconcileWithIdsTitlesAndCloudMetadata(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("reconcile2")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(8))
            val a = store.saveDownloaded("2025-05-03_Shanghai.gpz", raw).also { Thread.sleep(3) }
            val b = store.saveDownloaded("Trip: Day 1.gpz", raw).also { Thread.sleep(3) }
            val c = store.saveDownloaded("other.gpz", raw)

            val before = System.currentTimeMillis()
            assertEquals(1, store.reconcileWithCloudIds(setOf("2025-05-03_Shanghai", "not-present")))
            val after = System.currentTimeMillis()
            var map = store.tracks.value.associateBy { it.id }
            assertEquals("2025-05-03_Shanghai", map[a.id]!!.uploadedTrackId)
            assertTrue(map[a.id]!!.uploadedAt!! in before..after)
            assertNull(map[b.id]!!.uploadedTrackId)

            val before2 = System.currentTimeMillis()
            assertEquals(1, store.reconcileWithCloudTitles(setOf("Trip: Day 1")))
            val after2 = System.currentTimeMillis()
            map = store.tracks.value.associateBy { it.id }
            assertEquals("Trip__Day_1", map[b.id]!!.uploadedTrackId)
            assertTrue(map[b.id]!!.uploadedAt!! in before2..after2)
            assertNull(map[c.id]!!.uploadedTrackId)

            // CloudTrackMetadata overload (source_file + created_at)
            assertEquals(
                1,
                store
                    .reconcileWithCloudMetadata(
                        listOf(cloudMetadata(id = "cloud-meta", sourceFile = "other.gpz", createdAt = 1_700_000_777L)),
                    ),
            )
            map = store.tracks.value.associateBy { it.id }
            assertEquals("cloud-meta", map[c.id]!!.uploadedTrackId)
            assertEquals(1_700_000_777_000L, map[c.id]!!.uploadedAt)
            assertEquals(0, store.reconcileWithCloudMetadata(emptyList()))

            val reloaded = LocalTrackStore(filesDir).tracks.value.associateBy { it.id }
            assertEquals(map, reloaded)
        }

    // ---- iOS index.json compatibility ---------------------------------------------------------

    @Test
    fun decodesFoundationJsonShapeFromIosIndexFixture() {
        val filesDir = temp.newFolder("ios")
        val tracksDir = File(filesDir, "tracks")
        val id1 = UUID.fromString("12345678-1234-5678-9ABC-DEF012345678")
        val id2 = UUID.fromString("22345678-1234-5678-9abc-def012345679")
        val dir1 = File(tracksDir, id1.toString()).also { it.mkdirs() }
        val dir2 = File(tracksDir, id2.toString()).also { it.mkdirs() }

        // Record 1: Foundation defaults — optional keys omitted (gpxFilename, uploadedTrackId,
        // startTimestamp/endTimestamp), Date = seconds since 2001-01-01, UUID uppercase.
        File(dir1, "meta.json").writeText(
            """
            {"id":"12345678-1234-5678-9ABC-DEF012345678","sourceName":"2025-05-03_Shanghai.gpz",
             "rawFilename":"raw.gpz","downloadedAt":800000000.25,"rawByteCount":123,
             "isCompressedSource":false,
             "stats":{"pointCount":3,"distanceMeters":12.5,"durationSeconds":20,"elevationGainMeters":1.5},
             "previewCoords":[{"lat":31.23,"lon":121.47},{"lat":31.24,"lon":121.48}],
             "uploadedAt":800000100.5}
            """.trimIndent(),
        )
        File(dir1, "raw.gpz").writeBytes(byteArrayOf(1, 2, 3))

        // Record 2: all optional fields present, older downloadedAt, already uploaded.
        File(dir2, "meta.json").writeText(
            """
            {"id":"22345678-1234-5678-9abc-def012345679","sourceName":"trip.gpsl0",
             "rawFilename":"raw.gpsl0","gpxFilename":"track.gpx","downloadedAt":800000050.5,
             "rawByteCount":456,"isCompressedSource":true,
             "stats":{"pointCount":10,"distanceMeters":100.0,"durationSeconds":30,"elevationGainMeters":5.5,
                      "startTimestamp":100,"endTimestamp":130},
             "previewCoords":[{"lat":1.0,"lon":2.0}],
             "uploadedTrackId":"cloud-xyz","uploadedAt":800000200.75}
            """.trimIndent(),
        )
        File(dir2, "track.gpx").writeText("<gpx/>")

        val store = LocalTrackStore(filesDir)
        val records = store.tracks.value
        assertEquals(2, records.size)
        // Sorted by downloadedAt descending: record 2 (800000050.5) before record 1 (800000000.25).
        val r2 = records[0]
        val r1 = records[1]
        assertEquals(id1, r1.id)
        assertEquals("2025-05-03_Shanghai.gpz", r1.sourceName)
        assertEquals("raw.gpz", r1.rawFilename)
        assertNull(r1.gpxFilename)
        assertNull(store.gpxFile(r1))
        assertEquals(1_778_307_200_250L, r1.downloadedAt)
        assertEquals(123, r1.rawByteCount)
        assertFalse(r1.isCompressedSource)
        assertFalse(r1.isUploaded)
        assertNull(r1.uploadedTrackId)
        assertEquals(1_778_307_300_500L, r1.uploadedAt)
        assertEquals(TrackStats(3, 12.5, 20L, 1.5, null, null), r1.stats)
        assertEquals(listOf(PreviewCoord(31.23, 121.47), PreviewCoord(31.24, 121.48)), r1.previewCoords)
        assertEquals("2025-05-03_Shanghai", r1.displayTitle)

        assertEquals(id2, r2.id)
        assertEquals("trip.gpsl0", r2.sourceName)
        assertEquals("raw.gpsl0", r2.rawFilename)
        assertEquals("track.gpx", r2.gpxFilename)
        assertNotNull(store.gpxFile(r2))
        assertEquals(1_778_307_250_500L, r2.downloadedAt)
        assertTrue(r2.isCompressedSource)
        assertTrue(r2.isUploaded)
        assertEquals("cloud-xyz", r2.uploadedTrackId)
        assertEquals(1_778_307_400_750L, r2.uploadedAt)
        assertEquals(TrackStats(10, 100.0, 30L, 5.5, 100L, 130L), r2.stats)
        assertEquals(1, r2.previewCoords.size)

        // Re-encoding each record yields JSON that decodes back to an equal record.
        for (r in records) {
            val json = localTrackJson.encodeToString(StoredTrackRecord.serializer(), r)
            assertEquals(r, localTrackJson.decodeFromString(StoredTrackRecord.serializer(), json))
        }
        // Nullable fields are omitted on re-encode of r1.
        val r1Json = localTrackJson.encodeToString(StoredTrackRecord.serializer(), r1)
        assertFalse(r1Json.contains("\"gpxFilename\""))
        assertFalse(r1Json.contains("\"uploadedTrackId\""))
        assertTrue(r1Json.contains("\"uploadedAt\":"))
        assertFalse(r1Json.contains("null"))
        assertTrue(r1Json.contains("\"id\":\"12345678-1234-5678-9ABC-DEF012345678\""))
        // r1 GPX filename null => gpxFile(rawFile) also null when the directory has no .gpx.
        assertNull(store.gpxFile(store.rawFile(r1)))
    }

    // ---- CloudTrackStore adapter --------------------------------------------------------------

    @Test
    fun cloudTrackStoreAdapterBridgesStoreAndCloudContracts(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("adapter")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(12))
            val rec = store.saveDownloaded("adapter.gpz", raw)

            val adapter = store.asCloudTrackStore()
            assertTrue(adapter is LocalTrackStoreCloudAdapter)

            val cloudRecords = adapter.tracks
            assertEquals(1, cloudRecords.size)
            val cre = cloudRecords[0]
            assertTrue(cre is StoredTrackCloudRecord)
            assertEquals(rec.id.toString().uppercase(Locale.US), cre.id)
            assertEquals("adapter.gpz", cre.sourceName)
            assertFalse(cre.isUploaded)
            assertNull(cre.uploadedTrackId)
            assertTrue(adapter.readRawTrack(cre).contentEquals(raw))

            // Reading through a plain CloudStoredRecord (lowercase id) resolves the record by id.
            val plain =
                object : CloudStoredRecord {
                    override val id: String = rec.id.toString()
                    override val sourceName: String = "adapter.gpz"
                    override val uploadedTrackId: String? = null
                }
            assertTrue(adapter.readRawTrack(plain).contentEquals(raw))

            // Unknown record -> IOException
            val ghost =
                object : CloudStoredRecord {
                    override val id: String = "00000000-0000-0000-0000-000000000000"
                    override val sourceName: String = "ghost.gpz"
                    override val uploadedTrackId: String? = null
                }
            assertThrows(IOException::class.java) { adapter.readRawTrack(ghost) }

            // markUploaded via uppercase UUID string (CloudStoredRecord.id) and via lowercase string.
            adapter.markUploaded(cre.id, "cloud-42")
            var current = store.tracks.value.single()
            assertEquals("cloud-42", current.uploadedTrackId)
            assertNotNull(current.uploadedAt)
            assertTrue(
                store.tracks.value
                    .single()
                    .isUploaded,
            )
            assertEquals(
                "cloud-42",
                LocalTrackStore(filesDir)
                    .tracks.value
                    .single()
                    .uploadedTrackId,
            )
            assertTrue(adapter.tracks.single().isUploaded)
            // Unknown record id is ignored (no crash).
            adapter.markUploaded("00000000-0000-0000-0000-000000000000", "nope")
            assertEquals(
                "cloud-42",
                store.tracks.value
                    .single()
                    .uploadedTrackId,
            )

            // Sync reconcileWithCloudTracks(CloudTrackMetadata) updates unuploaded records.
            val second = store.saveDownloaded("second.gpz", raw)
            adapter
                .reconcileWithCloudTracks(listOf(cloudMetadata(id = "cloud-second", sourceFile = "second.gpz", createdAt = 1_700_000_900L)))
            val secondUpdated = store.tracks.value.first { it.id == second.id }
            assertEquals("cloud-second", secondUpdated.uploadedTrackId)
            assertEquals(1_700_000_900_000L, secondUpdated.uploadedAt)

            // Sync reconcile by id candidate (cloud id == candidateId of displayTitle)
            val third = store.saveDownloaded("third.gpz", raw)
            adapter.reconcileWithCloudTracks(listOf(cloudMetadata(id = "third", createdAt = 1_700_001_000L)))
            val thirdUpdated = store.tracks.value.first { it.id == third.id }
            assertEquals("third", thirdUpdated.uploadedTrackId)
            assertEquals(1_700_001_000_000L, thirdUpdated.uploadedAt)

            // Everything persisted.
            val persisted = LocalTrackStore(filesDir).tracks.value.associateBy { it.id }
            assertEquals("cloud-42", persisted[rec.id]!!.uploadedTrackId)
            assertEquals("cloud-second", persisted[second.id]!!.uploadedTrackId)
            assertEquals("third", persisted[third.id]!!.uploadedTrackId)
        }

    // ---- Concurrency / title sanitisation -----------------------------------------------------

    @Test
    fun concurrentSavesAreSerializedAndAllRecordsSurviveReload(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("concurrent")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(10))
            val records =
                (0 until 12)
                    .map { i ->
                        async(Dispatchers.Default) { store.saveDownloaded("track-$i.gpz", raw) }
                    }.awaitAll()

            assertEquals(12, records.map { it.id }.toSet().size)
            assertEquals(12, store.tracks.value.size)
            assertEquals(
                records.map { it.id }.toSet(),
                store.tracks.value
                    .map { it.id }
                    .toSet(),
            )

            val dirs = store.tracksDirectory.listFiles()!!.filter { it.isDirectory }
            assertEquals(12, dirs.size)
            for (d in dirs) {
                assertEquals(listOf("meta.json", "raw.gpz", "track.gpx"), d.list()!!.sorted())
                val meta = Json.parseToJsonElement(File(d, "meta.json").readText()).jsonObject
                assertEquals(d.name.uppercase(Locale.US), meta["id"]!!.jsonPrimitive.content)
                assertTrue(File(d, "raw.gpz").readBytes().contentEquals(raw))
            }
            val reloaded = LocalTrackStore(filesDir)
            assertEquals(12, reloaded.tracks.value.size)
            assertEquals(
                store.tracks.value
                    .map { it.id }
                    .toSet(),
                reloaded.tracks.value
                    .map { it.id }
                    .toSet(),
            )
            // Sorted by downloadedAt descending.
            val times = reloaded.tracks.value.map { it.downloadedAt }
            assertEquals(times.sortedDescending(), times)
        }

    @Test
    fun gpxTitleReplacesSlashesAndRawExtensionFollowsSource(): Unit =
        runBlocking {
            val filesDir = temp.newFolder("titles")
            val store = LocalTrackStore(filesDir)
            val raw = encodeGpzV2(samplePoints(4))
            val rec = store.saveDownloaded("dir/track:one.gpz", raw)
            assertEquals("dir/track:one", rec.displayTitle)
            assertEquals("raw.gpz", rec.rawFilename)
            val gpx = store.gpxFile(rec)!!.readText()
            assertTrue(gpx.contains("<name>dir_track:one</name>"))
            assertEquals(rec.rawByteCount, raw.size)

            // Unknown source extension is preserved (sanitised alphanumeric) as raw.<ext>; absent extension -> gpz.
            val dat = store.saveDownloaded("weird.dat", raw)
            assertEquals("raw.dat", dat.rawFilename)
            assertEquals("weird", dat.displayTitle)
            val noExt = store.saveDownloaded("noext", raw)
            assertEquals("raw.gpz", noExt.rawFilename)
            assertEquals("noext", noExt.displayTitle)
        }
}
