package moe.mgt.traceveil.core

import kotlin.math.abs
import kotlin.math.atan
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin
import kotlin.math.sinh
import kotlin.math.sqrt
import kotlin.math.tan

/**
 * Coordinate display correction mode. Mirrors iOS `GcjCorrectionMode` (`CoordTransform.swift:8-30`)
 * and the frontend selector: stored GPZ / GPSL0 / GPX data always stays pure WGS-84; GCJ-02 is a
 * view-layer transformation only.
 *
 * Persisted under the same preference key as iOS ([STORAGE_KEY], default [AUTO]).
 */
enum class GcjCorrectionMode(
    val rawValue: String,
    val label: String,
    val shortLabel: String,
) {
    AUTO("auto", "火星纠偏：自动", "纠偏:自动"),
    ON("on", "火星纠偏：开启", "纠偏:开"),
    OFF("off", "原始 WGS-84", "WGS-84");

    val id: String get() = rawValue

    companion object {
        const val STORAGE_KEY = "traceveil.map.gcjMode"
        val DEFAULT: GcjCorrectionMode = AUTO

        /** iOS alias for [ON] (`case forceOn = "on"`). */
        val FORCE_ON: GcjCorrectionMode get() = ON

        /** Parses the stored raw value; unknown/absent values fall back to [AUTO] like iOS. */
        @JvmStatic
        fun fromRawValue(value: String?): GcjCorrectionMode =
            entries.firstOrNull { it.rawValue == value } ?: AUTO

        @JvmStatic
        fun fromRawValueOrNull(value: String?): GcjCorrectionMode? =
            entries.firstOrNull { it.rawValue == value }
    }
}

/** A WGS-84 (or, when explicitly requested, GCJ-02) latitude/longitude pair in degrees. */
data class LatLon(val lat: Double, val lon: Double)

/**
 * Region description matching the fields of iOS `MKCoordinateRegion` returned by
 * `CoordTransform.boundingRegion(for:paddingFactor:)`; platform maps (MapLibre) consume the
 * centre and spans directly.
 */
data class MapRegion(
    val centerLat: Double,
    val centerLon: Double,
    val latSpan: Double,
    val lonSpan: Double,
)

/**
 * Coordinate transforms and Web Mercator tile math.
 *
 * Kotlin port of `ios/Traceveil/Core/CoordTransform.swift` and the shared Rust
 * `gpsl0/traceveil-etl/src/coord.rs` (also mirrored by `frontend/src/utils/coordTransform.ts`).
 * All formulas, constants and branch order are kept identical so that display coordinates match
 * iOS / Web bit-for-bit within floating-point rounding.
 */
object CoordTransform {
    const val PI: Double = Math.PI

    /** Krasovsky 1940 semi-major axis used by the GCJ-02 offset formula. */
    const val KRASOVSKY_A: Double = 6378245.0

    /** First eccentricity squared (same double as `0.006_693_421_622_965_943` in `coord.rs`). */
    const val KRASOVSKY_EE: Double = 0.00669342162296594323

    const val EARTH_RADIUS_M: Double = 6_371_000.0
    const val EARTH_CIRCUMFERENCE_KM: Double = 40075.016686

    /** Rough mainland-China bounding box (inclusive boundary is considered inside). */
    const val GCJ_MIN_LON: Double = 72.004
    const val GCJ_MAX_LON: Double = 137.8347
    const val GCJ_MIN_LAT: Double = 0.8293
    const val GCJ_MAX_LAT: Double = 55.8271

    const val MERCATOR_MAX_LAT: Double = 85.05112878
    const val DEFAULT_BOUNDING_PADDING: Double = 1.35
    const val MIN_BOUNDING_SPAN: Double = 0.004
    const val MAX_BOUNDING_LAT_SPAN: Double = 140.0
    const val MAX_BOUNDING_LON_SPAN: Double = 300.0

    /**
     * Rough bounding-box check matching `CoordTransform.swift:62-64`,
     * `frontend/src/utils/coordTransform.ts` and `coord.rs:12-14`.
     */
    @JvmStatic
    fun outOfChina(lat: Double, lon: Double): Boolean =
        lon < GCJ_MIN_LON || lon > GCJ_MAX_LON || lat < GCJ_MIN_LAT || lat > GCJ_MAX_LAT

