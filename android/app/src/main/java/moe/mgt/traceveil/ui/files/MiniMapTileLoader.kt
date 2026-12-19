package moe.mgt.traceveil.ui.files

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color as AndroidColor
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.util.Log
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.io.IOException
import java.util.Locale
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.track.PreviewCoord
import okhttp3.OkHttpClient
import okhttp3.Request

/**
 * Attribution shown on every thumbnail backed by OpenStreetMap data (tiles rendered by the
 * OpenStreetMap Germany style, `tile.openstreetmap.de`).
 */
internal const val MINI_MAP_ATTRIBUTION = "© OpenStreetMap contributors · openstreetmap.de"

/**
 * Raster tile source: the OpenStreetMap Germany style (`tile.openstreetmap.de`). The main
 * `tile.openstreetmap.org` endpoint blocks this app's shared egress network with an "Access
 * blocked" placeholder tile regardless of User-Agent, while this community mirror serves the
 * real map tiles with the same OSM data/attribution and no API key. Tiles are cached on disk.
 */
private const val MINI_MAP_TILE_URL = "https://tile.openstreetmap.de/%d/%d/%d.png"

/**
 * Descriptive User-Agent for the tile service. It identifies the app and the thumbnail use so
 * the operator can contact/throttle if needed (never masquerade as a browser).
 */
private const val MINI_MAP_USER_AGENT =
    "Traceveil-Android/1.0 (GPS track viewer; map thumbnails for offline tracks; tiles cached locally)"

/**
 * Loads and composes real OpenStreetMap raster basemap thumbnails for the local track cards.
 *
 * - Composed thumbnails are cached in memory (LRU, bytes) keyed by track/coords/GCJ/theme/size.
 * - Individual 256 px tiles are cached in memory and on disk under
 *   `cacheDir/minimap-tiles/<z>/<x>/<y>.png` (24 MB cap, 21 day expiry) so revisiting the list
 *   or reopening the app avoids refetching.
 * - At most [MAX_PARALLEL_FETCHES] tile requests run at once. Any failed tile makes the whole
 *   load return null, letting the card fall back to an offline route sketch instead of showing a
 *   map with holes; tiles that did arrive stay cached for the next attempt.
 *
 * Callers should invoke [loadThumbnail] from a coroutine; it switches to [Dispatchers.IO] itself.
 */
internal object MiniMapTileLoader {
    private const val TAG = "MiniMapTiles"
    private const val THUMBNAIL_MEMORY_BYTES = 14 * 1024 * 1024
    private const val TILE_MEMORY_BYTES = 16 * 1024 * 1024
    private const val MAX_PARALLEL_FETCHES = 4
    private const val DISK_DIR_NAME = "minimap-tiles"

