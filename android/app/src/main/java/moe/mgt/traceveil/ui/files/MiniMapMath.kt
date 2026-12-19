package moe.mgt.traceveil.ui.files

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.LatLon
import moe.mgt.traceveil.core.track.PreviewCoord
import kotlin.math.abs
import kotlin.math.floor
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min

/**
 * Pure tile/projection math for the local-track map thumbnails (iOS `TrackMiniMapPreview`,
 * `MapViews.swift:401-530`). Kept free of Android types so it can be unit-tested on the JVM.
 *
 * Geometry mirrors the iOS snapshotter request:
 *  - display coordinates are GCJ-02 adjusted according to [GcjCorrectionMode] when needed;
 *  - the region is the coordinate bounding box padded by [MINI_MAP_PADDING_FACTOR] (1.48x) with a
 *    minimum span of [MINI_MAP_MIN_SPAN_DEGREES] (0.004°, same as `MKCoordinateSpan` there);
 *  - the visible Web-Mercator window covers that region and extends along the wider axis to fill
 *    the thumbnail, like MapKit fits the requested region to the snapshot's aspect ratio.
 */

/** Padding applied to the track's bounding box, matching iOS `TrackMiniMapPreview` (1.48). */
internal const val MINI_MAP_PADDING_FACTOR: Double = 1.48

/** Minimum latitude/longitude span in degrees, matching `max(0.004, …)` in iOS. */
internal const val MINI_MAP_MIN_SPAN_DEGREES: Double = 0.004

internal const val MINI_MAP_TILE_SIZE: Int = 256
internal const val MINI_MAP_MIN_ZOOM: Int = 2
internal const val MINI_MAP_MAX_ZOOM: Int = 18

/** Geographic window requested for the snapshot: centre plus padded lat/lon spans. */
internal data class MiniMapRegion(
    val centerLat: Double,
    val centerLon: Double,
    val latSpan: Double,
    val lonSpan: Double,
)

/** A point in thumbnail pixel coordinates (origin top-left). */
internal data class MiniMapPoint(val x: Float, val y: Float)

/** Destination rectangle of one tile inside the thumbnail bitmap, in pixels. */
internal data class MiniMapRect(val left: Float, val top: Float, val right: Float, val bottom: Float) {
    val width: Float get() = right - left
    val height: Float get() = bottom - top
}

/**
 * One 256px tile to fetch and where to draw it. [x]/[y] are the URL tile coordinates (x wrapped
 * into `0 until 2^zoom`, y clamped to the world); [column]/[row] are the unwrapped grid cells used
 * to place the tile, so viewports crossing the antimeridian can place wrapped tiles on either side.
 */
internal data class MiniMapTile(
    val zoom: Int,
    val x: Int,
    val y: Int,
    val column: Int,
    val row: Int,
    val dest: MiniMapRect,
)

/**
 * Complete tile layout for a thumbnail of [width] x [height] pixels: which OSM tiles to load at
 * [zoom], where they land, and the Web-Mercator projection for drawing track points on top.
 */
internal data class MiniMapViewport(
    val width: Int,
    val height: Int,
    val zoom: Int,
    val tileSize: Int,
    val scale: Double,
    val centerLat: Double,
    val centerLon: Double,
    val leftWorldPx: Double,
    val topWorldPx: Double,
    val tiles: List<MiniMapTile>,
) {
    val worldSizePx: Double get() = tileSize.toDouble() * (1 shl zoom)

    /**
     * Projects a WGS-84 lat/lon (already GCJ-adjusted when the user enabled the correction) into
     * thumbnail pixels using the same Web-Mercator frame as the tiles. Handles antimeridian wrap
     * by taking the shortest longitude delta from the viewport centre.
     */
    fun project(lat: Double, lon: Double): MiniMapPoint {
        val world = worldSizePx
        var dx = miniMapMercatorX(lon) - miniMapMercatorX(centerLon)
        if (dx > 0.5) dx -= 1.0 else if (dx < -0.5) dx += 1.0
        val dy = miniMapMercatorY(lat) - miniMapMercatorY(centerLat)
        return MiniMapPoint(
            x = (width / 2.0 + dx * world * scale).toFloat(),
            y = (height / 2.0 + dy * world * scale).toFloat(),
        )
    }
}

/** Clamp lat to the Web-Mercator valid band. */
private const val MINI_MAP_MERCATOR_MAX_LAT: Double = 85.05112878

internal fun miniMapMercatorX(lon: Double): Double = (lon + 180.0) / 360.0

internal fun miniMapMercatorY(lat: Double): Double {
    val clamped = lat.coerceIn(-MINI_MAP_MERCATOR_MAX_LAT, MINI_MAP_MERCATOR_MAX_LAT)
    val rad = Math.toRadians(clamped)
    return (1.0 - ln(kotlin.math.tan(rad) + 1.0 / kotlin.math.cos(rad)) / Math.PI) / 2.0
}

/**
 * Display coordinates for the thumbnail: applies the same GCJ-02 shift as iOS
 * `CoordTransform.displayCoordinate(lat, lon, mode: gcjMode)` when the mode asks for it.
 */
internal fun miniMapDisplayCoords(
    coords: List<PreviewCoord>,
    mode: GcjCorrectionMode,
): List<PreviewCoord> {
    if (mode == GcjCorrectionMode.OFF) return coords
    return coords.map { c ->
        val d = CoordTransform.displayCoordinate(c.lat, c.lon, mode)
        PreviewCoord(d.lat, d.lon)
    }
}

