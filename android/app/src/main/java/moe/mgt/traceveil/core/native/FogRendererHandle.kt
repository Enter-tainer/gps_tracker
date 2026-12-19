package moe.mgt.traceveil.core.native

import com.sun.jna.Pointer
import moe.mgt.traceveil.core.cloud.CloudFogHandle
import moe.mgt.traceveil.core.etl.EtlJson
import java.io.Closeable
import moe.mgt.traceveil.core.cloud.FogStats as CloudFogStats

/**
 * Stateful immutable handle wrapping a decoded Rust `FogPack` for fast `256x256` tile rendering.
 * Kotlin counterpart of iOS `FogRendererHandle` (`RustEtlBridge.swift:203-292`), implementing
 * [CloudFogHandle] and [Closeable].
 *
 * The Rust `FogPack` is read-only after creation, so concurrent [renderTileRgba] calls are safe;
 * each call is serialised on an internal lock only to make [close] race-free. Always prefer
 * `use { ... }` / explicit [close]; a `finalize()` guard is kept as a best-effort safety net.
 *
 * Returned tiles are `256 * 256 * 4` bytes of **premultiplied RGBA8**; use
 * `moe.mgt.traceveil.core.etl.EtlTileImages` helpers to obtain an unpremultiplied Android `Bitmap`
 * or PNG bytes.
 *
 * [stats] uses the cloud layer DTO (`moe.mgt.traceveil.core.cloud.FogStats`) to satisfy
 * [CloudFogHandle]; it has the same fields as `moe.mgt.traceveil.core.native.FogStats`.
 */
class FogRendererHandle(
    fogPackData: ByteArray,
) : CloudFogHandle,
    Closeable {
    private val lock = Any()
    private val handle: Pointer? =
        NativeFfi.library.tv_fog_handle_new(
            fogPackData.takeIf { it.isNotEmpty() },
            fogPackData.size,
        )

    @Volatile
    private var closed: Boolean = false

    /** Pack statistics; falls back to zeros if the stats JSON cannot be read (iOS parity). */
    override val stats: CloudFogStats

    init {
        stats =
            if (handle == null) {
                defaultStats()
            } else {
                try {
                    val json =
                        RustEtlBridge
                            .consumeBytesResult(
                                NativeFfi.library.tv_fog_handle_stats_json(handle),
                            ).toString(Charsets.UTF_8)
                    val parsed =
                        try {
                            EtlJson.lenient.decodeFromString(FogStats.serializer(), json)
                        } catch (_: Exception) {
                            null
                        }
                    if (parsed != null) {
                        CloudFogStats(
                            version = parsed.version,
                            tileCount = parsed.tileCount,
                            totalCells = parsed.totalCells,
                            exploredAreaKm2 = parsed.exploredAreaKm2,
                        )
                    } else {
                        defaultStats()
                    }
                } catch (_: Throwable) {
                    defaultStats()
                }
            }
    }

    val isClosed: Boolean get() = closed

    /**
     * [CloudFogHandle] entry point: [style] is the raw `FogRenderStyle` wire value (0 dark,
     * 1 midnight, 2 paper; other values fall back to dark in Rust). Returns `null` on failure
     * (invalid arguments, closed handle, native error, wrong buffer size) like iOS returning nil.
     */
    override fun renderTileRgba(
        z: Int,
        x: Int,
        y: Int,
        style: Int,
        opacity: Int,
    ): ByteArray? =
        try {
            renderTileRgbaInternal(z, x, y, style, opacity)
        } catch (_: Throwable) {
            null
        }

    /**
     * Typed overload returning the premultiplied RGBA8 tile (`256*256*4` bytes) or throwing
     * [IllegalArgumentException] for negative tile coordinates / [RustEtlException] on native errors.
     */
    fun renderTileRgba(
        z: Int,
        x: Int,
        y: Int,
        style: FogRenderStyle,
        opacity: Int,
    ): ByteArray = renderTileRgbaInternal(z, x, y, style.wire, opacity)

    /** Nullable variant of the typed overload (Swift `renderTileCGImage` returns nil on failure). */
    fun renderTileRgbaOrNull(
        z: Int,
        x: Int,
        y: Int,
        style: FogRenderStyle,
        opacity: Int,
    ): ByteArray? =
        try {
            renderTileRgbaInternal(z, x, y, style.wire, opacity)
        } catch (_: Throwable) {
            null
        }

    private fun renderTileRgbaInternal(
        z: Int,
        x: Int,
        y: Int,
        styleWire: Int,
        opacity: Int,
    ): ByteArray {
        if (z < 0 || x < 0 || y < 0) {
            throw IllegalArgumentException("瓦片坐标必须为非负数: z=$z x=$x y=$y")
        }
        synchronized(lock) {
            check(!closed) { "FogRendererHandle 已关闭" }
            val h =
                handle ?: throw RustEtlException(
                    "Rust FFI 返回空指针",
                    RustEtlErrorKind.NULL_RESULT,
                )
            val ptr =
                NativeFfi.library.tv_fog_handle_render_tile(
                    h,
                    z,
                    x,
                    y,
                    0, // legacy shared-FFI coordinate flag slot; Android always renders raw WGS-84
                    styleWire,
                    opacity.coerceIn(0, 255),
                )
            val rgba = RustEtlBridge.consumeBytesResult(ptr)
            if (rgba.size != RustEtlBridge.FOG_TILE_RGBA_BYTES) {
                throw RustEtlException(
                    "Rust FFI 返回数据截断 (fog tile bytes=${rgba.size}, expected=${RustEtlBridge.FOG_TILE_RGBA_BYTES})",
                    RustEtlErrorKind.TRUNCATED_RESULT,
                )
            }
            return rgba
        }
    }

    /** Releases the Rust handle; idempotent and thread-safe. */
    override fun close() {
        synchronized(lock) {
            if (closed) return
            closed = true
            handle?.let { NativeFfi.library.tv_fog_handle_free(it) }
        }
    }

    /** Finalizer safety net only; deterministic release must use [close] / `use {}`. */
    @Suppress("deprecation")
    protected fun finalize() {
        try {
            close()
        } catch (_: Throwable) {
            // Never throw from a finalizer.
        }
    }

    private companion object {
        fun defaultStats(): CloudFogStats = CloudFogStats(version = 1, tileCount = 0, totalCells = 0, exploredAreaKm2 = 0.0)
    }
}
