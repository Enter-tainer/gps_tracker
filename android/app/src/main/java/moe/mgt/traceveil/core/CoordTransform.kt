package moe.mgt.traceveil.core

import kotlin.math.atan
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.sin
import kotlin.math.sinh
import kotlin.math.sqrt
import kotlin.math.tan

/** A WGS-84 latitude/longitude pair in degrees. */
data class LatLon(
    val lat: Double,
    val lon: Double,
)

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
 * WGS-84 geodesy and Web Mercator tile math.
 *
 * Android maps use OpenFreeMap (native WGS-84) and the tracker/cloud data is WGS-84, so every
 * coordinate is used as-is. Formulas mirror the shared Rust `coord.rs` so region, fog and tile
 * arithmetic stays identical to the other Traceveil clients.
 */
object CoordTransform {
    const val PI: Double = Math.PI

    const val EARTH_RADIUS_M: Double = 6_371_000.0
    const val EARTH_CIRCUMFERENCE_KM: Double = 40075.016686

    const val MERCATOR_MAX_LAT: Double = 85.05112878
    const val DEFAULT_BOUNDING_PADDING: Double = 1.35
    const val MIN_BOUNDING_SPAN: Double = 0.004
    const val MAX_BOUNDING_LAT_SPAN: Double = 140.0
    const val MAX_BOUNDING_LON_SPAN: Double = 300.0

    /** Great-circle distance in metres (haversine, mean earth radius 6,371,000 m). */
    @JvmStatic
    fun haversineMeters(
        lat1: Double,
        lon1: Double,
        lat2: Double,
        lon2: Double,
    ): Double {
        val r = EARTH_RADIUS_M
        val dLat = (lat2 - lat1) * PI / 180.0
        val dLon = (lon2 - lon1) * PI / 180.0
        val s1 = sin(dLat / 2.0)
        val s2 = sin(dLon / 2.0)
        val h = s1 * s1 + cos(lat1 * PI / 180.0) * cos(lat2 * PI / 180.0) * s2 * s2
        return 2.0 * r * atan2(sqrt(h), sqrt(max(0.0, 1.0 - h)))
    }

    /**
     * Shortest distance in metres from `(lat, lon)` to segment `(lat1, lon1) -> (lat2, lon2)`
     * using local equirectangular projection (matches Web `coordTransform.ts`).
     */
    @JvmStatic
    fun pointToSegmentDistanceMeters(
        lat: Double,
        lon: Double,
        lat1: Double,
        lon1: Double,
        lat2: Double,
        lon2: Double,
    ): Double {
        val cosLat = cos((lat * PI) / 180.0)
        val mPerDegLat = 111_319.9
        val mPerDegLon = 111_319.9 * cosLat

        val x1 = (lon1 - lon) * mPerDegLon
        val y1 = (lat1 - lat) * mPerDegLat
        val x2 = (lon2 - lon) * mPerDegLon
        val y2 = (lat2 - lat) * mPerDegLat

        val dx = x2 - x1
        val dy = y2 - y1
        val lenSq = dx * dx + dy * dy
        if (lenSq <= 1e-9) return hypot(x1, y1)
        val t = (-(x1 * dx + y1 * dy) / lenSq).coerceIn(0.0, 1.0)
        return hypot(x1 + t * dx, y1 + t * dy)
    }