    private fun transformLat(x: Double, y: Double): Double {
        var ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * sqrt(abs(x))
        ret += ((20.0 * sin(6.0 * x * PI) + 20.0 * sin(2.0 * x * PI)) * 2.0) / 3.0
        ret += ((20.0 * sin(y * PI) + 40.0 * sin((y / 3.0) * PI)) * 2.0) / 3.0
        ret += ((160.0 * sin((y / 12.0) * PI) + 320.0 * sin((y * PI) / 30.0)) * 2.0) / 3.0
        return ret
    }

    private fun transformLon(x: Double, y: Double): Double {
        var ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * sqrt(abs(x))
        ret += ((20.0 * sin(6.0 * x * PI) + 20.0 * sin(2.0 * x * PI)) * 2.0) / 3.0
        ret += ((20.0 * sin(x * PI) + 40.0 * sin((x / 3.0) * PI)) * 2.0) / 3.0
        ret += ((150.0 * sin((x / 12.0) * PI) + 300.0 * sin((x / 30.0) * PI)) * 2.0) / 3.0
        return ret
    }

    /**
     * WGS-84 -> GCJ-02 ("Mars coordinates") forward transform. Outside the China bounding box the
     * input is returned unchanged unless [ignoreBounds] is true (used by [GcjCorrectionMode.ON]).
     */
    @JvmStatic
    @JvmOverloads
    fun wgs84ToGcj02(lat: Double, lon: Double, ignoreBounds: Boolean = false): LatLon {
        if (!ignoreBounds && outOfChina(lat, lon)) {
            return LatLon(lat, lon)
        }
        var dLat = transformLat(lon - 105.0, lat - 35.0)
        var dLon = transformLon(lon - 105.0, lat - 35.0)
        val radLat = (lat / 180.0) * PI
        var magic = sin(radLat)
        magic = 1.0 - KRASOVSKY_EE * magic * magic
        val sqrtMagic = sqrt(magic)
        dLat = (dLat * 180.0) / (((KRASOVSKY_A * (1.0 - KRASOVSKY_EE)) / (magic * sqrtMagic)) * PI)
        dLon = (dLon * 180.0) / ((KRASOVSKY_A / sqrtMagic) * cos(radLat) * PI)
        return LatLon(lat + dLat, lon + dLon)
    }

    /**
     * GCJ-02 -> WGS-84. Deliberately the same single-step approximation as iOS/Rust
     * (`2 * gcj - wgs84ToGcj02(gcj)`), NOT an iterative inverse, so pixels and coordinates match.
     */
    @JvmStatic
    fun gcj02ToWgs84(lat: Double, lon: Double): LatLon {
        if (outOfChina(lat, lon)) {
            return LatLon(lat, lon)
        }
        val g = wgs84ToGcj02(lat, lon)
        return LatLon(lat * 2.0 - g.lat, lon * 2.0 - g.lon)
    }

    /** Whether a coordinate should be shown shifted under [mode]. */
    @JvmStatic
    fun shouldApplyGcj(lat: Double, lon: Double, mode: GcjCorrectionMode): Boolean = when (mode) {
        GcjCorrectionMode.AUTO -> !outOfChina(lat, lon)
        GcjCorrectionMode.ON -> true
        GcjCorrectionMode.OFF -> false
    }

    /**
     * WGS-84 display coordinate for the given mode: [GcjCorrectionMode.AUTO] applies the offset only
     * inside China, [GcjCorrectionMode.ON] forces it everywhere, [GcjCorrectionMode.OFF] returns
     * raw WGS-84.
     */
    @JvmStatic
    fun displayCoordinate(lat: Double, lon: Double, mode: GcjCorrectionMode): LatLon = when (mode) {
        GcjCorrectionMode.AUTO -> wgs84ToGcj02(lat, lon, ignoreBounds = false)
        GcjCorrectionMode.ON -> wgs84ToGcj02(lat, lon, ignoreBounds = true)
        GcjCorrectionMode.OFF -> LatLon(lat, lon)
    }

