package moe.mgt.traceveil.core.etl

import kotlinx.coroutines.runBlocking
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.cloud.CloudEtlException
import moe.mgt.traceveil.core.cloud.CloudFogHandle
import moe.mgt.traceveil.core.cloud.CloudRegionHandle
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.native.FogRenderStyle
import moe.mgt.traceveil.core.native.FogRendererHandle
import moe.mgt.traceveil.core.native.Gpsl0BlockIndex
import moe.mgt.traceveil.core.native.NativeFfi
import moe.mgt.traceveil.core.native.RegionRendererHandle
import moe.mgt.traceveil.core.native.RustEtlBridge
import moe.mgt.traceveil.core.native.RustEtlErrorKind
import moe.mgt.traceveil.core.native.RustEtlException
import moe.mgt.traceveil.core.native.TileRegionPair
import moe.mgt.traceveil.core.track.GpsPoint
import moe.mgt.traceveil.core.track.TrackCodec
import moe.mgt.traceveil.core.track.TrackCodecException
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Host integration tests for the JNA bridge against the real `gpsl0_ffi` library
 * (`gpsl0/target/release/gpsl0_ffi.dll` on Windows / `libgpsl0_ffi.so` on Linux/macOS).
 *
 * They are skipped when the native library or JNA's desktop dispatcher is unavailable, so plain
 * `./gradlew :app:testDebugUnitTest` stays green without native artifacts. Run with
 * `-Dtraceveil.native.lib=<abs path to gpsl0_ffi.dll>` (or env `TRACEVEIL_NATIVE_LIB`) and
 * `-Djna.boot.library.path=<dir with jnidispatch.dll>` (or env `TRACEVEIL_JNA_BOOT_PATH`).
 */
class RustNativeIntegrationTest {
    @Before
    fun requireNative() {
        assumeTrue(
            "gpsl0_ffi native library not available: ${NativeFfi.loadFailureOrNull()?.message}",
            NativeFfi.isAvailable(),
        )
    }

    // ---- fixtures -----------------------------------------------------------------------------

