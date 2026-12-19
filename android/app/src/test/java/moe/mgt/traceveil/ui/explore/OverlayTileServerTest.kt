package moe.mgt.traceveil.ui.explore

import java.net.HttpURLConnection
import java.net.URL
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OverlayTileServerTest {
    private fun get(port: Int, path: String): HttpURLConnection =
        (URL("http://127.0.0.1:$port$path").openConnection() as HttpURLConnection).apply {
            connectTimeout = 3_000
            readTimeout = 3_000
            requestMethod = "GET"
        }

    @Test
    fun regionVectorRouteServesRawMvtBytesAndEmptyTilesAs204() {
        val payload = byteArrayOf(0x1a, 0x05, 0x0a, 0x01, 0x41, 0x12, 0x00)
        val calls = java.util.concurrent.atomic.AtomicInteger(0)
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
}
