package moe.mgt.traceveil.core.track

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.native.NativeLibraryException
import moe.mgt.traceveil.core.native.RustEtlBridge
import moe.mgt.traceveil.core.native.RustEtlException
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Locale

/**
 * Error thrown by [TrackCodec] for empty input, unsupported/corrupt GPSL0 streams and GPZ inputs
 * that contain no decodable block. The message is user-presentable for UI error surfaces.
 */
class TrackCodecException(
    message: String,
    cause: Throwable? = null,
) : Exception(message, cause)

/**
 * Unified GPZ / GPSL0 decoder, track statistics helper and GPX 1.1 exporter.
 * Kotlin port of `ios/Traceveil/Core/GpzCodec.swift` (`TrackCodec`).
 *
 * - GPZ V1/V2 decoding goes through Rust `tv_decode_gpz` when `libgpsl0_ffi` is available and
 *   falls back to an exact pure-Kotlin port ([GpzDecoder]) when the native library cannot be
 *   loaded (e.g. plain JVM unit tests). Both return the decoded prefix for corrupt trailing blocks
 *   (Rust's tolerant decoder) and throw [TrackCodecException] when a non-empty GPZ input contains
 *   no valid block at all.
 * - GPSL0 v1/v3 decoding requires the Rust `gpsl0-core` codec through `gpsl0_decode`.
 * - [computeStats] prefers the Rust summary (`tv_compute_summary_json`) and falls back to the
 *   Swift-compatible zero-distance summary when the native call fails.
 */
object TrackCodec {
    private val GPSL0_MAGIC = byteArrayOf(0x47, 0x50, 0x53, 0x4C, 0x30) // "GPSL0"

    /** GPX creator attribute; iOS writes "Traceveil iOS". */
    const val GPX_CREATOR: String = "Traceveil Android"