    /**
     * Inverse of [displayCoordinate] for a user gesture expressed in map display coordinates.
     * [GcjCorrectionMode.AUTO] only unshifts inside China; [GcjCorrectionMode.ON] inverts the forced
     * offset everywhere (including outside the bounds); [GcjCorrectionMode.OFF] is the identity.
     */
    @JvmStatic
    fun wgs84FromDisplayCoordinate(lat: Double, lon: Double, mode: GcjCorrectionMode): LatLon = when (mode) {
        GcjCorrectionMode.AUTO -> if (outOfChina(lat, lon)) LatLon(lat, lon) else gcj02ToWgs84(lat, lon)
        GcjCorrectionMode.ON -> {
            val shifted = wgs84ToGcj02(lat, lon, ignoreBounds = true)
            LatLon(lat * 2.0 - shifted.lat, lon * 2.0 - shifted.lon)
        }
        GcjCorrectionMode.OFF -> LatLon(lat, lon)
    }

    /** Great-circle distance in metres (haversine, mean earth radius 6,371,000 m). */
    @JvmStatic
    fun haversineMeters(lat1: Double, lon1: Double, lat2: Double, lon2: Double): Double {
        val r = EARTH_RADIUS_M
        val dLat = (lat2 - lat1) * PI / 180.0
        val dLon = (lon2 - lon1) * PI / 180.0
        val s1 = sin(dLat / 2.0)
        val s2 = sin(dLon / 2.0)
        val h = s1 * s1 + cos(lat1 * PI / 180.0) * cos(lat2 * PI / 180.0) * s2 * s2
        return 2.0 * r * atan2(sqrt(h), sqrt(max(0.0, 1.0 - h)))
    }

    /**
     * Bounding region for a list of coordinates with the same padding/min-span/clamping rules as
     * `CoordTransform.boundingRegion(for:paddingFactor:)`; null for an empty list.
     */
    @JvmStatic
    @JvmOverloads
    fun boundingRegion(coordinates: List<LatLon>, paddingFactor: Double = DEFAULT_BOUNDING_PADDING): MapRegion? {
        val first = coordinates.firstOrNull() ?: return null
        var minLat = first.lat
        var maxLat = first.lat
        var minLon = first.lon
        var maxLon = first.lon
        for (c in coordinates) {
            minLat = min(minLat, c.lat)
            maxLat = max(maxLat, c.lat)
            minLon = min(minLon, c.lon)
            maxLon = max(maxLon, c.lon)
        }
        val latSpan = min(max((maxLat - minLat) * paddingFactor, MIN_BOUNDING_SPAN), MAX_BOUNDING_LAT_SPAN)
        val lonSpan = min(max((maxLon - minLon) * paddingFactor, MIN_BOUNDING_SPAN), MAX_BOUNDING_LON_SPAN)
        return MapRegion(
            centerLat = (minLat + maxLat) / 2.0,
            centerLon = (minLon + maxLon) / 2.0,
            latSpan = latSpan,
            lonSpan = lonSpan,
        )
    }

    // ---------------------------------------------------------------------------------------------
    // Web Mercator tile math (`coord.rs:55-105`, `RustEtlBridge.swift:640-660`, coordTransform.ts)
    // ---------------------------------------------------------------------------------------------

    @JvmStatic
    fun clampMercatorLat(lat: Double): Double = lat.coerceIn(-MERCATOR_MAX_LAT, MERCATOR_MAX_LAT)

    /** Fractional Web Mercator tile coordinates `(fx, fy)` at [zoom] (unclamped in x). */
    @JvmStatic
    fun latLonToTileFractional(lat: Double, lon: Double, zoom: Int): Pair<Double, Double> {
        val n = 2.0.pow(zoom.toDouble())
        val clamped = clampMercatorLat(lat)
        val latRad = (clamped * PI) / 180.0
        val fx = ((lon + 180.0) / 360.0) * n
        val fy = ((1.0 - ln(tan(latRad) + 1.0 / cos(latRad)) / PI) / 2.0) * n
        return fx to fy
    }

