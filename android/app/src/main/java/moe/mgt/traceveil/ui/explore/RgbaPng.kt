package moe.mgt.traceveil.ui.explore

import android.graphics.Bitmap
import android.graphics.Color
import java.io.ByteArrayOutputStream

/**
 * Converts the Rust ETL's premultiplied RGBA8 tile buffer into a PNG for MapLibre's raster source.
 * Un-premultiplication is required before handing pixels to Android's straight-alpha ARGB_8888 bitmap.
 */
object RgbaPng {
    fun encode(
        rgba: ByteArray,
        size: Int,
    ): ByteArray? {
        if (size <= 0 || rgba.size < size * size * 4) return null
        val pixels = IntArray(size * size)
        var src = 0
        for (i in pixels.indices) {
            val r = rgba[src].toInt() and 0xFF
            val g = rgba[src + 1].toInt() and 0xFF
            val b = rgba[src + 2].toInt() and 0xFF
            val a = rgba[src + 3].toInt() and 0xFF
            src += 4
            pixels[i] =
                if (a == 0) {
                    0
                } else {
                    val ur = (r * 255 / a).coerceAtMost(255)
                    val ug = (g * 255 / a).coerceAtMost(255)
                    val ub = (b * 255 / a).coerceAtMost(255)
                    Color.argb(a, ur, ug, ub)
                }
        }
        val bitmap = Bitmap.createBitmap(pixels, size, size, Bitmap.Config.ARGB_8888)
        val out = ByteArrayOutputStream(size * size / 2)
        val ok = bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
        bitmap.recycle()
        return if (ok) out.toByteArray() else null
    }

    val transparentPng: ByteArray by lazy { encode(ByteArray(4), 1) ?: ByteArray(0) }
}