/** Region computed from already display-adjusted coordinates. */
internal fun miniMapRegionForDisplay(displayCoords: List<PreviewCoord>): MiniMapRegion? {
    if (displayCoords.isEmpty()) return null
    val latLons = displayCoords.map { LatLon(it.lat, it.lon) }
    val region = CoordTransform.boundingRegion(latLons, MINI_MAP_PADDING_FACTOR) ?: return null
    return MiniMapRegion(
        centerLat = region.centerLat,
        centerLon = region.centerLon,
        latSpan = region.latSpan,
        lonSpan = region.lonSpan,
    )
}

/** Region for raw preview coordinates, applying [mode] before measuring the bounding box. */
internal fun miniMapRegion(coords: List<PreviewCoord>, mode: GcjCorrectionMode): MiniMapRegion? =
    miniMapRegionForDisplay(miniMapDisplayCoords(coords, mode))

/**
 * Chooses the OSM zoom level for [region] rendered into a [widthPx] x [heightPx] viewport.
 *
 * Let R = min(width / xSpanNorm, height / ySpanNorm) be the world-pixel size needed so that the
 * requested padded region fits on the limiting axis at 1:1. Picking the power-of-two zoom whose
 * world size is nearest to R keeps the tile-to-view scale in [0.707, 1.414] — never more than a
 * mild upscale, and fewer tile requests than always-downscaling.
 */
internal fun miniMapZoomFor(
    region: MiniMapRegion,
    widthPx: Int,
    heightPx: Int,
    tileSize: Int = MINI_MAP_TILE_SIZE,
): Int {
    if (widthPx <= 0 || heightPx <= 0) return MINI_MAP_MIN_ZOOM
    val xReq = max(region.lonSpan / 360.0, 1e-12)
    val yReq = max(
        abs(
            miniMapMercatorY(region.centerLat + region.latSpan / 2.0) -
                miniMapMercatorY(region.centerLat - region.latSpan / 2.0),
        ),
        1e-12,
    )
    val fitWorldPx = min(widthPx / xReq, heightPx / yReq)
    val ideal = ln(fitWorldPx / tileSize) / ln(2.0)
    return floor(ideal + 0.5).toInt().coerceIn(MINI_MAP_MIN_ZOOM, MINI_MAP_MAX_ZOOM)
}

/**
 * Builds the tile layout requested for [region] at [widthPx] x [heightPx]. Returns null for a
 * non-positive viewport; [MiniMapViewport.tiles] is empty only when the whole viewport lies outside
 * the Web-Mercator world.
 */
internal fun miniMapViewport(
    region: MiniMapRegion,
    width: Int,
    height: Int,
    tileSize: Int = MINI_MAP_TILE_SIZE,
): MiniMapViewport? {
    if (width <= 0 || height <= 0) return null
    val zoom = miniMapZoomFor(region, width, height, tileSize)
    val n = 1 shl zoom
    val world = tileSize.toDouble() * n
    val xReq = max(region.lonSpan / 360.0, 1e-12)
    val yReq = max(
        abs(
            miniMapMercatorY(region.centerLat + region.latSpan / 2.0) -
                miniMapMercatorY(region.centerLat - region.latSpan / 2.0),
        ),
        1e-12,
    )
    val fitWorldPx = min(width / xReq, height / yReq)
    val scale = fitWorldPx / world
    val centerX = miniMapMercatorX(region.centerLon) * world
    val centerY = miniMapMercatorY(region.centerLat) * world
    val visibleWorldW = width / scale
    val visibleWorldH = height / scale
    val left = centerX - visibleWorldW / 2.0
    val top = centerY - visibleWorldH / 2.0

    val firstCol = floor(left / tileSize).toInt()
    val lastCol = floor((left + visibleWorldW - 1e-7) / tileSize).toInt()
    val firstRow = floor(top / tileSize).toInt()
    val lastRow = floor((top + visibleWorldH - 1e-7) / tileSize).toInt()
    val rowStart = firstRow.coerceAtLeast(0)
    val rowEnd = lastRow.coerceAtMost(n - 1)

    val tiles = ArrayList<MiniMapTile>()
    if (rowStart <= rowEnd) {
        val destSize = (tileSize * scale).toFloat()
        for (row in rowStart..rowEnd) {
            val destTop = ((row * tileSize - top) * scale).toFloat()
            for (col in firstCol..lastCol) {
                val destLeft = ((col * tileSize - left) * scale).toFloat()
                tiles.add(
                    MiniMapTile(
                        zoom = zoom,
                        x = Math.floorMod(col, n),
                        y = row,
                        column = col,
                        row = row,
                        dest = MiniMapRect(
                            left = destLeft,
                            top = destTop,
                            right = destLeft + destSize,
                            bottom = destTop + destSize,
                        ),
                    ),
                )
            }
        }
    }
    return MiniMapViewport(
        width = width,
        height = height,
        zoom = zoom,
        tileSize = tileSize,
        scale = scale,
        centerLat = region.centerLat,
        centerLon = region.centerLon,
        leftWorldPx = left,
        topWorldPx = top,
        tiles = tiles,
    )
}

/** Stable key for a decoded tile bitmap in the memory + disk caches. */
internal fun miniMapTileKey(zoom: Int, x: Int, y: Int): String = "v1/$zoom/$x/$y"

/**
 * Cache key for a composed thumbnail. Mirrors the inputs that change the bitmap: track identity,
 * preview coordinates, GCJ display mode, light/dark styling and pixel size.
 */
internal fun miniMapThumbnailKey(
    cacheId: String,
    coords: List<PreviewCoord>,
    gcjMode: GcjCorrectionMode,
    dark: Boolean,
    width: Int,
    height: Int,
): String = "v1|$cacheId|${coords.size}|${coords.hashCode()}|${gcjMode.rawValue}|${if (dark) "dark" else "light"}|${width}x$height"