    /** Inverse of [latLonToTileFractional]: fractional (or integer) tile coordinates to WGS-84. */
    @JvmStatic
    fun tileXyToLatLon(tx: Double, ty: Double, zoom: Int): LatLon {
        val n = 2.0.pow(zoom.toDouble())
        val lon = (tx / n) * 360.0 - 180.0
        val latRad = atan(sinh(PI * (1.0 - (2.0 * ty) / n)))
        val lat = (latRad * 180.0) / PI
        return LatLon(lat, lon)
    }

    /** Integer tile coordinate (floor, clamped to the valid tile range) at [zoom]. */
    @JvmStatic
    fun latLonToTile(lat: Double, lon: Double, zoom: Int): Pair<Int, Int> {
        val (fx, fy) = latLonToTileFractional(lat, lon, zoom)
        val maxTile = (1 shl zoom) - 1
        val tx = floor(fx).toInt().coerceIn(0, maxTile)
        val ty = floor(fy).toInt().coerceIn(0, maxTile)
        return tx to ty
    }

    /** Packs 16-bit tile coordinates into the unsigned 32-bit key `(tx << 16) | ty` as [Long]. */
    @JvmStatic
    fun encodeTileKey(tx: Int, ty: Int): Long =
        ((((tx and 0xFFFF).toLong()) shl 16) or (ty and 0xFFFF).toLong()) and 0xFFFFFFFFL

    /** Unpacks a tile key ([Long] or raw [Int] bit pattern) into `(tx, ty)`. */
    @JvmStatic
    fun decodeTileKey(key: Long): Pair<Int, Int> =
        (((key ushr 16) and 0xFFFFL).toInt()) to ((key and 0xFFFFL).toInt())

    @JvmStatic
    fun decodeTileKey(key: Int): Pair<Int, Int> = decodeTileKey(key.toLong() and 0xFFFFFFFFL)

    /**
     * Area in km² of one Z21 cell that lies in Z15 tile row [ty] (`coord.rs:100-105`). Used by
     * fog statistics and region explored-area accounting.
     */
    @JvmStatic
    fun cellAreaKm2AtTileY(ty: Long, cellZoom: Int, tileZoom: Int): Double {
        val (lat, _) = tileXyToLatLon(0.0, ty.toDouble() + 0.5, tileZoom)
        val cellSideKm = (EARTH_CIRCUMFERENCE_KM * cos((lat * PI) / 180.0)) / 2.0.pow(cellZoom.toDouble())
        return cellSideKm * cellSideKm
    }

    /**
     * Z15 tile keys around a coordinate (`RustEtlBridge.swift:640-660`), used to build the
     * spatial query / region classification key sets. X wraps around the antimeridian, Y tiles
     * outside the world are skipped, [radiusTiles] is clamped to 0..4.
     *
     * Keys are unsigned 32-bit values stored in [Long].
     */
    @JvmStatic
    @JvmOverloads
    fun z15TileKeysAround(lat: Double, lon: Double, radiusTiles: Int = 1): List<Long> {
        val clampedLat = max(-MERCATOR_MAX_LAT, min(MERCATOR_MAX_LAT, lat))
        val n = (1 shl 15).toDouble()
        val fx = ((lon + 180.0) / 360.0) * n
        val latRad = clampedLat * PI / 180.0
        val fy = (1.0 - ln(tan(latRad) + 1.0 / cos(latRad)) / PI) * 0.5 * n
        val maxIndex = (1 shl 15) - 1
        val cx = floor(fx).toInt().coerceIn(0, maxIndex)
        val cy = floor(fy).toInt().coerceIn(0, maxIndex)
        val r = radiusTiles.coerceIn(0, 4)
        val keys = ArrayList<Long>((2 * r + 1) * (2 * r + 1))
        for (dx in -r..r) {
            val tx = (cx + dx + (1 shl 15)) and maxIndex
            for (dy in -r..r) {
                val ty = cy + dy
                if (ty < 0 || ty > maxIndex) continue
                keys.add((((tx.toLong()) shl 16) or ty.toLong()) and 0xFFFFFFFFL)
            }
        }
        return keys
    }
}