    private val GPX_TIME_FORMAT: DateTimeFormatter =
        DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US).withZone(ZoneOffset.UTC)

    /**
     * True when [data] starts with the five ASCII bytes `"GPSL0"` (same test as
     * `GpzCodec.swift:41-45` and the cloud layer's `isGpsl0Bytes`).
     */
    @JvmStatic
    fun isGpsl0(data: ByteArray): Boolean {
        if (data.size < GPSL0_MAGIC.size) return false
        for (i in GPSL0_MAGIC.indices) {
            if (data[i] != GPSL0_MAGIC[i]) return false
        }
        return true
    }

    /**
     * Decode either GPSL0 (first 5 bytes `"GPSL0"`) or GPZ V1/V2 binary data.
     *
     * @throws TrackCodecException for empty input, fatal GPSL0 decode errors, native library
     *   failures on GPSL0 input, or GPZ input with no valid block.
     */
    @JvmStatic
    @Throws(TrackCodecException::class)
    fun decodeTrack(data: ByteArray): List<GpsPoint> {
        if (data.isEmpty()) throw TrackCodecException("轨迹文件为空")
        if (isGpsl0(data)) return decodeGpsl0(data)
        return decodeGpz(data)
    }

    /**
     * Decode a GPSL0 v1/v3 stream through Rust `gpsl0_decode`. Throws [TrackCodecException]
     * ("GPSL0 解码失败: <Rust message>") on any decode or native-library failure.
     */
    @JvmStatic
    @Throws(TrackCodecException::class)
    fun decodeGpsl0(data: ByteArray): List<GpsPoint> {
        try {
            return RustEtlBridge.decodeGpsl0Points(data)
        } catch (e: RustEtlException) {
            throw TrackCodecException("GPSL0 解码失败: ${e.rustMessage ?: e.message}", e)
        } catch (e: LinkageError) {
            throw TrackCodecException("GPSL0 解码失败: ${e.message ?: e.javaClass.simpleName}", e)
        }
    }

    /**
     * Decode GPZ V1/V2 binary data. Empty input returns an empty list.
     *
     * Uses Rust `tv_decode_gpz` when available, otherwise the pure-Kotlin [GpzDecoder] port.
     * Corrupt trailing/partial blocks are ignored (Rust prefix-tolerant semantics, parity with
     * iOS `RustEtlBridge.decodeGpz`), but a non-empty input that yields zero points is reported as
     * [TrackCodecException] instead of silently returning empty.
     */
    @JvmStatic
    @Throws(TrackCodecException::class)
    fun decodeGpz(data: ByteArray): List<GpsPoint> {
        if (data.isEmpty()) return emptyList()
        val points: List<GpsPoint> =
            try {
                RustEtlBridge.decodeGpz(data)
            } catch (_: NativeLibraryException) {
                GpzDecoder.decode(data)
            } catch (_: LinkageError) {
                GpzDecoder.decode(data)
            } catch (e: RustEtlException) {
                throw TrackCodecException("GPZ 解码失败: ${e.rustMessage ?: e.message}", e)
            }
        if (points.isEmpty()) throw TrackCodecException("GPZ 解码失败：未找到有效数据块")
        return points
    }

    /**
     * iOS-exact variant of [decodeGpz]: swallows every failure and returns an empty list
     * (`(try? RustEtlBridge.decodeGpz(data)) ?? []`). Kept for callers that need to distinguish
     * "no points" from "not a GPZ file" without exceptions.
     */
    @JvmStatic
    fun decodeGpzOrEmpty(data: ByteArray): List<GpsPoint> =
        try {
            decodeGpz(data)
        } catch (_: TrackCodecException) {
            emptyList()
        }

    /**
     * Compute stats for [points], mirroring `TrackCodec.computeStats` (`GpzCodec.swift:110-136`):
     * empty -> all zeros with null timestamps; otherwise prefer the Rust summary; on any native
     * failure fall back to `pointCount = size`, `distanceMeters = 0`, `elevationGainMeters = 0`,
     * duration = last - first when non-negative, start/end = first/last timestamps.
     */
    @JvmStatic
    fun computeStats(points: List<GpsPoint>): TrackStats {
        if (points.isEmpty()) {
            return TrackStats(
                pointCount = 0,
                distanceMeters = 0.0,
                durationSeconds = 0L,
                elevationGainMeters = 0.0,
                startTimestamp = null,
                endTimestamp = null,
            )
        }
        try {
            val summary = RustEtlBridge.computeSummary(points)
            return TrackStats(
                pointCount = summary.pointCount,
                distanceMeters = summary.distanceM,
                durationSeconds = summary.durationS.coerceAtLeast(0L),
                elevationGainMeters = summary.elevGainM,
                startTimestamp = summary.startTime.coerceAtLeast(0L),
                endTimestamp = summary.endTime.coerceAtLeast(0L),
            )
        } catch (_: RustEtlException) {
            // fall through to Swift-compatible fallback
        } catch (_: LinkageError) {
            // fall through to Swift-compatible fallback
        } catch (_: Exception) {
            // JSON decode / unexpected bridge failure -> fallback
        }
        val first = points.first()
        val last = points.last()
        val duration = if (last.timestamp >= first.timestamp) last.timestamp - first.timestamp else 0L
        return TrackStats(
            pointCount = points.size,
            distanceMeters = 0.0,
            durationSeconds = duration,
            elevationGainMeters = 0.0,
            startTimestamp = first.timestamp.coerceAtLeast(0L),
            endTimestamp = last.timestamp.coerceAtLeast(0L),
        )
    }

    /**
     * GPX 1.1 export identical to `GpzCodec.swift:138-176` except for the creator string
     * ([GPX_CREATOR]):
     * - only `&`, `<`, `>` are escaped (in that order, no quotes) in `<metadata><name>` and `<trk><name>`;
     * - `<metadata><time>` is the first point's UTC `yyyy-MM-ddTHH:mm:ssZ` (or now for no points);
     * - points outside `lat ∈ [-90, 90] && lon ∈ [-180, 180]` are skipped;
     * - lat/lon use 7 decimals and elevation 1 decimal, always with a `.` decimal separator ([Locale.US]).
     */
    @JvmStatic
    @JvmOverloads
    fun toGpxString(
        points: List<GpsPoint>,
        title: String,
        creator: String = GPX_CREATOR,
    ): String {
        val cleanTitle = escapeXml(title)
        val startIso =
            if (points.isNotEmpty()) {
                formatIso(points[0].timestamp)
            } else {
                formatIso(Instant.now().epochSecond)
            }
        val out = StringBuilder(points.size * 120 + 512)
        out.append("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>\n")
        out.append("<gpx xmlns=\"http://www.topografix.com/GPX/1/1\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"\n")
        out.append("  xsi:schemaLocation=\"http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd\"\n")
        out.append("  version=\"1.1\" creator=\"").append(creator).append("\">\n")
        out.append("  <metadata>\n")
        out.append("    <name>").append(cleanTitle).append("</name>\n")
        out.append("    <time>").append(startIso).append("</time>\n")
        out.append("  </metadata>\n")
        out.append("  <trk>\n")
        out.append("    <name>").append(cleanTitle).append("</name>\n")
        out.append("    <trkseg>\n")

        for (pt in points) {
            val lat = pt.latitude
            val lon = pt.longitude
            if (!(lat >= -90.0 && lat <= 90.0 && lon >= -180.0 && lon <= 180.0)) continue
            val ts = formatIso(pt.timestamp)
            out.append(String.format(Locale.US, "      <trkpt lat=\"%.7f\" lon=\"%.7f\">\n", lat, lon))
            out.append(String.format(Locale.US, "        <ele>%.1f</ele>\n", pt.altitudeM))
            out.append("        <time>").append(ts).append("</time>\n")
            out.append("      </trkpt>\n")
        }

        out.append("    </trkseg>\n")
        out.append("  </trk>\n")
        out.append("</gpx>\n")
        return out.toString()
    }

    /** UTF-8 bytes of [toGpxString]. */
    @JvmStatic
    @JvmOverloads
    fun toGpxBytes(
        points: List<GpsPoint>,
        title: String,
        creator: String = GPX_CREATOR,
    ): ByteArray = toGpxString(points, title, creator).toByteArray(Charsets.UTF_8)

    /** Great-circle distance in metres; same implementation as [CoordTransform.haversineMeters]. */
    @JvmStatic
    fun haversineMeters(
        lat1: Double,
        lon1: Double,
        lat2: Double,
        lon2: Double,
    ): Double = CoordTransform.haversineMeters(lat1, lon1, lat2, lon2)

    /** Alias of [haversineMeters]. */
    @JvmStatic
    fun haversine(
        lat1: Double,
        lon1: Double,
        lat2: Double,
        lon2: Double,
    ): Double = CoordTransform.haversineMeters(lat1, lon1, lat2, lon2)

    private fun escapeXml(text: String): String = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")

    private fun formatIso(epochSeconds: Long): String = GPX_TIME_FORMAT.format(Instant.ofEpochSecond(epochSeconds))
}

