package moe.mgt.traceveil.core.etl

import android.graphics.Bitmap
import moe.mgt.traceveil.core.native.FogRenderStyle
import moe.mgt.traceveil.core.native.FogRendererHandle
import moe.mgt.traceveil.core.native.RegionRendererHandle
import java.io.ByteArrayOutputStream

/**
 * Android `Bitmap` / PNG helpers for the native tile renderers (UI layer convenience, iOS
 * `renderTileCGImage` / `renderTilePNG` / `renderRegionTileCGImage` / `renderRegionTilePNG`).
 *
 * The Rust renderers return premultiplied RGBA8; these helpers unpremultiply and create a standard
 * `ARGB_8888` bitmap (`Bitmap.createBitmap(argb, width, height, ARGB_8888)` treats the ints as
 * straight-alpha colors and re-premultiplies internally).
 */
object EtlTileImages {
    /** Builds a bitmap from premultiplied RGBA8 bytes (`rgba.size == width * height * 4`). */
    fun rgbaToBitmap(
        rgba: ByteArray,
        width: Int,
        height: Int,
        premultiplied: Boolean = true,
    ): Bitmap {
        val argb = EtlTileConverter.rgbaToArgb(rgba, width, height, premultiplied)
        return Bitmap.createBitmap(argb, width, height, Bitmap.Config.ARGB_8888)
    }

    /** Encodes [this] bitmap as PNG (lossless, quality ignored for PNG); does not recycle it. */
    fun Bitmap.toPngBytes(): ByteArray {
        val out = ByteArrayOutputStream()
        if (!compress(Bitmap.CompressFormat.PNG, 100, out)) {
            throw IllegalStateException("PNG 编码失败")
        }
        return out.toByteArray()
    }
}

/**
 * Render a `256x256` fog tile to an Android [Bitmap] (unpremultiplied ARGB_8888 with the original
 * alpha), or null on failure. Mirrors iOS `FogRendererHandle.renderTileCGImage`.
 */
@JvmOverloads
fun FogRendererHandle.renderTileBitmap(
    z: Int,
    x: Int,
    y: Int,
    style: FogRenderStyle = FogRenderStyle.DARK,
    opacity: Int = 215,
): Bitmap? {
    val rgba = renderTileRgbaOrNull(z, x, y, style, opacity) ?: return null
    return try {
        EtlTileImages.rgbaToBitmap(rgba, EtlTileConverter.FOG_TILE_SIZE, EtlTileConverter.FOG_TILE_SIZE, premultiplied = true)
    } catch (_: Throwable) {
        null
    }
}

/**
 * Render a `256x256` fog tile as PNG bytes, or null on failure. Mirrors iOS
 * `FogRendererHandle.renderTilePNG` (which round-trips through `UIImage.pngData()`).
 */
@JvmOverloads
fun FogRendererHandle.renderTilePng(
    z: Int,
    x: Int,
    y: Int,
    style: FogRenderStyle = FogRenderStyle.DARK,
    opacity: Int = 215,
): ByteArray? {
    val bmp = renderTileBitmap(z, x, y, style, opacity) ?: return null
    return try {
        with(EtlTileImages) { bmp.toPngBytes() }
    } catch (_: Throwable) {
        null
    } finally {
        bmp.recycle()
    }
}

/**
 * Render an administrative region MVT tile to an Android [Bitmap] (`outSize` clamped to 64..512),
 * or null on failure. Mirrors iOS `RegionRendererHandle.renderRegionTileCGImage`. Pass an empty
 * `mvtData` for ocean/empty tiles to get the uniform dark shroud.
 */
fun RegionRendererHandle.renderRegionTileBitmap(
    mvtData: ByteArray,
    layerId: Int,
    tileZ: Int,
    tileX: Int,
    tileY: Int,
    mvtZ: Int,
    mvtX: Int,
    mvtY: Int,
    shroudAlpha: Int,
    selectedRid: Long = 0L,
    outSize: Int = 512,
): Bitmap? {
    val rgba =
        renderRegionTileRgbaOrNull(
            mvtData,
            layerId,
            tileZ,
            tileX,
            tileY,
            mvtZ,
            mvtX,
            mvtY,
            shroudAlpha,
            selectedRid,
            outSize,
        ) ?: return null
    val dim = outSize.coerceIn(EtlTileConverter.REGION_TILE_MIN_SIZE, EtlTileConverter.REGION_TILE_MAX_SIZE)
    return try {
        EtlTileImages.rgbaToBitmap(rgba, dim, dim, premultiplied = true)
    } catch (_: Throwable) {
        null
    }
}

/**
 * Render an administrative region MVT tile as PNG bytes (`outSize` clamped to 64..512), or null on
 * failure. Mirrors iOS `RegionRendererHandle.renderRegionTilePNG`.
 */
fun RegionRendererHandle.renderRegionTilePng(
    mvtData: ByteArray,
    layerId: Int,
    tileZ: Int,
    tileX: Int,
    tileY: Int,
    mvtZ: Int,
    mvtX: Int,
    mvtY: Int,
    shroudAlpha: Int,
    selectedRid: Long = 0L,
    outSize: Int = 512,
): ByteArray? {
    val bmp =
        renderRegionTileBitmap(
            mvtData,
            layerId,
            tileZ,
            tileX,
            tileY,
            mvtZ,
            mvtX,
            mvtY,
            shroudAlpha,
            selectedRid,
            outSize,
        ) ?: return null
    return try {
        with(EtlTileImages) { bmp.toPngBytes() }
    } catch (_: Throwable) {
        null
    } finally {
        bmp.recycle()
    }
}