    private fun sampleTrackPoints(): List<GpsPoint> {
        val t0 = 1_710_000_000L
        return (0 until 120).map { i ->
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
    }

    private fun hexBytes(hex: String): ByteArray = ByteArray(hex.length / 2) { i -> hex.substring(i * 2, i * 2 + 2).toInt(16).toByte() }

    private fun canonicalGpsl0(): ByteArray =
        hexBytes(
            "4750534c300000000200120064000000060000000080000000000a163543f1014ee15f38" +
                "00f1536506199761aef4" +
                "00f15365207c2f00645ab9001e02020200004e1a437f640000",
        )

    private fun canonicalPoints(): List<GpsPoint> =
        listOf(
            GpsPoint(1_700_000_000L, 311_196_800, 1_214_730_000, 150),
            GpsPoint(1_700_000_001L, 311_196_900, 1_214_730_100, 150),
            GpsPoint(1_700_000_002L, 311_197_000, 1_214_730_200, 150),
            GpsPoint(1_700_000_003L, 311_197_000, 1_214_730_200, 150),
            GpsPoint(1_700_000_004L, 311_197_100, 1_214_730_300, 160),
            GpsPoint(1_700_000_006L, 311_197_300, 1_214_730_500, 170),
        )

    private fun u32le(
        bytes: ByteArray,
        off: Int,
    ): Long =
        (bytes[off].toLong() and 0xFF) or
            ((bytes[off + 1].toLong() and 0xFF) shl 8) or
            ((bytes[off + 2].toLong() and 0xFF) shl 16) or
            ((bytes[off + 3].toLong() and 0xFF) shl 24)

    private fun regionMetaFile(): ByteArray =
        (
            """{"rows":[""" +
                """[100,2,null,1,1,100.0,0,"CN","测试市","TestCity",121.4,31.2,121.5,31.3],""" +
                """[200,3,100,0,0,10.0,1,"CN","测试区","TestDistrict",121.4,31.2,121.5,31.3]""" +
                """]}"""
        ).toByteArray(Charsets.UTF_8)

    private fun leafVisited(
        exploredCells: Long = 12,
        exploredAreaKm2: Double = 0.003,
        visitDays: Long = 1,
        trackCount: Long = 1,
        firstTs: Long = 1_700_000_000,
        lastTs: Long = 1_700_000_100,
        heat: Double = 0.55,
    ): VisitedRegion =
        VisitedRegion(
            rid = 200,
            level = 3,
            parentRid = 100,
            country = "CN",
            nameZh = "测试区",
            nameEn = "TestDistrict",
            directChildCount = 0,
            leafChildCount = 0,
            litDirectChildren = 0,
            litLeafChildren = 0,
            areaKm2 = 10.0,
            exploredCells = exploredCells,
            exploredAreaKm2 = exploredAreaKm2,
            visitDays = visitDays,
            trackCount = trackCount,
            heat = heat,
            firstTs = firstTs,
            lastTs = lastTs,
            bbox = listOf(121.4, 31.2, 121.5, 31.3),
        )

    private fun cloudRegion(
        rid: Int,
        heat: Double,
    ): CloudVisitedRegion =
        CloudVisitedRegion(
            rid = rid,
            level = 3,
            parentRid = 100,
            country = "CN",
            nameZh = "测试区",
            nameEn = "TestDistrict",
            directChildCount = 0,
            leafChildCount = 0,
            litDirectChildren = 0,
            litLeafChildren = 0,
            areaKm2 = 10.0,
            exploredCells = 12,
            exploredAreaKm2 = 0.003,
            visitDays = 1,
            trackCount = 1,
            heat = heat,
            firstTs = 1_700_000_000,
            lastTs = 1_700_000_100,
            bbox = listOf(121.4, 31.2, 121.5, 31.3),
        )

    // ---- 1. GPZ --------------------------------------------------------------------------------

    @Test
    fun gpzRoundTripAndTolerantPrefixThroughRust() {
        val pts = sampleTrackPoints()
        val gpz = RustEtlBridge.encodeGpzV2(pts)
        assertTrue("gpz size ${gpz.size}", gpz.size > 32)
        assertEquals(0xFE.toByte(), gpz[0])

        val decoded = RustEtlBridge.decodeGpz(gpz)
        assertEquals(pts, decoded)
        assertEquals(pts.first(), decoded.first())
        assertEquals(pts.last(), decoded.last())
        assertEquals(pts, TrackCodec.decodeGpz(gpz))
        assertEquals(pts, TrackCodec.decodeTrack(gpz))

        // Tolerant prefix: corrupt trailing bytes don't lose already-decoded points.
        val withTail = gpz + byteArrayOf(0x99.toByte(), 0x01, 0x02, 0x03)
        assertEquals(pts, RustEtlBridge.decodeGpz(withTail))
        assertEquals(pts, TrackCodec.decodeGpz(withTail))

        // Empty input -> empty list; garbage -> Rust prefix decoder returns [] (tolerant, no error).
        assertTrue(RustEtlBridge.decodeGpz(ByteArray(0)).isEmpty())
        assertTrue(RustEtlBridge.decodeGpz(byteArrayOf(0x01, 0x02, 0x03)).isEmpty())
        // Reference encoder output is decodable by Rust too (cross-checked in pure tests).
    }

    // ---- 2. GPSL0 ------------------------------------------------------------------------------

    @Test
    fun gpsl0V3RoundTripAndInspectHeaderThroughRust() {
        val pts = sampleTrackPoints()
        val gpsl0 = RustEtlBridge.encodeGpsl0V3(pts)
        assertTrue(TrackCodec.isGpsl0(gpsl0))
        assertEquals("4750534c30000000", gpsl0.copyOfRange(0, 8).joinToString("") { "%02x".format(it.toInt() and 0xFF) })
        assertTrue("gpsl0 size ${gpsl0.size}", gpsl0.size > 32)

        val track = RustEtlBridge.decodeGpsl0(gpsl0)
        val meta = track.meta
        assertEquals(2L, meta.version)
        assertEquals(22L, meta.modelId)
        assertEquals(120L, meta.nPoints)
        assertEquals(120L, meta.outPoints)
        assertEquals(120, track.points.size)
        assertEquals(1, meta.nBlocks)
        assertEquals(1, meta.blockIndex.size)
        assertEquals(32768L, meta.blockPoints)
        assertEquals(0L, meta.syncBlocks)
        assertEquals(gpsl0.size.toLong(), meta.byteLength)
        assertEquals(0L, meta.flagsMode and 1L) // tier0 false (not every coord is a multiple of 1e7)
        assertTrue(meta.hasAlt)
        assertFalse(meta.altDamped)
        assertTrue(meta.coordMode in 0..3)
        assertTrue(meta.coordQuantum > 0 && 10_000_000L % meta.coordQuantum == 0L)
        assertTrue(meta.altQuantum > 0 && 10L % meta.altQuantum == 0L)
        // Full block index sanity
        val block = meta.blockIndex[0]
        assertEquals(pts.first().timestamp, block.startTs)
        assertEquals(pts.last().timestamp, block.endTs)
        assertEquals(120L, block.pointCount)
        // Block index starts right after the 36-byte file header.
        assertTrue(block.byteOffset >= 36L + 10L)
        assertTrue(block.byteLength > 0)
        assertEquals(meta.byteLength, block.byteOffset + block.byteLength)

        // Timestamps exact; coordinates within one quantum (lossless when quantum == 1).
        for (i in pts.indices) {
            assertEquals("timestamp[$i]", pts[i].timestamp, track.points[i].timestamp)
            val dLat = Math.abs(track.points[i].lat1e7 - pts[i].lat1e7).toLong()
            val dLon = Math.abs(track.points[i].lon1e7 - pts[i].lon1e7).toLong()
            val dAlt = Math.abs(track.points[i].alt1e1 - pts[i].alt1e1).toLong()
            assertTrue("lat diff $dLat > ${meta.coordQuantum}", dLat <= meta.coordQuantum)
            assertTrue("lon diff $dLon > ${meta.coordQuantum}", dLon <= meta.coordQuantum)
            assertTrue("alt diff $dAlt > ${meta.altQuantum}", dAlt <= meta.altQuantum)
        }
        // TrackCodec routes by "GPSL0" magic and returns the same points.
        assertEquals(track.points, TrackCodec.decodeGpsl0(gpsl0))
        assertEquals(track.points, TrackCodec.decodeTrack(gpsl0))
        // decodeGpsl0Points convenience
        assertEquals(track.points, RustEtlBridge.decodeGpsl0Points(gpsl0))

        // inspectHeader: same meta but outPoints = 0 and no point arrays.
        val inspected = RustEtlBridge.inspectHeader(gpsl0)
        assertEquals(0L, inspected.outPoints)
        assertEquals(meta.version, inspected.version)
        assertEquals(meta.flagsMode, inspected.flagsMode)
        assertEquals(meta.coordQuantum, inspected.coordQuantum)
        assertEquals(meta.altQuantum, inspected.altQuantum)
        assertEquals(meta.nPoints, inspected.nPoints)
        assertEquals(meta.blockPoints, inspected.blockPoints)
        assertEquals(meta.syncBlocks, inspected.syncBlocks)
        assertEquals(meta.nBlocks, inspected.nBlocks)
        assertEquals(meta.modelId, inspected.modelId)
        assertEquals(meta.headerCrc32, inspected.headerCrc32)
        assertEquals(meta.indexCrc32, inspected.indexCrc32)
        assertEquals(meta.byteLength, inspected.byteLength)
        assertEquals(meta.blockIndex, inspected.blockIndex)

        // Empty encode returns empty bytes.
        assertTrue(RustEtlBridge.encodeGpsl0V3(emptyList()).isEmpty())
    }

    @Test
    fun canonicalGpsl0VectorMatchesDocumentedMetaAndPoints() {
        val bytes = canonicalGpsl0()
        assertEquals(71, bytes.size)
        val track = RustEtlBridge.decodeGpsl0(bytes)
        val meta = track.meta
        assertEquals(2L, meta.version)
        assertEquals(22L, meta.modelId)
        assertEquals(2, meta.coordMode)
        assertEquals(100L, meta.coordQuantum)
        assertEquals(10L, meta.altQuantum)
        assertFalse(meta.altDamped)
        assertFalse(meta.tier0)
        assertTrue(meta.hasAlt)
        // FFI flags_mode = has_alt(2) | coord_mode(2) << 8
        assertEquals(0x202L, meta.flagsMode)
        assertEquals(6L, meta.nPoints)
        assertEquals(6L, meta.outPoints)
        assertEquals(32768L, meta.blockPoints)
        assertEquals(0L, meta.syncBlocks)
        assertEquals(1, meta.nBlocks)
        assertEquals(71L, meta.byteLength)
        assertEquals(0x01f14335L, meta.headerCrc32)
        assertEquals(0x385fe14eL, meta.indexCrc32)
        assertEquals(
            listOf(Gpsl0BlockIndex(1_700_000_000L, 1_700_000_006L, 6L, 46L, 25L, 0xf4ae6197L)),
            meta.blockIndex,
        )
        assertEquals(canonicalPoints(), track.points)

        val inspected = RustEtlBridge.inspectHeader(bytes)
        assertEquals(0L, inspected.outPoints)
        assertEquals(meta.blockIndex, inspected.blockIndex)
        assertEquals(meta.headerCrc32, inspected.headerCrc32)
        assertEquals(meta.indexCrc32, inspected.indexCrc32)
        assertEquals(meta.modelId, inspected.modelId)
        assertEquals(meta.coordMode, inspected.coordMode)
    }

    @Test
    fun gpsl0ErrorsAreReadableAndTyped() {
        val garbage = "GPSL0\u0000\u0000\u0000not-a-valid-stream".toByteArray(Charsets.ISO_8859_1)
        val ex = assertThrows(RustEtlException::class.java) { RustEtlBridge.decodeGpsl0(garbage) }
        assertEquals(RustEtlErrorKind.RUST_ERROR, ex.kind)
        assertNotNull(ex.rustMessage)
        assertTrue(ex.message!!.startsWith("Rust ETL 错误: "))
        assertTrue(ex.message!!.contains("GPSL0"))
        assertEquals("Rust ETL 错误: ${ex.rustMessage}", ex.message)

        val inspectEx = assertThrows(RustEtlException::class.java) { RustEtlBridge.inspectHeader(garbage) }
        assertEquals(RustEtlErrorKind.RUST_ERROR, inspectEx.kind)

        val tcEx = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeGpsl0(garbage) }
        assertEquals("GPSL0 解码失败: ${ex.rustMessage}", tcEx.message)

        // Empty input: gpsl0_decode rejects an empty stream.
        val emptyEx = assertThrows(RustEtlException::class.java) { RustEtlBridge.decodeGpsl0(ByteArray(0)) }
        assertEquals(RustEtlErrorKind.RUST_ERROR, emptyEx.kind)
        // Truncated valid stream (cut the tail) -> CRC/index/truncated error, never a crash.
        val truncated = canonicalGpsl0().copyOfRange(0, 50)
        val truncEx = assertThrows(RustEtlException::class.java) { RustEtlBridge.decodeGpsl0(truncated) }
        assertEquals(RustEtlErrorKind.RUST_ERROR, truncEx.kind)
        // Bit flip inside payload -> CRC mismatch.
        val flipped = canonicalGpsl0().also { it[it.size - 1] = (it[it.size - 1].toInt() xor 0x01).toByte() }
        val flipEx = assertThrows(RustEtlException::class.java) { RustEtlBridge.decodeGpsl0(flipped) }
        assertEquals(RustEtlErrorKind.RUST_ERROR, flipEx.kind)
        // Plain garbage (not GPSL0 magic) routed by TrackCodec as GPZ -> GPZ error.
        val badGpz = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeTrack(byteArrayOf(7, 7, 7)) }
        assertTrue(badGpz.message!!.startsWith("GPZ 解码失败"))
    }

    // ---- 3. Summary / stats --------------------------------------------------------------------

    @Test
    fun summaryAndTrackCodecStatsMatchRust() {
        val pts = sampleTrackPoints()
        val summary = RustEtlBridge.computeSummary(pts)
        assertEquals(120, summary.pointCount)
        assertTrue("distanceM=${summary.distanceM}", summary.distanceM > 1000.0)
        assertEquals(238L, summary.durationS)
        assertTrue("elevGainM=${summary.elevGainM}", summary.elevGainM > 20.0)
        assertEquals(15.0, summary.minEle, 0.0)
        assertEquals(44.0, summary.maxEle, 0.0)
        assertEquals(1_710_000_000L, summary.startTime)
        assertEquals(1_710_000_238L, summary.endTime)
        assertEquals(31.2304, summary.minLat, 0.0)
        assertEquals(31.2304 + 119 * 0.00008, summary.maxLat, 1e-9)
        assertEquals(121.4737, summary.minLon, 0.0)
        assertEquals(121.4737 + 119 * 0.00006, summary.maxLon, 1e-9)

        assertTrue(summary.overviewCoords.isNotEmpty())
        val totalVerts = summary.overviewCoords.sumOf { it.size }
        assertTrue("total overview vertices $totalVerts", totalVerts in 2..260)
        for (seg in summary.overviewCoords) {
            for (p in seg) assertEquals(2, p.size)
        }
        // Overview is [lon, lat], rounded to 1e-5.
        val firstPt = summary.overviewCoords.first().first()
        assertEquals(121.4737, firstPt[0], 1e-5)
        assertEquals(31.2304, firstPt[1], 1e-5)
        val lastPt = summary.overviewCoords.last().last()
        assertEquals(121.4737 + 119 * 0.00006, lastPt[0], 1e-5)
        assertEquals(31.2304 + 119 * 0.00008, lastPt[1], 1e-5)

        // Empty input -> zeroed summary, empty overview.
        val empty = RustEtlBridge.computeSummary(emptyList())
        assertEquals(0, empty.pointCount)
        assertEquals(0.0, empty.distanceM, 0.0)
        assertEquals(0L, empty.durationS)
        assertEquals(0.0, empty.elevGainM, 0.0)
        assertTrue(empty.overviewCoords.isEmpty())

        // TrackCodec.computeStats prefers Rust summary.
        val stats = TrackCodec.computeStats(pts)
        assertEquals(summary.pointCount, stats.pointCount)
        assertEquals(summary.distanceM, stats.distanceMeters, 0.0)
        assertEquals(summary.durationS, stats.durationSeconds)
        assertEquals(summary.elevGainM, stats.elevationGainMeters, 0.0)
        assertEquals(summary.startTime, stats.startTimestamp)
        assertEquals(summary.endTime, stats.endTimestamp)
        // Single point summary: zero distance, zero duration.
        val single = RustEtlBridge.computeSummary(listOf(pts[0]))
        assertEquals(1, single.pointCount)
        assertEquals(0.0, single.distanceM, 0.0)
        assertEquals(0L, single.durationS)
        assertEquals(pts[0].altitudeM, single.minEle, 0.0)
    }

    // ---- 4. Fog rasterize / merge / render handle ----------------------------------------------

    @Test
    fun rasterizeMergeAndFogHandleRender() {
        val pts = sampleTrackPoints()
        val tiles = RustEtlBridge.rasterizeTrackFogBin(pts)
        assertArrayEquals(tiles, RustEtlBridge.rasterizeTrackFog(pts))
        val headers = RustEtlBridge.parseTrackTileHeaders(tiles)
        assertTrue("expected at least one Z15 tile", headers.isNotEmpty())
        assertEquals(4 + headers.size * 528, tiles.size)
        // BTreeMap order -> ascending tile keys
        assertEquals(headers.map { it.tileKey }.sorted(), headers.map { it.tileKey })
        assertEquals(headers.size, headers.map { it.tileKey }.toSet().size)
        val around = CoordTransform.z15TileKeysAround(31.2304, 121.4737, 2).toSet()
        assertTrue(headers.any { it.tileKey in around })
        for (h in headers) {
            assertTrue(h.pointCount > 0)
            assertTrue(h.firstTs in 1_710_000_000L..1_710_000_238L)
            assertTrue(h.lastTs in 1_710_000_000L..1_710_000_238L)
            assertTrue(h.firstTs <= h.lastTs)
            assertEquals(4, h.compactTuple.size)
            assertEquals(h.tileKey, h.compactTuple[0])
            // tile key decodes to the Z15 tile covering the track region
            val (tx, ty) = CoordTransform.decodeTileKey(h.tileKey)
            assertTrue(tx in 27439..27442)
            assertTrue(ty in 13388..13391)
        }

        // Empty / out-of-range / invalid TrackTiles handling
        assertArrayEquals(byteArrayOf(0, 0, 0, 0), RustEtlBridge.rasterizeTrackFogBin(emptyList()))
        assertTrue(RustEtlBridge.parseTrackTileHeaders(ByteArray(0)).isEmpty())
        assertTrue(RustEtlBridge.parseTrackTileHeaders(byteArrayOf(0, 0, 0, 0)).isEmpty())
        assertTrue(RustEtlBridge.parseTrackTileHeaders(byteArrayOf(2, 0, 0, 0, 1, 2)).isEmpty())
        val polar = listOf(GpsPoint(1L, 900_000_000, 1_214_737_000, 0)) // lat=90 out of Mercator validity
        val polarTiles = RustEtlBridge.rasterizeTrackFogBin(polar)
        assertEquals(4, polarTiles.size)
        assertTrue(RustEtlBridge.parseTrackTileHeaders(polarTiles).isEmpty())

        // Merge into new FGP1 pack
        val fog = RustEtlBridge.mergeFogPack(ByteArray(0), tiles, incrementVisitCount = true)
        assertEquals("FGP1", String(fog, 0, 4, Charsets.US_ASCII))
        assertEquals(1L, u32le(fog, 4))
        assertEquals(headers.size.toLong(), u32le(fog, 8))
        assertTrue(u32le(fog, 12) > 0)
        assertEquals(16 + headers.size * (8 + 512), fog.size)

        // FogRendererHandle: stats + render through CloudFogHandle and typed overloads.
        val handle = FogRendererHandle(fog)
        try {
            assertEquals(1L, handle.stats.version)
            assertEquals(headers.size.toLong(), handle.stats.tileCount)
            assertTrue(handle.stats.totalCells > 0)
            assertTrue(handle.stats.exploredAreaKm2 > 0.0)
            assertFalse(handle.isClosed)

            val rgba = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 215)
            assertEquals(262_144, rgba.size)
            assertFalse("fog tile should contain cleared/affected pixels", isUniform(rgba))
            assertTrue("some pixel alpha should be > 0", rgba.indices.any { it % 4 == 3 && (rgba[it].toInt() and 0xFF) > 0 })
            // Macro path z <= 12 and iOS anchor tiles also return 256x256 buffers.
            assertEquals(262_144, handle.renderTileRgba(12, 3430, 1673, FogRenderStyle.DARK, 215).size)
            assertEquals(262_144, handle.renderTileRgba(14, 13721, 6689, FogRenderStyle.DARK, 215).size)
            // Deterministic
            assertArrayEquals(rgba, handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 215))

            // Styles differ (background colors); the renderer uses raw WGS-84 sampling.
            val dark = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 255)
            val midnight = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.MIDNIGHT, 255)
            val paper = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.PAPER, 255)
            assertFalse(dark.contentEquals(midnight))
            assertFalse(dark.contentEquals(paper))
            assertFalse(midnight.contentEquals(paper))

            // style Int overload (CloudFogHandle contract): returns null on failure, bytes otherwise.
            val viaInt = handle.renderTileRgba(14, 13720, 6694, 0, 215)
            assertNotNull(viaInt)
            assertArrayEquals(rgba, viaInt)
            // Unknown wire style falls back to dark in Rust (matches `_` arm).
            assertNotNull(handle.renderTileRgba(14, 13720, 6694, 99, 215))
            // Negative coordinates: typed throws, Int overload returns null.
            assertThrows(IllegalArgumentException::class.java) {
                handle.renderTileRgba(-1, 0, 0, FogRenderStyle.DARK, 215)
            }
            assertNull(handle.renderTileRgba(-1, 0, 0, 0, 215))
            assertNull(handle.renderTileRgbaOrNull(0, 0, -1, FogRenderStyle.DARK, 215))

            // CloudFogHandle interface view
            val cloud: CloudFogHandle = handle
            assertEquals(headers.size.toLong(), cloud.stats.tileCount)
            val cloudBytes = cloud.renderTileRgba(14, 13720, 6694, 0, 215)
            assertNotNull(cloudBytes)
            assertEquals(262_144, cloudBytes!!.size)
        } finally {
            handle.close()
        }
        assertTrue(handle.isClosed)
        assertThrows(IllegalStateException::class.java) {
            handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 215)
        }
        assertNull(handle.renderTileRgba(14, 13720, 6694, 0, 215))
        handle.close() // idempotent
    }

    private fun isUniform(rgba: ByteArray): Boolean {
        if (rgba.size < 4) return true
        for (i in 4 until rgba.size) {
            if (rgba[i] != rgba[i % 4]) return false
        }
        return true
    }

    @Test
    fun fogHandleBackgroundStylesOpacityAndLifecycle() {
        val pts = sampleTrackPoints()
        val tiles = RustEtlBridge.rasterizeTrackFogBin(pts)
        val fog = RustEtlBridge.mergeFogPack(ByteArray(0), tiles, incrementVisitCount = true)

        val handle = FogRendererHandle(fog)
        try {
            // Opacity 0 -> uniform transparent premultiplied RGBA.
            val zero = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 0)
            assertTrue("opacity 0 must be uniform", isUniform(zero))
            assertEquals(0, zero[0].toInt())
            assertEquals(0, zero[1].toInt())
            assertEquals(0, zero[2].toInt())
            assertEquals(0, zero[3].toInt())

            // Style colors at opacity 255: (51,65,85), (2,6,23), (15,23,42), opaque.
            for ((style, expected) in listOf(
                FogRenderStyle.DARK to byteArrayOf(15, 23, 42, 255.toByte()),
                FogRenderStyle.MIDNIGHT to byteArrayOf(51, 65, 85, 255.toByte()),
                FogRenderStyle.PAPER to byteArrayOf(2, 6, 23, 255.toByte()),
            )) {
                // A tile far away from Shanghai renders pure background.
                val far = handle.renderTileRgba(10, 1, 1, style, 255)
                assertTrue("far tile should be uniform background for $style", isUniform(far))
                assertArrayEquals(expected, far.copyOfRange(0, 4))
                // far=11? ensure this tile truly has no fog: tile z10 x=1 y=1 covers mid-Pacific
            }

            // Opacity clamping: >255 behaves as 255; negative behaves as 0.
            assertArrayEquals(
                handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 255),
                handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 999),
            )
            val neg = handle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, -5)
            assertTrue(isUniform(neg))
            assertEquals(0, neg[3].toInt())
        } finally {
            handle.close()
        }

        // Empty pack: uniform premultiplied background with the requested opacity.
        val emptyHandle = FogRendererHandle(ByteArray(0))
        try {
            assertEquals(0L, emptyHandle.stats.tileCount)
            assertEquals(0L, emptyHandle.stats.totalCells)
            assertEquals(0.0, emptyHandle.stats.exploredAreaKm2, 0.0)
            val bg = emptyHandle.renderTileRgba(14, 13720, 6694, FogRenderStyle.DARK, 215)
            assertTrue(isUniform(bg))
            // pr = (15*215+127)/255 = 13, pg = (23*215+127)/255 = 19, pb = (42*215+127)/255 = 35, a = 215
            assertArrayEquals(byteArrayOf(13, 19, 35, 215.toByte()), bg.copyOfRange(0, 4))
        } finally {
            emptyHandle.close()
        }

        // Invalid FGP1 bytes fall back to an empty pack inside tv_fog_handle_new (iOS parity).
        val invalidHandle = FogRendererHandle(byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16))
        try {
            assertEquals(0L, invalidHandle.stats.tileCount)
            val bg = invalidHandle.renderTileRgba(0, 0, 0, FogRenderStyle.DARK, 255)
            assertTrue(isUniform(bg))
        } finally {
            invalidHandle.close()
        }

        // use {} closes deterministically.
        val used = FogRendererHandle(fog)
        val tileCount = used.use { it.stats.tileCount }
        assertTrue(tileCount > 0)
        assertTrue(used.isClosed)
        assertNull(used.renderTileRgba(14, 13720, 6694, 0, 215))
    }

    @Test
    fun fogMergeIncrementalAndErrorPaths() {
        val pts = sampleTrackPoints()
        val tiles = RustEtlBridge.rasterizeTrackFogBin(pts)
        val base = RustEtlBridge.mergeFogPack(ByteArray(0), tiles, incrementVisitCount = true)

        // Merging the same tiles again without increment keeps cell counts, OR-ing bits is idempotent.
        val mergedNoInc = RustEtlBridge.mergeFogPack(base, tiles, incrementVisitCount = false)
        assertEquals(base.size, mergedNoInc.size)
        val h1 = FogRendererHandle(base).use { it.stats }
        val h2 = FogRendererHandle(mergedNoInc).use { it.stats }
        assertEquals(h1.tileCount, h2.tileCount)
        assertEquals(h1.totalCells, h2.totalCells)
        assertEquals(h1.exploredAreaKm2, h2.exploredAreaKm2, 0.0)

        val mergedInc = RustEtlBridge.mergeFogPack(base, tiles, incrementVisitCount = true)
        assertEquals(base.size, mergedInc.size)
        val h3 = FogRendererHandle(mergedInc).use { it.stats }
        assertEquals(h1.tileCount, h3.tileCount)
        assertEquals(h1.totalCells, h3.totalCells)
        assertFalse(base.contentEquals(mergedInc)) // visit_count u16 bumped

        // Empty (zero-tile) TrackTiles is a valid input producing an empty 16-byte FGP1 pack.
        val emptyFog = RustEtlBridge.mergeFogPack(ByteArray(0), byteArrayOf(0, 0, 0, 0), incrementVisitCount = false)
        assertEquals(16, emptyFog.size)
        assertEquals("FGP1", String(emptyFog, 0, 4, Charsets.US_ASCII))
        FogRendererHandle(emptyFog).use { assertEquals(0L, it.stats.tileCount) }

        // Invalid base FGP1 header -> Rust error.
        val badBase =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.mergeFogPack(ByteArray(16), tiles, true)
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badBase.kind)
        assertTrue(badBase.message!!.contains("FGP1") || badBase.rustMessage!!.contains("FGP1"))
        // Truncated TrackTiles -> Rust error.
        val badTiles =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.mergeFogPack(ByteArray(0), byteArrayOf(1, 0, 0, 0, 0), true)
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badTiles.kind)
        // Empty TrackTiles (len 0) is invalid for merge (Rust decode rejects it).
        val zeroLen =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.mergeFogPack(ByteArray(0), ByteArray(0), true)
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, zeroLen.kind)
        // Truncated base FGP1 (magic + count but no data) -> Rust error.
        assertThrows(RustEtlException::class.java) {
            RustEtlBridge.mergeFogPack(base.copyOfRange(0, 20), tiles, true)
        }
    }

    // ---- 5. Region handle ----------------------------------------------------------------------

    @Test
    fun regionHandleRendersShroudAndValidatesInputs() {
        val empty = RegionRendererHandle()
        // Ocean / empty MVT tile -> uniform shroud; any out_size is clamped to 64..512.
        val small =
            empty.renderRegionTileRgba(
                ByteArray(0),
                layerId = 1,
                tileZ = 4,
                tileX = 13,
                tileY = 6,
                mvtZ = 4,
                mvtX = 13,
                mvtY = 6,
                shroudAlpha = 180,
                selectedRid = 0L,
                outSize = 256,
            )
        try {
            assertEquals(256 * 256 * 4, small.size)
            assertTrue("empty MVT should be uniform shroud", isUniform(small))
            assertTrue((small[3].toInt() and 0xFF) > 0)

            // CloudRegionHandle contract (Int selectedRid + nullable return)
            val cloud: CloudRegionHandle = empty
            val cloudRgba =
                cloud.renderRegionTileRgba(
                    ByteArray(0),
                    1,
                    4,
                    13,
                    6,
                    4,
                    13,
                    6,
                    180,
                    0,
                    256,
                )
            assertNotNull(cloudRgba)
            assertArrayEquals(small, cloudRgba)

            val big =
                empty.renderRegionTileRgba(
                    ByteArray(0),
                    3,
                    4,
                    13,
                    6,
                    4,
                    13,
                    6,
                    90,
                    0L,
                    outSize = 512,
                )
            assertEquals(512 * 512 * 4, big.size)
            // Clamping: 32 -> 64, 1000 -> 512
            assertEquals(64 * 64 * 4, empty.renderRegionTileRgba(ByteArray(0), 0, 0, 0, 0, 0, 0, 0, 0, 0L, 32).size)
            assertEquals(512 * 512 * 4, empty.renderRegionTileRgba(ByteArray(0), 0, 0, 0, 0, 0, 0, 0, 0, 0L, 1000).size)

            // Deterministic
            assertArrayEquals(
                small,
                empty.renderRegionTileRgba(ByteArray(0), 1, 4, 13, 6, 4, 13, 6, 180, 0L, 256),
            )

            // Invalid arguments: typed overload throws, nullable contract returns null.
            assertThrows(IllegalArgumentException::class.java) {
                empty.renderRegionTileRgba(ByteArray(0), 1, -1, 0, 0, 0, 0, 0, 180, 0L, 256)
            }
            assertThrows(IllegalArgumentException::class.java) {
                empty.renderRegionTileRgba(ByteArray(0), 1, 0, 0, 0, 0, 0, -1, 180, 0L, 256)
            }
            assertThrows(IllegalArgumentException::class.java) {
                empty.renderRegionTileRgba(ByteArray(0), 1, 0, 0, 0, 0, 0, 0, 180, -1L, 256)
            }
            assertNull(cloud.renderRegionTileRgba(ByteArray(0), 1, -1, 0, 0, 0, 0, 0, 180, 0, 256))
        } finally {
            empty.close()
        }
        assertThrows(IllegalStateException::class.java) {
            empty.renderRegionTileRgba(ByteArray(0), 1, 0, 0, 0, 0, 0, 0, 180, 0L, 256)
        }
        assertNull(empty.renderRegionTileRgba(ByteArray(0), 1, 0, 0, 0, 0, 0, 0, 180, 0, 256))
        empty.close() // idempotent

        // Handle built from cloud DTOs / ETL regions / explicit heats; empty MVT gives the same shroud.
        val fromCloud = RegionRendererHandle(listOf(cloudRegion(200, 0.8), cloudRegion(100, 0.4)))
        val fromEtl = RegionRendererHandle.fromVisitedRegions(listOf(leafVisited()))
        val fromHeats = RegionRendererHandle.fromRegionHeats(listOf(RegionHeat(200, 1.0f)))
        val fromArrays = RegionRendererHandle.fromArrays(longArrayOf(200L, 100L), floatArrayOf(0.8f, 0.4f))
        RegionRendererHandle.fromArrays(longArrayOf(-5L), floatArrayOf(1f)).use { /* negative rid clamps to 0 */ }
        for (h in listOf(fromCloud, fromEtl, fromHeats, fromArrays)) {
            try {
                val rgba =
                    h.renderRegionTileRgba(
                        ByteArray(0),
                        0,
                        4,
                        13,
                        6,
                        4,
                        13,
                        6,
                        180,
                        0L,
                        256,
                    )
                assertEquals(256 * 256 * 4, rgba.size)
                // No MVT -> same uniform shroud regardless of heat table.
                assertArrayEquals(small, rgba)
            } finally {
                h.close()
            }
        }
        assertThrows(IllegalArgumentException::class.java) {
            RegionRendererHandle.fromArrays(longArrayOf(1L), floatArrayOf(1f, 2f))
        }
    }

    // ---- 6. MVT tile / z15 helpers -------------------------------------------------------------

    @Test
    fun classifyMvtTileGuardsAndZ15TileKeys() {
        // Swift guards: empty mvt or empty keys -> [] without entering Rust.
        assertTrue(RustEtlBridge.classifyMvtTile(ByteArray(0), longArrayOf(1L)).isEmpty())
        assertTrue(RustEtlBridge.classifyMvtTile(ByteArray(0), listOf(1L)).isEmpty())
        assertTrue(RustEtlBridge.classifyMvtTile(byteArrayOf(1), emptyList()).isEmpty())
        assertTrue(RustEtlBridge.classifyMvtTile(byteArrayOf(1), IntArray(0)).isEmpty())
        assertTrue(RustEtlBridge.classifyMvtTile(byteArrayOf(1), LongArray(0)).isEmpty())

        // Tile keys beyond u32 are rejected before calling native code.
        assertThrows(IllegalArgumentException::class.java) {
            RustEtlBridge.classifyMvtTile(byteArrayOf(1), longArrayOf(0x1_0000_0000L))
        }
        assertThrows(IllegalArgumentException::class.java) {
            RustEtlBridge.classifyMvtTile(byteArrayOf(1), listOf(-1L))
        }

        // z15TileKeysAround matches the pure CoordTransform implementation.
        val keys = RustEtlBridge.z15TileKeysAround(31.2304, 121.4737)
        assertEquals(9, keys.size)
        assertEquals(CoordTransform.z15TileKeysAround(31.2304, 121.4737, 1), keys)
        val centerKey = CoordTransform.encodeTileKey(27440, 13389)
        assertTrue(keys.contains(centerKey))
        assertEquals(listOf(centerKey), RustEtlBridge.z15TileKeysAround(31.2304, 121.4737, 0))
        assertEquals(9, RustEtlBridge.z15TileKeysAround(31.2304, 121.4737, 1).toSet().size)
        // Keys fit u32 and byte round trip through classifyMvtTile argument conversion.
        assertTrue(keys.all { it in 0L..0xFFFFFFFFL })
    }

    // ---- 7. Region classification / rebuild ----------------------------------------------------

    @Test
    fun classifyTrackRegionsAndCloudAdapterRoundTrip() {
        val pts = sampleTrackPoints()
        val tiles = RustEtlBridge.rasterizeTrackFogBin(pts)
        val headers = RustEtlBridge.parseTrackTileHeaders(tiles)
        val tileMap: Map<Long, Long> = headers.associate { it.tileKey to 200L }
        val metaFile = regionMetaFile()
        val totalPts = headers.sumOf { maxOf(1L, it.pointCount) }
        val minFirst = headers.minOf { it.firstTs }
        val maxLast = headers.maxOf { it.lastTs }

        val result =
            RustEtlBridge.classifyTrackRegions(
                trackStartTime = 1_710_000_000L,
                trackEndTime = 1_710_000_238L,
                trackTilesBin = tiles,
                tileKeyToRid = tileMap,
                metaFileData = metaFile,
                existingVisited = emptyList(),
            )

        // trackRegions: rows sorted by rid, leaf 200 + parent 100 both aggregate the tile point counts.
        assertEquals(2, result.trackRegions.size)
        assertEquals(
            listOf(100L, totalPts, minFirst, maxLast),
            result.trackRegions[0],
        )
        assertEquals(
            listOf(200L, totalPts, minFirst, maxLast),
            result.trackRegions[1],
        )
        val rows = result.trackRegionRows
        assertEquals(TrackRegionRow(100, totalPts, minFirst, maxLast), rows[0])
        assertEquals(TrackRegionRow(200, totalPts, minFirst, maxLast), rows[1])

        // visitedRegions sorted by level ASC -> parent (level 2, rid 100) before leaf (level 3, rid 200).
        assertEquals(2, result.visitedRegions.size)
        val parent = result.visitedRegions[0]
        val leaf = result.visitedRegions[1]
        assertEquals(100L, parent.rid)
        assertEquals(2, parent.level)
        assertNull(parent.parentRid)
        assertEquals("测试市", parent.nameZh)
        assertEquals("TestCity", parent.nameEn)
        assertEquals("CN", parent.country)
        assertEquals(100.0, parent.areaKm2, 0.0)
        assertEquals(1L, parent.directChildCount)
        assertEquals(1L, parent.leafChildCount)
        assertEquals(1L, parent.litDirectChildren)
        assertEquals(1L, parent.litLeafChildren)
        assertEquals(1L, parent.visitDays)
        assertEquals(1L, parent.trackCount)
        assertTrue(parent.heat in 0.2..1.0)
        assertEquals(listOf(121.4, 31.2, 121.5, 31.3), parent.bbox)

        assertEquals(200L, leaf.rid)
        assertEquals(3, leaf.level)
        assertEquals(100L, leaf.parentRid)
        assertEquals("测试区", leaf.nameZh)
        assertEquals("TestDistrict", leaf.nameEn)
        assertEquals(10.0, leaf.areaKm2, 0.0)
        assertEquals(0L, leaf.directChildCount)
        assertEquals(0L, leaf.leafChildCount)
        assertEquals(0L, leaf.litDirectChildren)
        assertEquals(0L, leaf.litLeafChildren)
        assertTrue("exploredCells=${leaf.exploredCells}", leaf.exploredCells > 0)
        assertTrue("exploredAreaKm2=${leaf.exploredAreaKm2}", leaf.exploredAreaKm2 > 0.0)
        assertEquals(1L, leaf.visitDays)
        assertEquals(1L, leaf.trackCount)
        assertTrue(leaf.heat in 0.2..1.0)
        assertEquals(minFirst, leaf.firstTs)
        assertEquals(maxLast, leaf.lastTs)
        assertEquals(leaf.exploredCells, parent.exploredCells)
        assertEquals(leaf.exploredAreaKm2, parent.exploredAreaKm2, 0.0)
        assertEquals(minFirst, parent.firstTs)
        assertEquals(maxLast, parent.lastTs)

        // Existing leaf state merge (iOS classifyUploadedTrackRegions previous-state branch).
        val previous =
            leafVisited(
                exploredCells = 50,
                exploredAreaKm2 = 1.0,
                visitDays = 2,
                trackCount = 3,
                firstTs = 1_600_000_000,
                lastTs = 1_650_000_000,
                heat = 0.4,
            )
        val merged =
            RustEtlBridge.classifyTrackRegions(
                trackStartTime = 1_710_000_000L,
                trackEndTime = 1_710_000_238L,
                trackTilesBin = tiles,
                tileKeyToRid = tileMap,
                metaFileData = metaFile,
                existingVisited = listOf(previous),
            )
        val mergedLeaf = merged.visitedRegions.first { it.rid == 200L }
        assertEquals(50L + leaf.exploredCells, mergedLeaf.exploredCells)
        assertEquals(Math.round((1.0 + leaf.exploredAreaKm2) * 1000.0) / 1000.0, mergedLeaf.exploredAreaKm2, 1e-9)
        assertEquals(3L, mergedLeaf.visitDays) // 2 + 1 since new last_ts > prev.last_ts
        assertEquals(4L, mergedLeaf.trackCount) // 3 + 1
        assertEquals(1_600_000_000L, mergedLeaf.firstTs)
        assertEquals(maxLast, mergedLeaf.lastTs)
        val mergedParent = merged.visitedRegions.first { it.rid == 100L }
        assertEquals(mergedLeaf.exploredCells, mergedParent.exploredCells)
        assertEquals(mergedLeaf.exploredAreaKm2, mergedParent.exploredAreaKm2, 1e-9)

        // Request builder contains verbatim meta JSON, u32 pair arrays and explicit parentRid null.
        val req =
            RustEtlBridge.buildClassifyTrackRegionsRequest(
                trackStartTime = 1_710_000_000L,
                trackEndTime = 1_710_000_238L,
                tileKeyToRid = tileMap,
                metaFileData = metaFile,
                existingVisited =
                    listOf(
                        VisitedRegion(
                            rid = 1,
                            level = 0,
                            parentRid = null,
                            country = "CN",
                            nameZh = "中国",
                            nameEn = "China",
                            directChildCount = 34,
                            leafChildCount = 2800,
                            litDirectChildren = 0,
                            litLeafChildren = 0,
                            areaKm2 = 100.0,
                            exploredCells = 0,
                            exploredAreaKm2 = 0.0,
                            visitDays = 0,
                            trackCount = 0,
                            heat = 0.2,
                            firstTs = 0,
                            lastTs = 0,
                            bbox = listOf(73.0, 18.0, 135.0, 53.0),
                        ),
                    ),
            )
        val reqText = req.toString(Charsets.UTF_8)
        assertTrue(reqText.startsWith("{\"trackStartTime\":1710000000,\"trackEndTime\":1710000238,\"tileKeyToRid\":[["))
        assertTrue(reqText.contains("\"metaFile\":{\"rows\":["))
        assertTrue(reqText.contains("\"existingVisited\":[{"))
        assertTrue(reqText.contains("\"parentRid\":null"))
        assertTrue(reqText.endsWith("}]}"))
        // Invalid request JSON and bad TrackTiles surface as Rust errors.
        val badReq =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.classifyTrackRegionsRaw("{not-json".toByteArray(), tiles)
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badReq.kind)
        val badTiles =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.classifyTrackRegionsRaw(req, byteArrayOf(1, 2, 3))
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badTiles.kind)

        // CloudEtl adapter: raw req -> cloud DTOs, plus the other interface methods.
        val adapter = RustCloudEtlAdapter()
        runBlocking {
            val cloud = adapter.classifyTrackRegions(req, tiles)
            assertEquals(result.trackRegions, cloud.trackRegions)
            // Result contains the affected regions (parent 100 + leaf 200), not unrelated existing rows.
            assertEquals(2, cloud.visitedRegions.size)
            assertEquals(100, cloud.visitedRegions[0].rid)
            assertNull(cloud.visitedRegions[0].parentRid)
            assertEquals(200, cloud.visitedRegions[1].rid)
            assertEquals(100, cloud.visitedRegions[1].parentRid)

            val cloudFull =
                adapter.classifyTrackRegions(
                    RustEtlBridge.buildClassifyTrackRegionsRequest(
                        1_710_000_000L,
                        1_710_000_238L,
                        tileMap,
                        metaFile,
                        emptyList(),
                    ),
                    tiles,
                )
            assertEquals(2, cloudFull.visitedRegions.size)
            assertEquals(100, cloudFull.visitedRegions[0].rid)
            assertNull(cloudFull.visitedRegions[0].parentRid)
            assertEquals(200, cloudFull.visitedRegions[1].rid)
            assertEquals(100, cloudFull.visitedRegions[1].parentRid)
            assertEquals("测试区", cloudFull.visitedRegions[1].nameZh)
            assertEquals(leaf.exploredCells, cloudFull.visitedRegions[1].exploredCells)
            assertEquals(leaf.heat, cloudFull.visitedRegions[1].heat, 0.0)
            assertEquals(result.trackRegions, cloudFull.trackRegions)

            // decodeTrack: GPSL0, GPZ, empty, tolerant GPZ garbage, fatal GPSL0 error wrapping.
            val gpsl0 = RustEtlBridge.encodeGpsl0V3(pts)
            assertEquals(120, adapter.decodeTrack(gpsl0).size)
            val gpz = RustEtlBridge.encodeGpzV2(pts)
            assertEquals(pts, adapter.decodeTrack(gpz))
            assertTrue(adapter.decodeTrack(ByteArray(0)).isEmpty())
            assertTrue(adapter.decodeTrack(byteArrayOf(0x01, 0x02)).isEmpty())
            val cloudErr =
                try {
                    adapter.decodeTrack("GPSL0\u0000\u0000\u0000bad".toByteArray(Charsets.ISO_8859_1))
                    null
                } catch (e: CloudEtlException) {
                    e
                }
            assertNotNull("bad GPSL0 must raise CloudEtlException", cloudErr)
            assertTrue(cloudErr!!.message!!.contains("GPSL0"))

            // encode / summary / rasterize / merge / classifyMvtTile
            val encodedAgain = adapter.encodeGpsl0V3(pts)
            assertEquals(gpsl0.size, encodedAgain.size)
            val cloudSummary = adapter.computeSummary(pts)
            assertEquals(summaryFor(pts).distanceM, cloudSummary.distanceM, 0.0)
            assertEquals(120, cloudSummary.pointCount)
            assertEquals(238L, cloudSummary.durationS)
            val adapterTiles = adapter.rasterizeTrackFogBin(pts)
            assertArrayEquals(tiles, adapterTiles)
            val adapterFog = adapter.mergeFogPack(ByteArray(0), adapterTiles, true)
            assertEquals(fogSize(tiles), adapterFog.size)
            assertTrue(adapter.classifyMvtTile(ByteArray(0), longArrayOf(1L)).isEmpty())
            // A minimal MVT containing a zero-length layer (field 3, LEN 0) has no regions -> no pairs.
            assertTrue(adapter.classifyMvtTile(byteArrayOf(0x1A, 0x00), longArrayOf(1L, 2L)).isEmpty())
        }
    }

    private fun summaryFor(pts: List<GpsPoint>) = RustEtlBridge.computeSummary(pts)

    private fun fogSize(tiles: ByteArray): Int = RustEtlBridge.mergeFogPack(ByteArray(0), tiles, true).size

    @Test
    fun rebuildVisitedRegionsRoundTrip() {
        val pts = sampleTrackPoints()
        val tiles = RustEtlBridge.rasterizeTrackFogBin(pts)
        val headers = RustEtlBridge.parseTrackTileHeaders(tiles)
        val fog = RustEtlBridge.mergeFogPack(ByteArray(0), tiles, incrementVisitCount = true)
        val tileMap = headers.associate { it.tileKey to 200L }
        val metaFile = regionMetaFile()

        val tracks = listOf(RebuildTrackInput(trackId = "t1", date = "2025-05-03", tiles = headers))
        val rebuilt = RustEtlBridge.rebuildVisitedRegions(tracks, tileMap, metaFile, fog)
        assertEquals(2, rebuilt.visitedRegions.size)
        val parent = rebuilt.visitedRegions[0]
        val leaf = rebuilt.visitedRegions[1]
        assertEquals(100L, parent.rid)
        assertEquals(2, parent.level)
        assertNull(parent.parentRid)
        assertEquals("测试市", parent.nameZh)
        assertEquals(1L, parent.litDirectChildren)
        assertEquals(1L, parent.litLeafChildren)
        assertEquals(1L, parent.visitDays) // one distinct date "2025-05-03"
        assertEquals(1L, parent.trackCount)
        assertEquals(200L, leaf.rid)
        assertEquals(3, leaf.level)
        assertEquals(100L, leaf.parentRid)
        assertEquals("测试区", leaf.nameZh)
        assertEquals(1L, leaf.visitDays)
        assertEquals(1L, leaf.trackCount)
        assertTrue(leaf.exploredCells > 0)
        assertTrue(leaf.exploredAreaKm2 > 0.0)
        assertEquals(leaf.exploredCells, parent.exploredCells)
        assertEquals(leaf.exploredAreaKm2, parent.exploredAreaKm2, 1e-9)
        assertEquals(headers.minOf { it.firstTs }, leaf.firstTs)
        assertEquals(headers.maxOf { it.lastTs }, leaf.lastTs)
        assertEquals(leaf.firstTs, parent.firstTs)
        assertEquals(leaf.lastTs, parent.lastTs)

        // trackRegions rows: [rid, trackId, cellCount, firstTs, lastTs] for leaf and parent.
        assertEquals(2, rebuilt.trackRegions.size)
        val totalPts = headers.sumOf { maxOf(1L, it.pointCount) }
        val leafRow = rebuilt.trackRegions.first { it.rid == 200L }
        val parentRow = rebuilt.trackRegions.first { it.rid == 100L }
        assertEquals("t1", leafRow.trackId)
        assertEquals("t1", parentRow.trackId)
        assertEquals(totalPts, leafRow.cellCount)
        assertEquals(totalPts, parentRow.cellCount)
        assertEquals(headers.minOf { it.firstTs }, leafRow.firstTs)
        assertEquals(headers.maxOf { it.lastTs }, leafRow.lastTs)

        // Raw request error paths
        val badReq =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.rebuildVisitedRegionsRaw("{bad".toByteArray(), fog)
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badReq.kind)
        // Rust `decode_fog_pack` treats <16 bytes as an empty pack, so a >=16-byte bad magic is
        // the error path (Invalid FGP1 fog pack header).
        val badFog =
            assertThrows(RustEtlException::class.java) {
                RustEtlBridge.rebuildVisitedRegions(tracks, tileMap, metaFile, ByteArray(16) { 1 })
            }
        assertEquals(RustEtlErrorKind.RUST_ERROR, badFog.kind)
    }

    // ---- 8. Tile header binary sanity ----------------------------------------------------------

    @Test
    fun parseTrackTileHeadersReadsLittleEndianFields() {
        // Hand-built TrackTiles: count=2, each 528 B; only first 16 B of each record are headers.
        val out = ByteArrayOutputStream()

        fun le32(v: Long) =
            byteArrayOf(
                (v and 0xFF).toByte(),
                ((v ushr 8) and 0xFF).toByte(),
                ((v ushr 16) and 0xFF).toByte(),
                ((v ushr 24) and 0xFF).toByte(),
            )
        out.write(le32(2))
        // record 1
        out.write(le32(0x8001_2345L))
        out.write(le32(10))
        out.write(le32(100))
        out.write(le32(200))
        out.write(ByteArray(512) { 0xAB.toByte() })
        // record 2
        out.write(le32(0xFFFF_FFFFL))
        out.write(le32(0x8000_0000L))
        out.write(le32(0xFFFF_FFFFL))
        out.write(le32(42))
        out.write(ByteArray(512) { 7 })
        val bin = out.toByteArray()
        val parsed = RustEtlBridge.parseTrackTileHeaders(bin)
        assertEquals(2, parsed.size)
        assertEquals(0x8001_2345L, parsed[0].tileKey)
        assertEquals(0x8001, parsed[0].tx)
        assertEquals(0x2345, parsed[0].ty)
        assertEquals(10L, parsed[0].pointCount)
        assertEquals(100L, parsed[0].firstTs)
        assertEquals(200L, parsed[0].lastTs)
        assertEquals(listOf(0x8001_2345L, 10L, 100L, 200L), parsed[0].compactTuple)
        assertEquals(0xFFFF_FFFFL, parsed[1].tileKey)
        assertEquals(65535, parsed[1].tx)
        assertEquals(65535, parsed[1].ty)
        assertEquals(0x8000_0000L, parsed[1].pointCount)
        assertEquals(0xFFFF_FFFFL, parsed[1].firstTs)
        assertEquals(42L, parsed[1].lastTs)
        // One byte short -> empty list (Swift guard)
        assertTrue(RustEtlBridge.parseTrackTileHeaders(bin.copyOfRange(0, bin.size - 1)).isEmpty())
        // Watermark field offsets used by the FFI helper stay in sync.
        val bb = ByteBuffer.wrap(bin).order(ByteOrder.LITTLE_ENDIAN)
        assertEquals(2, bb.getInt(0))
    }
}
