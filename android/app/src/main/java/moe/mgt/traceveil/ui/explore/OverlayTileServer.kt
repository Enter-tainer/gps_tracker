package moe.mgt.traceveil.ui.explore

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import java.io.BufferedOutputStream
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.util.Collections
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.roundToInt

/**
 * A tiny loopback-only HTTP server for map overlays:
 * - `/overlay/{z}/{x}/{y}.png?k={generation}`: Rust fog / region RGBA tiles encoded as PNG for MapLibre's raster source.
 * - `/regions/{z}/{x}/{y}.mvt`: raw administrative-region MVT bytes (from the cloud cache/fetcher) for
 *   MapLibre's native vector source, so boundaries stay crisp at every zoom.
 *
 * The server binds 127.0.0.1 on an ephemeral port, accepts only GET, never reaches off-device.
 */
class OverlayTileServer(
    private val mvtFetcher: suspend (z: Int, x: Int, y: Int) -> ByteArray,
) : AutoCloseable {
    /** PNG encoder seam; tests substitute a pure encoder because android.graphics is stubbed on JVM. */
    internal var rgbaEncoder: (ByteArray, Int) -> ByteArray? = RgbaPng::encode
    private val running = AtomicBoolean(true)
    private val serverSocket = ServerSocket(0, 32, InetAddress.getByName("127.0.0.1")).apply { reuseAddress = true }
    val port: Int get() = serverSocket.localPort

    private val acceptThread = Thread({ acceptLoop() }, "traceveil-tile-accept").apply { isDaemon = true }
    private val workers: ExecutorService =
        Executors.newFixedThreadPool(4) { r ->
            Thread(r, "traceveil-tile-worker").apply { isDaemon = true }
        }
    private val cache =
        Collections.synchronizedMap(
            object : LinkedHashMap<String, ByteArray>(96, 0.75f, true) {
                override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ByteArray>?): Boolean = size > 320
            },
        )
    private val rawRegionCache =
        Collections.synchronizedMap(
            object : LinkedHashMap<String, ByteArray>(64, 0.75f, true) {
                override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ByteArray>?): Boolean = size > 512
            },
        )

    @Volatile private var snapshot: MapDataSnapshot? = null

    @Volatile private var generation: Long = 1L

    init {
        acceptThread.start()
    }

    fun currentUrlTemplate(): String = "http://127.0.0.1:$port/overlay/{z}/{x}/{y}.png?k=$generation"

    /** Tile template for the native MapLibre [org.maplibre.android.style.sources.VectorSource] of admin regions. */
    fun currentRegionUrlTemplate(): String = "http://127.0.0.1:$port/regions/{z}/{x}/{y}.mvt"

    /** Returns true when the overlay-affecting part changed and the raster source must be re-pointed. */
    fun updateSnapshot(next: MapDataSnapshot): Boolean {
        val old = snapshot
        val changed =
            old == null || old.overlayKey != next.overlayKey ||
                old.fogHandle !== next.fogHandle || old.regionHandle !== next.regionHandle
        val regionsChanged = old == null || old.regionHandle !== next.regionHandle
        if (changed) {
            generation++
            cache.clear()
        }
        if (regionsChanged) rawRegionCache.clear()
        snapshot = next
        return changed
    }

    private fun acceptLoop() {
        while (running.get()) {
            try {
                val socket = serverSocket.accept()
                if (!running.get()) {
                    socket.close()
                    break
                }
                workers.execute { handleClient(socket) }
            } catch (_: Exception) {
                if (!running.get()) break
            }
        }
    }

    private fun handleClient(socket: Socket) {
        try {
            socket.soTimeout = 4_000
            val reader = BufferedReader(InputStreamReader(socket.getInputStream(), StandardCharsets.ISO_8859_1))
            val requestLine = reader.readLine() ?: return
            // Drain headers.
            while (true) {
                val line = reader.readLine() ?: break
                if (line.isEmpty()) break
            }
            val parts = requestLine.split(" ")
            if (parts.size < 2 || parts[0] != "GET") {
                respond(socket, 405, "text/plain", "Method Not Allowed".toByteArray())
                return
            }
            val rawPath = parts[1].substringBefore("?")
            val overlay = PATH_REGEX.matchEntire(rawPath)
            if (overlay != null) {
                val z = overlay.groupValues[1].toIntOrNull()?.coerceIn(0, 20) ?: return
                val x = overlay.groupValues[2].toIntOrNull() ?: return
                val y = overlay.groupValues[3].toIntOrNull() ?: return
                val n = 1 shl z
                if (x !in 0 until n || y !in 0 until n) {
                    respond(socket, 404, "text/plain", "Out of range".toByteArray())
                    return
                }
                val png = renderTile(z, x, y) ?: RgbaPng.transparentPng
                respond(socket, 200, "image/png", png)
                return
            }
            val region = REGION_PATH_REGEX.matchEntire(rawPath)
            if (region != null) {
                val z = region.groupValues[1].toIntOrNull() ?: return
                val x = region.groupValues[2].toIntOrNull() ?: return
                val y = region.groupValues[3].toIntOrNull() ?: return
                val n = 1 shl z
                if (z !in 0..10 || x !in 0 until n || y !in 0 until n) {
                    respond(socket, 404, "text/plain", "Out of range".toByteArray())
                    return
                }
                val tile = regionVectorTile(z, x, y)
                val bytes = tile ?: ByteArray(0)
                if (bytes.isEmpty()) {
                    respond(socket, 204, "application/x-protobuf", ByteArray(0))
                } else {
                    respond(socket, 200, "application/x-protobuf", bytes)
                }
                return
            }
            respond(socket, 404, "text/plain", "Not Found".toByteArray())
        } catch (_: Exception) {
            try {
                respond(socket, 500, "text/plain", "Error".toByteArray())
            } catch (_: Exception) {
            }
        } finally {
            try {
                socket.close()
            } catch (_: Exception) {
            }
        }
    }

    private fun renderTile(
        z: Int,
        x: Int,
        y: Int,
    ): ByteArray? {
        val snap = snapshot ?: return null
        if (snap.strategy == MapOverlayStrategy.NONE) return null
        val gen = generation
        val key = "${gen}_${z}_${x}_$y"
        cache[key]?.let { return it }
        // Region-rendered fallback tiles are only cacheable once the MVT bytes are known to be
        // non-empty. An empty result here can mean a failed/timed-out fetch (the fetcher wrapper
        // folds failures to an empty array), in which case renderRegionTileRgba produces only a
        // uniform shroud; caching that PNG would hide all region shapes until the generation
        // changes. Fog-only tiles and non-empty region tiles keep their normal cache behavior.
        var cacheable = true

        val rgba: ByteArray =
            try {
                if (snap.strategy.shouldRenderRegion(z)) {
                    val handle = snap.regionHandle ?: return null
                    val layerId = snap.strategy.regionLayerId(z)
                    val mvtZ = minOf(10, z)
                    val shift = (z - mvtZ).coerceAtLeast(0)
                    val mvtX = x shr shift
                    val mvtY = y shr shift
                    val fetched: ByteArray? =
                        runBlocking { withTimeoutOrNull(3_800L) { runCatching { mvtFetcher(mvtZ, mvtX, mvtY) }.getOrNull() } }
                    val mvt: ByteArray = fetched ?: ByteArray(0)
                    if (mvt.isEmpty()) cacheable = false
                    val shroudFactor = if (snap.strategy == MapOverlayStrategy.REGIONS_ONLY) 0.68 else 0.86
                    val shroudAlpha = (snap.fogOpacity * shroudFactor).roundToInt().coerceIn(50, 235)
                    handle.renderRegionTileRgba(
                        mvtData = mvt,
                        layerId = layerId,
                        tileZ = z,
                        tileX = x,
                        tileY = y,
                        mvtZ = mvtZ,
                        mvtX = mvtX,
                        mvtY = mvtY,
                        shroudAlpha = shroudAlpha,
                        selectedRid = snap.selectedRegionRid,
                        outSize = 256,
                    )
                } else {
                    snap.fogHandle?.renderTileRgba(
                        z = z,
                        x = x,
                        y = y,
                        style = snap.fogStyle.wire,
                        opacity = snap.fogOpacity,
                    )
                }
            } catch (_: Throwable) {
                null
            } ?: return null

        val png = rgbaEncoder(rgba, 256) ?: return null
        if (cacheable && generation == gen) cache[key] = png
        return png
    }

    /**
     * Raw region vector tile bytes. Only non-empty successful tiles are cached; genuine empty
     * tiles (ocean 204/404) and transient failures/timeouts stay uncached so the next request can
     * retry instead of permanently poisoning the vector region layer until the snapshot changes.
     */
    private fun regionVectorTile(
        z: Int,
        x: Int,
        y: Int,
    ): ByteArray? {
        if (snapshot == null) return null
        val key = "$z/$x/$y"
        rawRegionCache[key]?.let { return it }
        val fetched: ByteArray? =
            try {
                runBlocking { withTimeoutOrNull(12_000L) { mvtFetcher(z, x, y) } }
            } catch (_: Throwable) {
                null
            }
        if (fetched == null || fetched.isEmpty()) return ByteArray(0)
        rawRegionCache[key] = fetched
        return fetched
    }

    private fun respond(
        socket: Socket,
        status: Int,
        contentType: String,
        body: ByteArray,
    ) {
        val reason =
            when (status) {
                200 -> "OK"
                204 -> "No Content"
                404 -> "Not Found"
                405 -> "Method Not Allowed"
                else -> "Error"
            }
        val header =
            if (status == 204) {
                "HTTP/1.1 $status $reason\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 $status $reason\r\nContent-Type: $contentType\r\nContent-Length: ${body.size}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            }
        val out = BufferedOutputStream(socket.getOutputStream())
        out.write(header.toByteArray(StandardCharsets.ISO_8859_1))
        if (status != 204) out.write(body)
        out.flush()
    }

    override fun close() {
        if (!running.compareAndSet(true, false)) return
        try {
            serverSocket.close()
        } catch (_: Exception) {
        }
        workers.shutdownNow()
        cache.clear()
    }

    companion object {
        private val PATH_REGEX = Regex("^/overlay/(\\d+)/(\\d+)/(\\d+)\\.png$")
        private val REGION_PATH_REGEX = Regex("^/regions/(\\d+)/(\\d+)/(\\d+)\\.mvt$")
    }
}