/**
 * Pure-Kotlin port of `traceveil-etl/src/track.rs::decode_gpz` (GPZ V1/V2), used only when the
 * native library is unavailable. Semantics are identical:
 * - `0xFF` full block V1 (`lat/lon` stored at 1e5 -> widened to 1e7 with wrapping `* 100`),
 * - `0xFE` full block V2 (already 1e7),
 * - `0x00..0x0F` V1 delta, `0x10..0x1F` V2 delta (zigzag + LEB128 per-field deltas, wrapping adds),
 * - invalid/truncated block stops decoding and returns the already decoded prefix.
 */
internal object GpzDecoder {
    fun decode(data: ByteArray): List<GpsPoint> {
        if (data.isEmpty()) return emptyList()
        val points = ArrayList<GpsPoint>()
        var offset = 0
        var prevV1: GpsPoint? = null
        var prevV2: GpsPoint? = null
        var curVer = 0 // 1 = V1, 2 = V2

        loop@ while (offset < data.size) {
            val header = data[offset].toInt() and 0xFF
            offset += 1
            when {
                header == 0xFF -> {
                    if (offset + 16 > data.size) break@loop
                    val ts = readU32(data, offset)
                    val lat = readI32(data, offset + 4) * 100 // wrapping Int multiply, like Rust i32::wrapping_mul(100)
                    val lon = readI32(data, offset + 8) * 100
                    val alt = readI32(data, offset + 12)
                    offset += 16
                    val pt = GpsPoint(timestamp = ts, lat1e7 = lat, lon1e7 = lon, alt1e1 = alt)
                    curVer = 1
                    prevV1 = pt
                    points.add(pt)
                }

                header == 0xFE -> {
                    if (offset + 16 > data.size) break@loop
                    val ts = readU32(data, offset)
                    val lat = readI32(data, offset + 4)
                    val lon = readI32(data, offset + 8)
                    val alt = readI32(data, offset + 12)
                    offset += 16
                    val pt = GpsPoint(timestamp = ts, lat1e7 = lat, lon1e7 = lon, alt1e1 = alt)
                    curVer = 2
                    prevV2 = pt
                    points.add(pt)
                }

                (header and 0xF0) == 0x00 -> {
                    val base = prevV1
                    if (curVer != 1 || base == null) break@loop
                    val res = applyDelta(data, offset, header and 0x0F, base, v1 = true) ?: break@loop
                    offset = res.nextOffset
                    prevV1 = res.point
                    points.add(res.point)
                }

                (header and 0xF0) == 0x10 -> {
                    val base = prevV2
                    if (curVer != 2 || base == null) break@loop
                    val res = applyDelta(data, offset, header and 0x0F, base, v1 = false) ?: break@loop
                    offset = res.nextOffset
                    prevV2 = res.point
                    points.add(res.point)
                }

                else -> {
                    break@loop
                }
            }
        }
        return points
    }

