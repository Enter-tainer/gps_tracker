package moe.mgt.traceveil.ui.explore

import moe.mgt.traceveil.core.cloud.CloudRegionHandle
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.HttpURLConnection
import java.net.URL

class OverlayTileServerTest {
    private fun get(
        port: Int,
        path: String,
    ): HttpURLConnection =
        (URL("http://127.0.0.1:$port$path").openConnection() as HttpURLConnection).apply {
            connectTimeout = 3_000
            readTimeout = 3_000
            requestMethod = "GET"
        }

    @Test
    fun regionVectorRouteServesRawMvtBytesAndEmptyTilesAs204() {
        val payload = byteArrayOf(0x1a, 0x05, 0x0a, 0x01, 0x41, 0x12, 0x00)
        val calls =
            java.util.concurrent.atomic
                .AtomicInteger(0)
        OverlayTileServer { z, x, y ->
            calls.incrementAndGet()
            if (z == 5 && x == 26 && y == 13) payload else ByteArray(0)
        }.use { server ->
            assertTrue(server.updateSnapshot(MapDataSnapshot()))

            val present = get(server.port, "/regions/5/26/13.mvt")
            assertEquals(200, present.responseCode)
            assertEquals("application/x-protobuf", present.contentType)
            assertArrayEquals(payload, present.inputStream.readBytes())

            val empty = get(server.port, "/regions/5/26/14.mvt")
            assertEquals(204, empty.responseCode)
            assertNull(empty.contentType)

            // The proxy caches raw tiles: a second request for the same tile does not refetch.
            val cached = get(server.port, "/regions/5/26/13.mvt")
            assertEquals(200, cached.responseCode)
            assertArrayEquals(payload, cached.inputStream.readBytes())
            assertEquals(2, calls.get())

            val outOfRange = get(server.port, "/regions/11/0/0.mvt")
            assertEquals(404, outOfRange.responseCode)
        }
    }

    @Test
    fun regionVectorTransientFailureIsNotCachedAndLaterSuccessIsCached() {
        val payload = byteArrayOf(0x1a, 0x02, 0x0a, 0x00)
        val calls =
            java.util.concurrent.atomic
                .AtomicInteger(0)
        OverlayTileServer { _, _, _ ->
            if (calls.incrementAndGet() == 1) throw IllegalStateException("transient network failure")
            payload
        }.use { server ->
            assertTrue(server.updateSnapshot(MapDataSnapshot()))

            val failed = get(server.port, "/regions/5/26/13.mvt")
            assertEquals(204, failed.responseCode)
            failed.disconnect()
            assertEquals(1, calls.get())

            // The transient failure must not poison the vector cache: retry reaches the fetcher.
            val retried = get(server.port, "/regions/5/26/13.mvt")
            assertEquals(200, retried.responseCode)
            assertArrayEquals(payload, retried.inputStream.readBytes())
            retried.disconnect()
            assertEquals(2, calls.get())

            // The non-empty successful tile is cached for subsequent requests.
            val cached = get(server.port, "/regions/5/26/13.mvt")
            assertEquals(200, cached.responseCode)
            assertArrayEquals(payload, cached.inputStream.readBytes())
            cached.disconnect()
            assertEquals(2, calls.get())
        }
    }

    @Test
    fun regionVectorExplicitEmptyTileRemains204ButIsNotPermanentlyCached() {
        val payload = byteArrayOf(0x1a, 0x02, 0x12, 0x00)
        val calls =
            java.util.concurrent.atomic
                .AtomicInteger(0)
        OverlayTileServer { _, _, _ ->
            if (calls.incrementAndGet() == 1) ByteArray(0) else payload
        }.use { server ->
            assertTrue(server.updateSnapshot(MapDataSnapshot()))

            val empty = get(server.port, "/regions/5/26/14.mvt")
            assertEquals(204, empty.responseCode)
            assertNull(empty.contentType)
            empty.disconnect()
            assertEquals(1, calls.get())

            // A tile that was empty/failed once can appear on a later request (e.g. after
            // connectivity returns or a server update); only non-empty bytes are cached.
            val later = get(server.port, "/regions/5/26/14.mvt")
            assertEquals(200, later.responseCode)
            assertEquals("application/x-protobuf", later.contentType)
            assertArrayEquals(payload, later.inputStream.readBytes())
            later.disconnect()
            assertEquals(2, calls.get())

            val cached = get(server.port, "/regions/5/26/14.mvt")
            assertEquals(200, cached.responseCode)
            assertArrayEquals(payload, cached.inputStream.readBytes())
            cached.disconnect()
            assertEquals(2, calls.get())
        }
    }

    @Test
    fun regionRasterEmptyMvtIsNotCachedAndRetriesUntilNonEmpty() {
        val calls =
            java.util.concurrent.atomic
                .AtomicInteger(0)
        OverlayTileServer { _, _, _ ->
            if (calls.incrementAndGet() == 1) ByteArray(0) else byteArrayOf(0x1a, 0x02, 0x0a, 0x00)
        }.use { server ->
            server.rgbaEncoder = { rgba, _ -> rgba }
            assertTrue(
                server.updateSnapshot(
                    MapDataSnapshot(
                        strategy = MapOverlayStrategy.REGIONS_ONLY,
                        regionHandle = rasterRegionHandle(),
                    ),
                ),
            )

            // Empty MVT (e.g. wrapped fetch failure) renders a shroud-only placeholder but must
            // not be cached as a successful region tile.
            val first = get(server.port, "/overlay/5/26/13.png")
            assertEquals(200, first.responseCode)
            val firstBytes = first.inputStream.readBytes()
            first.disconnect()
            assertEquals(1, calls.get())

            val retried = get(server.port, "/overlay/5/26/13.png")
            assertEquals(200, retried.responseCode)
            val retriedBytes = retried.inputStream.readBytes()
            retried.disconnect()
            assertEquals("empty region MVT raster must be fetched again", 2, calls.get())
            assertFalse("retry with MVT should render a different tile", firstBytes.contentEquals(retriedBytes))

            // Once the region MVT was non-empty, the rendered PNG is cached normally.
            val cached = get(server.port, "/overlay/5/26/13.png")
            assertEquals(200, cached.responseCode)
            assertArrayEquals(retriedBytes, cached.inputStream.readBytes())
            cached.disconnect()
            assertEquals(2, calls.get())
        }
    }

    private fun rasterRegionHandle(): CloudRegionHandle =
        object : CloudRegionHandle {
            override fun renderRegionTileRgba(
                mvtData: ByteArray,
                layerId: Int,
                tileZ: Int,
                tileX: Int,
                tileY: Int,
                mvtZ: Int,
                mvtX: Int,
                mvtY: Int,
                shroudAlpha: Int,
                selectedRid: Int,
                outSize: Int,
            ): ByteArray {
                val fill = if (mvtData.isNotEmpty()) 0xE0.toByte() else 0x30
                return ByteArray(outSize * outSize * 4) { fill }
            }

            override fun close() = Unit
        }
}