    /**
     * Bounding region for a list of coordinates with the same padding/min-span/clamping rules as
     * `CoordTransform.boundingRegion(for:paddingFactor:)`; null for an empty list.
     */
    @JvmStatic
    @JvmOverloads
    fun boundingRegion(
        coordinates: List<LatLon>,
        paddingFactor: Double = DEFAULT_BOUNDING_PADDING,
    ): MapRegion? {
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
    fun latLonToTileFractional(
        lat: Double,
        lon: Double,
        zoom: Int,
    ): Pair<Double, Double> {
        val n = 2.0.pow(zoom.toDouble())
        val clamped = clampMercatorLat(lat)
        val latRad = (clamped * PI) / 180.0
        val fx = ((lon + 180.0) / 360.0) * n
        val fy = ((1.0 - ln(tan(latRad) + 1.0 / cos(latRad)) / PI) / 2.0) * n
        return fx to fy
    }

    /** Inverse of [latLonToTileFractional]: fractional (or integer) tile coordinates to WGS-84. */
    @JvmStatic
    fun tileXyToLatLon(
        tx: Double,
        ty: Double,
        zoom: Int,
    ): LatLon {
        val n = 2.0.pow(zoom.toDouble())
        val lon = (tx / n) * 360.0 - 180.0
        val latRad = atan(sinh(PI * (1.0 - (2.0 * ty) / n)))
        val lat = (latRad * 180.0) / PI
        return LatLon(lat, lon)
    }

    /** Integer tile coordinate (floor, clamped to the valid tile range) at [zoom]. */
    @JvmStatic
    fun latLonToTile(
        lat: Double,
        lon: Double,
        zoom: Int,
    ): Pair<Int, Int> {
        val (fx, fy) = latLonToTileFractional(lat, lon, zoom)
        val maxTile = (1 shl zoom) - 1
        val tx = floor(fx).toInt().coerceIn(0, maxTile)
        val ty = floor(fy).toInt().coerceIn(0, maxTile)
        return tx to ty
    }

    /** Packs 16-bit tile coordinates into the unsigned 32-bit key `(tx << 16) | ty` as [Long]. */
    @JvmStatic
    fun encodeTileKey(
        tx: Int,
        ty: Int,
    ): Long = ((((tx and 0xFFFF).toLong()) shl 16) or (ty and 0xFFFF).toLong()) and 0xFFFFFFFFL

    /** Unpacks a tile key ([Long] or raw [Int] bit pattern) into `(tx, ty)`. */
    @JvmStatic
    fun decodeTileKey(key: Long): Pair<Int, Int> = (((key ushr 16) and 0xFFFFL).toInt()) to ((key and 0xFFFFL).toInt())

    @JvmStatic
    fun decodeTileKey(key: Int): Pair<Int, Int> = decodeTileKey(key.toLong() and 0xFFFFFFFFL)

    /**
     * Area in km² of one Z21 cell that lies in Z15 tile row [ty] (`coord.rs:100-105`). Used by
     * fog statistics and region explored-area accounting.
     */
    @JvmStatic
    fun cellAreaKm2AtTileY(
        ty: Long,
        cellZoom: Int,
        tileZoom: Int,
    ): Double {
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
    fun z15TileKeysAround(
        lat: Double,
        lon: Double,
        radiusTiles: Int = 1,
    ): List<Long> {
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

    /**
     * All Z15 tile keys covering a WGS-84 bounding box (matches Web `getZ15TilesForBbox`),
     * capped to [maxTiles] so huge zooms stay within the Worker's query cap.
     */
    @JvmStatic
    @JvmOverloads
    fun z15TileKeysForBbox(
        minLat: Double,
        minLon: Double,
        maxLat: Double,
        maxLon: Double,
        maxTiles: Int = 1600,
    ): List<Long> {
        val loLat = min(minLat, maxLat)
        val hiLat = max(minLat, maxLat)
        val loLon = min(minLon, maxLon)
        val hiLon = max(minLon, maxLon)
        val (nwTx, nwTy) = latLonToTile(hiLat, loLon, 15)
        val (seTx, seTy) = latLonToTile(loLat, hiLon, 15)
        val xStart = min(nwTx, seTx)
        val xEnd = max(nwTx, seTx)
        val yStart = min(nwTy, seTy)
        val yEnd = max(nwTy, seTy)
        val out = ArrayList<Long>()
        for (tx in xStart..xEnd) {
            for (ty in yStart..yEnd) {
                out.add(encodeTileKey(tx, ty))
                if (out.size >= maxTiles) return out
            }
        }
        return out
    }

    /** Z15 tile keys covering a circle of radius [radiusMeters] around `(lat, lon)`. */
    @JvmStatic
    @JvmOverloads
    fun z15TileKeysForPointRadius(
        lat: Double,
        lon: Double,
        radiusMeters: Double,
        maxTiles: Int = 1600,
    ): List<Long> {
        val pad = max(10.0, radiusMeters) * 1.15
        val dLat = pad / 111_000.0
        val dLon = pad / (111_000.0 * max(0.2, cos((lat * PI) / 180.0)))
        return z15TileKeysForBbox(
            minLat = (lat - dLat).coerceIn(-MERCATOR_MAX_LAT, MERCATOR_MAX_LAT),
            minLon = (lon - dLon).coerceIn(-180.0, 180.0),
            maxLat = (lat + dLat).coerceIn(-MERCATOR_MAX_LAT, MERCATOR_MAX_LAT),
            maxLon = (lon + dLon).coerceIn(-180.0, 180.0),
            maxTiles = maxTiles,
        )
    }
}
