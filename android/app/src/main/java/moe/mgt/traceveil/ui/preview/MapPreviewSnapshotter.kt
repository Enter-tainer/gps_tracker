package moe.mgt.traceveil.ui.preview

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.maplibre.android.MapLibre
import org.maplibre.android.camera.CameraPosition
import org.maplibre.android.geometry.LatLng
import org.maplibre.android.snapshotter.MapSnapshotter
import java.io.File
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.resume

/**
 * Renders static OpenFreeMap previews with MapLibre's headless [MapSnapshotter] and caches the
 * finished bitmap. The UI only displays the cached image and draws live/track overlays with
 * [MapPreviewProjection], so list cards and the Dashboard preview do not keep a live MapView
 * mounted.
 *
 * MapLibre 13.8's MapSnapshotter runs entirely offscreen (no MapView, no SurfaceView); callers
 * pass the physical viewport in pixels plus display density and receive a bitmap with the same
 * Web-Mercator camera as the full-screen map styles. Both memory (LRU) and disk (PNG, LRU/TTL)
 * caches are keyed by [mapPreviewCacheKey]. Rendering is serialized to bound native memory.
 */
internal object MapPreviewSnapshotter {
    private const val TAG = "MapPreviewSnapshotter"
    internal const val DEFAULT_TIMEOUT_MS: Long = 9_000L
    private const val CACHE_DIR_NAME = "map_previews_v1"
    private const val MEMORY_CACHE_BYTES = 16 * 1024 * 1024
    private const val DISK_CACHE_BYTES = 32L * 1024 * 1024
    private const val DISK_TTL_MS = 21L * 24 * 60 * 60 * 1000

    private val renderMutex = Mutex()
    private val lastTrimAt = AtomicLong(0L)
    private val memory =
        object : LruCache<String, Bitmap>(MEMORY_CACHE_BYTES) {
            override fun sizeOf(
                key: String,
                value: Bitmap,
            ): Int = value.byteCount
        }

    suspend fun load(
        context: Context,
        request: MapPreviewRequest,
        timeoutMs: Long = DEFAULT_TIMEOUT_MS,
    ): ImageBitmap? {
        if (!previewRequestIsValid(request)) return null
        val app = context.applicationContext
        val key = mapPreviewCacheKey(request)
        memory.get(key)?.let { if (!it.isRecycled) return it.asImageBitmap() }

        val diskFile = diskFile(app, key)
        withContext(Dispatchers.IO) { readDisk(diskFile) }?.let { cached ->
            memory.put(key, cached)
            return cached.asImageBitmap()
        }

        return renderMutex.withLock {
            memory.get(key)?.let { if (!it.isRecycled) return@withLock it.asImageBitmap() }
            withContext(Dispatchers.IO) { readDisk(diskFile) }?.let { cached ->
                memory.put(key, cached)
                return@withLock cached.asImageBitmap()
            }
            val rendered = renderOnMain(app, request, timeoutMs) ?: return@withLock null
            withContext(Dispatchers.IO) {
                writeDisk(app, diskFile, rendered)
                maybeTrimDisk(app)
            }
            memory.put(key, rendered)
            rendered.asImageBitmap()
        }
    }