    private val client: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(4, TimeUnit.SECONDS)
            .readTimeout(5, TimeUnit.SECONDS)
            .writeTimeout(4, TimeUnit.SECONDS)
            .callTimeout(8, TimeUnit.SECONDS)
            .followRedirects(true)
            .followSslRedirects(true)
            .build()
    }

    private val fetchPermits = Semaphore(MAX_PARALLEL_FETCHES)
    private val diskLock = Any()
    private val diskWrites = AtomicInteger(0)

    private val thumbnails = object : LruCache<String, Bitmap>(THUMBNAIL_MEMORY_BYTES) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.byteCount
    }

    private val tiles = object : LruCache<String, Bitmap>(TILE_MEMORY_BYTES) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.byteCount
    }

    /**
     * Returns a composed map thumbnail for [coords] at [width] x [height] pixels, or null when
     * the network / tiles are unavailable. Memory hits return immediately without IO.
     */
    suspend fun loadThumbnail(
        context: Context,
        cacheId: String,
        coords: List<PreviewCoord>,
        gcjMode: GcjCorrectionMode,
        dark: Boolean,
        width: Int,
        height: Int,
    ): ImageBitmap? = withContext(Dispatchers.IO) {
        if (coords.size < 2 || width <= 0 || height <= 0) return@withContext null
        val key = miniMapThumbnailKey(cacheId, coords, gcjMode, dark, width, height)
        thumbnails.get(key)?.let { return@withContext it.asImageBitmap() }

        val displayCoords = miniMapDisplayCoords(coords, gcjMode)
        val region = miniMapRegionForDisplay(displayCoords) ?: return@withContext null
        val viewport = miniMapViewport(region, width, height) ?: return@withContext null
        if (viewport.tiles.isEmpty()) return@withContext null

        val diskRoot = File(context.applicationContext.cacheDir, DISK_DIR_NAME)
        val fetched: List<Pair<MiniMapTile, Bitmap?>> = coroutineScope {
            viewport.tiles.map { tile ->
                async { tile to fetchTile(diskRoot, tile.zoom, tile.x, tile.y) }
            }.awaitAll()
        }
        val byCell = HashMap<Pair<Int, Int>, Bitmap>(fetched.size * 2)
        var missing = 0
        for ((tile, bitmap) in fetched) {
            if (bitmap == null) {
                missing++
                Log.w(TAG, "tile unavailable z=${tile.zoom} x=${tile.x} y=${tile.y}")
            } else {
                byCell[tile.column to tile.row] = bitmap
            }
        }
        if (missing > 0) return@withContext null

        val composed = composeMap(viewport, byCell, dark) ?: return@withContext null
        thumbnails.put(key, composed)
        composed.asImageBitmap()
    }

    private suspend fun fetchTile(diskRoot: File, zoom: Int, x: Int, y: Int): Bitmap? {
        val key = miniMapTileKey(zoom, x, y)
        tiles.get(key)?.let { return it }
        val diskFile = MiniMapDiskCache.tileFile(diskRoot, zoom, x, y)
        readDiskTile(diskFile)?.let { bitmap ->
            tiles.put(key, bitmap)
            return bitmap
        }
        return fetchPermits.withPermit {
            tiles.get(key)?.let { return@withPermit it }
            readDiskTile(diskFile)?.let { bitmap ->
                tiles.put(key, bitmap)
                return@withPermit bitmap
            }
            val bytes = downloadTileBytes(zoom, x, y)
            if (bytes == null) {
                null
            } else {
                val bitmap = decodeTile(bytes)
                if (bitmap != null) {
                    tiles.put(key, bitmap)
                    writeDiskTile(diskRoot, zoom, x, y, bytes)
                }
                bitmap
            }
        }
    }

    private fun readDiskTile(diskFile: File): Bitmap? {
        if (!diskFile.isFile || diskFile.length() <= 0L) return null
        return try {
            val bytes = diskFile.readBytes()
            val decoded = decodeTile(bytes)
            if (decoded == null) diskFile.delete()
            decoded
        } catch (_: IOException) {
            null
        }
    }

    private fun decodeTile(bytes: ByteArray): Bitmap? = try {
        if (bytes.isEmpty()) {
            null
        } else {
            val opts = BitmapFactory.Options().apply { inPreferredConfig = Bitmap.Config.ARGB_8888 }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts)?.takeIf { it.width > 0 && it.height > 0 }
        }
    } catch (_: Throwable) {
        null
    }

    private fun downloadTileBytes(zoom: Int, x: Int, y: Int): ByteArray? {
        val url = String.format(Locale.US, MINI_MAP_TILE_URL, zoom, x, y)
        val request = Request.Builder()
            .url(url)
            .header("User-Agent", MINI_MAP_USER_AGENT)
            .header("Accept", "image/png,image/*;q=0.8")
            .build()
        return try {
            client.newCall(request).execute().use { response ->
                if (!response.isSuccessful) {
                    Log.w(TAG, "tile HTTP ${response.code} z=$zoom x=$x y=$y")
                    null
                } else {
                    response.body?.bytes()?.takeIf { it.isNotEmpty() }
                }
            }
        } catch (e: IOException) {
            Log.w(TAG, "tile fetch failed z=$zoom x=$x y=$y: ${e.javaClass.simpleName}: ${e.message}")
            null
        }
    }

    private fun writeDiskTile(diskRoot: File, zoom: Int, x: Int, y: Int, bytes: ByteArray) {
        val ok = MiniMapDiskCache.writeAtomically(
            MiniMapDiskCache.tileFile(diskRoot, zoom, x, y),
            bytes,
        )
        if (!ok) return
        val writes = diskWrites.incrementAndGet()
        if (writes == 1 || writes % 12 == 0) {
            synchronized(diskLock) {
                runCatching { MiniMapDiskCache.trim(diskRoot) }
            }
        }
    }

    /**
     * Draws all fetched tiles into a fresh bitmap at their sub-pixel positions. Tiles are
     * filtered; a 0.75 px overlap hides seams between fractional tile boundaries.
     */
    private fun composeMap(
        viewport: MiniMapViewport,
        byCell: Map<Pair<Int, Int>, Bitmap>,
        dark: Boolean,
    ): Bitmap? {
        val out = try {
            Bitmap.createBitmap(viewport.width, viewport.height, Bitmap.Config.ARGB_8888)
        } catch (_: Throwable) {
            return null
        }
        val canvas = Canvas(out)
        canvas.drawColor(if (dark) AndroidColor.rgb(13, 23, 28) else AndroidColor.rgb(234, 241, 236))
        val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)
        if (dark) paint.colorFilter = ColorMatrixColorFilter(darkMapMatrix())
        val src = Rect()
        val dst = RectF()
        for (tile in viewport.tiles) {
            val bitmap = byCell[tile.column to tile.row] ?: return null
            src.set(0, 0, bitmap.width, bitmap.height)
            dst.set(tile.dest.left, tile.dest.top, tile.dest.right + 0.75f, tile.dest.bottom + 0.75f)
            canvas.drawBitmap(bitmap, src, dst, paint)
        }
        if (dark) {
            // Light scrim on top of the tinted night palette; the track overlay stays vivid.
            canvas.drawColor(AndroidColor.argb(40, 4, 12, 18))
        }
        return out
    }

    /**
     * Turns OSM's daylight palette into a muted night map: desaturate, darken with a cool slate
     * bias. Tuned on the 122dp thumbnail so water/parks/roads stay distinguishable while the
     * bright sky/emerald route and white halo remain dominant.
     */
    private fun darkMapMatrix(): ColorMatrix {
        val matrix = ColorMatrix()
        matrix.setSaturation(0.58f)
        val tint = ColorMatrix(
            floatArrayOf(
                0.52f, 0f, 0f, 0f, 6f,
                0f, 0.56f, 0f, 0f, 9f,
                0f, 0f, 0.64f, 0f, 13f,
                0f, 0f, 0f, 1f, 0f,
            ),
        )
        matrix.postConcat(tint)
        return matrix
    }
}