    private class DeltaResult(
        val point: GpsPoint,
        val nextOffset: Int,
    )

    private fun applyDelta(
        data: ByteArray,
        start: Int,
        flags: Int,
        base: GpsPoint,
        v1: Boolean,
    ): DeltaResult? {
        var offset = start
        var tsBits = base.timestamp.toInt()
        var lat = base.lat1e7
        var lon = base.lon1e7
        var alt = base.alt1e1

        if ((flags ushr 3) and 1 != 0) {
            val r = readVarintS32(data, offset) ?: return null
            tsBits += r.first
            offset = r.second
        }
        if ((flags ushr 2) and 1 != 0) {
            val r = readVarintS32(data, offset) ?: return null
            lat += if (v1) r.first * 100 else r.first
            offset = r.second
        }
        if ((flags ushr 1) and 1 != 0) {
            val r = readVarintS32(data, offset) ?: return null
            lon += if (v1) r.first * 100 else r.first
            offset = r.second
        }
        if (flags and 1 != 0) {
            val r = readVarintS32(data, offset) ?: return null
            alt += r.first
            offset = r.second
        }
        val pt =
            GpsPoint(
                timestamp = tsBits.toLong() and 0xFFFFFFFFL,
                lat1e7 = lat,
                lon1e7 = lon,
                alt1e1 = alt,
            )
        return DeltaResult(pt, offset)
    }

    /** ZigZag + LEB128 signed 32-bit varint, max 5 bytes; mirrors `track.rs:51-67`. */
    private fun readVarintS32(
        data: ByteArray,
        start: Int,
    ): Pair<Int, Int>? {
        var unsignedVal = 0
        var shift = 0
        var offset = start
        for (i in 0 until 5) {
            if (offset >= data.size) return null
            val b = data[offset].toInt() and 0xFF
            offset += 1
            unsignedVal = unsignedVal or ((b and 0x7F) shl shift)
            shift += 7
            if ((b and 0x80) == 0) {
                val v = (unsignedVal ushr 1) xor -(unsignedVal and 1)
                return v to offset
            }
        }
        return null
    }

    private fun readU32(
        data: ByteArray,
        off: Int,
    ): Long =
        ((data[off].toLong() and 0xFFL)) or
            ((data[off + 1].toLong() and 0xFFL) shl 8) or
            ((data[off + 2].toLong() and 0xFFL) shl 16) or
            ((data[off + 3].toLong() and 0xFFL) shl 24)

    private fun readI32(
        data: ByteArray,
        off: Int,
    ): Int = readU32(data, off).toInt()
}