    private suspend fun renderOnMain(
        app: Context,
        request: MapPreviewRequest,
        timeoutMs: Long,
    ): Bitmap? =
        withContext(Dispatchers.Main.immediate) {
            withTimeoutOrNull(timeoutMs.coerceAtLeast(500L)) {
                val styleJson =
                    if (request.style.url == null) {
                        withContext(Dispatchers.IO) {
                            runCatching {
                                app.assets
                                    .open("map_style_satellite.json")
                                    .bufferedReader()
                                    .use { it.readText() }
                            }.getOrNull()
                        }
                    } else {
                        null
                    }
                suspendCancellableCoroutine { cont ->
                    var snapshotter: MapSnapshotter? = null
                    val mainHandler = Handler(Looper.getMainLooper())
                    try {
                        MapLibre.getInstance(app)
                        val dpW = snapshotDpSize(request.widthPx, request.density)
                        val dpH = snapshotDpSize(request.heightPx, request.density)
                        val options =
                            MapSnapshotter
                                .Options(dpW, dpH)
                                .withPixelRatio(request.density)
                                .withCameraPosition(
                                    CameraPosition
                                        .Builder()
                                        .target(LatLng(request.camera.latitude, request.camera.longitude))
                                        .zoom(request.camera.zoom)
                                        .bearing(0.0)
                                        .tilt(0.0)
                                        .build(),
                                ).withLogo(false)
                                .withAttribution(false)
                        if (request.style.url != null) {
                            options.withStyle(request.style.url)
                        } else if (styleJson != null) {
                            options.withStyleJson(styleJson)
                        } else {
                            if (cont.isActive) cont.resume(null)
                            return@suspendCancellableCoroutine
                        }
                        val created = MapSnapshotter(app, options)
                        snapshotter = created
                        cont.invokeOnCancellation {
                            mainHandler.post { runCatching { created.cancel() } }
                        }
                        created.start(
                            { snapshot ->
                                val bitmap = snapshot.bitmap
                                if (cont.isActive) {
                                    cont.resume(bitmap?.takeIf { !it.isRecycled && it.width > 0 && it.height > 0 })
                                }
                            },
                            { reason ->
                                Log.w(TAG, "snapshot failed for ${mapPreviewCacheKey(request)}: $reason")
                                if (cont.isActive) cont.resume(null)
                            },
                        )
                    } catch (e: Exception) {
                        Log.w(TAG, "snapshot threw: ${e.message}")
                        if (cont.isActive) cont.resume(null)
                    }
                }
            }
        }

    private fun diskDir(app: Context): File = File(app.cacheDir, CACHE_DIR_NAME).apply { if (!exists()) mkdirs() }

    private fun diskFile(
        app: Context,
        key: String,
    ): File {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray(Charsets.UTF_8))
        val name = digest.joinToString("") { String.format(Locale.US, "%02x", it) }.take(32)
        return File(diskDir(app), "$name.png")
    }

    private fun readDisk(file: File): Bitmap? {
        if (!file.isFile || file.length() <= 0L) return null
        if (System.currentTimeMillis() - file.lastModified() > DISK_TTL_MS) {
            file.delete()
            return null
        }
        return try {
            BitmapFactory.decodeFile(file.absolutePath)?.also { file.setLastModified(System.currentTimeMillis()) }
        } catch (e: Exception) {
            runCatching { file.delete() }
            null
        }
    }

    private fun writeDisk(
        app: Context,
        target: File,
        bitmap: Bitmap,
    ) {
        val tmp = File(target.parentFile, "${target.name}.${System.nanoTime()}.tmp")
        try {
            FileOutputStream(tmp).use { out ->
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) return
                out.flush()
                runCatching { out.fd.sync() }
            }
            if (!tmp.renameTo(target)) {
                tmp.copyTo(target, overwrite = true)
                tmp.delete()
            }
        } catch (e: Exception) {
            Log.w(TAG, "cache write failed: ${e.message}")
            runCatching { tmp.delete() }
        }
    }

    private fun maybeTrimDisk(app: Context) {
        val now = System.currentTimeMillis()
        val previous = lastTrimAt.get()
        if (now - previous < 60_000L) return
        if (!lastTrimAt.compareAndSet(previous, now)) return
        val dir = diskDir(app)
        val files = dir.listFiles() ?: return
        var total = 0L
        val alive = ArrayList<File>(files.size)
        for (file in files) {
            if (!file.isFile) continue
            if (file.name.endsWith(".tmp") || now - file.lastModified() > DISK_TTL_MS) {
                file.delete()
                continue
            }
            total += file.length()
            alive.add(file)
        }
        if (total <= DISK_CACHE_BYTES) return
        alive.sortBy { it.lastModified() }
        for (file in alive) {
            if (total <= DISK_CACHE_BYTES) break
            total -= file.length()
            file.delete()
        }
    }
}
