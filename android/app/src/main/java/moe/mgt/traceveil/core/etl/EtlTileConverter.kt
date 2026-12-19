package moe.mgt.traceveil.core.etl

/**
 * Pure-Kotlin conversions for the tile buffers returned by the Rust renderer.
 *
 * Both renderers (`tv_fog_handle_render_tile`, `tv_render_region_mvt_tile`) return **premultiplied**
 * RGBA8 (`R, G, B, A` byte order). Android's `Bitmap.Config.ARGB_8888` / `Bitmap.setPixels` /
 * `Bitmap.createBitmap(int[], ...)` expect **straight (non-premultiplied)** ARGB colors, so the
 * premultiplied channels must be unpremultiplied first or translucent edges turn dark
 * (parity-data.md §4.5/§4.6).
 */
object EtlTileConverter {
    const val FOG_TILE_SIZE: Int = 256
    const val FOG_TILE_RGBA_BYTES: Int = FOG_TILE_SIZE * FOG_TILE_SIZE * 4
    const val REGION_TILE_MIN_SIZE: Int = 64
    const val REGION_TILE_MAX_SIZE: Int = 512

    /**
     * Unpremultiplies one channel: `a == 0 -> 0`; `a == 255 -> c`; otherwise
     * `min(255, round(c * 255 / a))` (half-up integer rounding).
     */
    fun unpremultiplyChannel(
        channel: Int,
        alpha: Int,
    ): Int {
        val c = channel and 0xFF
        val a = alpha and 0xFF
        if (a == 0) return 0
        if (a == 255) return c
        val v = (c * 255 + a / 2) / a
        return if (v > 255) 255 else v
    }

    /**
     * Converts premultiplied RGBA8 bytes to straight-alpha RGBA8 bytes (same length/order).
     * Fully transparent pixels become `0,0,0,0`.
     */
    fun unpremultiplyRgba(rgba: ByteArray): ByteArray {
        require(rgba.size % 4 == 0) { "RGBA 字节长度必须是 4 的倍数: ${rgba.size}" }
        val out = ByteArray(rgba.size)
        var i = 0
        while (i < rgba.size) {
            val a = rgba[i + 3].toInt() and 0xFF
            if (a == 0) {
                // leave zeros
            } else if (a == 255) {
                out[i] = rgba[i]
                out[i + 1] = rgba[i + 1]
                out[i + 2] = rgba[i + 2]
                out[i + 3] = rgba[i + 3]
            } else {
                out[i] = unpremultiplyChannel(rgba[i].toInt(), a).toByte()
                out[i + 1] = unpremultiplyChannel(rgba[i + 1].toInt(), a).toByte()
                out[i + 2] = unpremultiplyChannel(rgba[i + 2].toInt(), a).toByte()
                out[i + 3] = a.toByte()
            }
            i += 4
        }
        return out
    }

    /**
     * Converts RGBA8 bytes to Android-style ARGB ints (`0xAARRGGBB`), unpremultiplying first when
     * [premultiplied] is true. Suitable for `Bitmap.createBitmap(argb, width, height, ARGB_8888)`.
     */
    @JvmOverloads
    fun rgbaToArgb(
        rgba: ByteArray,
        width: Int,
        height: Int,
        premultiplied: Boolean = true,
    ): IntArray {
        require(width >= 0 && height >= 0 && rgba.size == width * height * 4) {
            "RGBA 缓冲区长度 ${rgba.size} 与尺寸 ${width}x$height 不匹配"
        }
        val pixels = width * height
        val out = IntArray(pixels)
        var i = 0
        for (p in 0 until pixels) {
            val a = rgba[i + 3].toInt() and 0xFF
            val r: Int
            val g: Int
            val b: Int
            if (premultiplied) {
                r = unpremultiplyChannel(rgba[i].toInt(), a)
                g = unpremultiplyChannel(rgba[i + 1].toInt(), a)
                b = unpremultiplyChannel(rgba[i + 2].toInt(), a)
            } else {
                r = rgba[i].toInt() and 0xFF
                g = rgba[i + 1].toInt() and 0xFF
                b = rgba[i + 2].toInt() and 0xFF
            }
            out[p] = (a shl 24) or (r shl 16) or (g shl 8) or b
            i += 4
        }
        return out
    }
}
