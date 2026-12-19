package moe.mgt.traceveil.ui.preview

import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import java.util.Locale
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.round

/**
 * Shared geometry for static OpenFreeMap vector previews (Files track thumbnails and the
 * Dashboard live mini-map basemap).
 *
 * MapLibre's camera zoom 0 renders a 512 CSS-pixel world; on a device with density D the same
 * camera spans `512 * 2^zoom * D` bitmap pixels. [MapPreviewProjection] mirrors that projection so
 * Compose overlays (tracks, live fix, heading, EPE) land on the exact pixel of the cached vector
 * snapshot rendered by [MapPreviewSnapshotter]. Pure Kotlin, unit-testable on the JVM.
 */

internal const val MAP_PREVIEW_TILE_SIZE: Double = 512.0
internal const val MAP_PREVIEW_MERCATOR_MAX_LAT: Double = 85.05112878
internal const val MAP_PREVIEW_MIN_ZOOM: Double = 2.0
internal const val MAP_PREVIEW_MAX_ZOOM: Double = 19.0
internal const val MAP_PREVIEW_PADDING_FACTOR: Double = 1.48
internal const val MAP_PREVIEW_MIN_SPAN_DEGREES: Double = 0.004
internal const val MAP_PREVIEW_MAX_SPAN_DEGREES: Double = 300.0

internal data class MapPreviewCamera(
    val latitude: Double,
    val longitude: Double,
    val zoom: Double,
)

internal data class MapPreviewPoint(
    val x: Float,
    val y: Float,
)

internal data class MapPreviewRequest(
    val style: MapStyleChoice,
    val camera: MapPreviewCamera,
    val widthPx: Int,
    val heightPx: Int,
    val density: Float,
)

/** Normalises a camera to the precision used for both rendering and cache keys. */
internal fun normalizePreviewCamera(
    latitude: Double,
    longitude: Double,
    zoom: Double,
): MapPreviewCamera =
    MapPreviewCamera(
        latitude = round(latitude * 10_000.0) / 10_000.0,
        longitude = round(longitude * 10_000.0) / 10_000.0,
        zoom = round(zoom * 10_000.0) / 10_000.0,
    )

internal fun previewCameraIsFinite(camera: MapPreviewCamera): Boolean =
    camera.latitude.isFinite() && camera.longitude.isFinite() && camera.zoom.isFinite() &&
        abs(camera.latitude) <= MAP_PREVIEW_MERCATOR_MAX_LAT &&
        abs(camera.longitude) <= 180.0 &&
        camera.zoom in 0.0..24.0

internal fun previewRequestIsValid(request: MapPreviewRequest): Boolean =
    request.widthPx > 0 && request.heightPx > 0 && request.density.isFinite() &&
        request.density > 0f && previewCameraIsFinite(request.camera)

/** Stable cache key: style + camera (already quantised) + physical viewport + density. */
internal fun mapPreviewCacheKey(request: MapPreviewRequest): String =
    String.format(
        Locale.US,
        "v1|%s|%.4f|%.4f|%.4f|%dx%d|%.3f",
        request.style.raw,
        request.camera.latitude,
        request.camera.longitude,
        request.camera.zoom,
        request.widthPx,
        request.heightPx,
        request.density,
    )

/** Fractional Web-Mercator x/y in [0, 1] (y grows south). */
internal fun previewMercatorX(lon: Double): Double = (lon + 180.0) / 360.0

internal fun previewMercatorY(lat: Double): Double {
    val clamped = lat.coerceIn(-MAP_PREVIEW_MERCATOR_MAX_LAT, MAP_PREVIEW_MERCATOR_MAX_LAT)
    val rad = Math.toRadians(clamped)
    return (1.0 - ln(kotlin.math.tan(rad) + 1.0 / kotlin.math.cos(rad)) / Math.PI) / 2.0
}

/** WGS-84 -> pixels of a snapshot bitmap of [widthPx] x [heightPx] at [density]. */
internal class MapPreviewProjection(
    val camera: MapPreviewCamera,
    val widthPx: Int,
    val heightPx: Int,
    val density: Float,
) {
    private val worldPx: Double = MAP_PREVIEW_TILE_SIZE * Math.pow(2.0, camera.zoom) * density
    private val centerX: Double = previewMercatorX(camera.longitude)
    private val centerY: Double = previewMercatorY(camera.latitude)

    fun project(
        lat: Double,
        lon: Double,
    ): MapPreviewPoint {
        var dx = previewMercatorX(lon) - centerX
        if (dx > 0.5) {
            dx -= 1.0
        } else if (dx < -0.5) {
            dx += 1.0
        }
        val dy = previewMercatorY(lat) - centerY
        return MapPreviewPoint(
            x = (widthPx / 2.0 + dx * worldPx).toFloat(),
            y = (heightPx / 2.0 + dy * worldPx).toFloat(),
        )
    }

    /** Pixel radius for a real EPE distance in metres at the fix; null outside the shared range. */
    fun epeRadiusPx(
        lat: Double,
        lon: Double,
        epeMeters: Double?,
    ): Float? {
        if (epeMeters == null || !epeMeters.isFinite() || epeMeters <= 1.0 || epeMeters >= 1000.0) return null
        if (!lat.isFinite() || !lon.isFinite() || abs(lat) > 85.0) return null
        val center = project(lat, lon)
        val north = project(lat + epeMeters / 111_320.0, lon)
        val radius = kotlin.math.hypot((north.x - center.x).toDouble(), (north.y - center.y).toDouble()).toFloat()
        return radius.takeIf { it.isFinite() && it > 0f }
    }
}

/** Picks a camera that fits the real coordinates (padded like the iOS MapKit snapshotter). */
internal fun fitPreviewCamera(
    coords: List<PreviewCoord>,
    widthPx: Int,
    heightPx: Int,
    density: Float,
): MapPreviewCamera? {
    if (widthPx <= 0 || heightPx <= 0 || !density.isFinite() || density <= 0f) return null
    val valid =
        coords.filter {
            it.lat.isFinite() && it.lon.isFinite() && abs(it.lat) <= MAP_PREVIEW_MERCATOR_MAX_LAT && abs(it.lon) <= 180.0
        }
    if (valid.isEmpty()) return null
    var minLat = valid.first().lat
    var maxLat = minLat
    var minLon = valid.first().lon
    var maxLon = minLon
    for (p in valid) {
        minLat = min(minLat, p.lat)
        maxLat = max(maxLat, p.lat)
        minLon = min(minLon, p.lon)
        maxLon = max(maxLon, p.lon)
    }
    val centerLat = (minLat + maxLat) / 2.0
    val centerLon = (minLon + maxLon) / 2.0
    val latSpan =
        min(
            max((maxLat - minLat) * MAP_PREVIEW_PADDING_FACTOR, MAP_PREVIEW_MIN_SPAN_DEGREES),
            140.0,
        )
    val lonSpan =
        min(
            max((maxLon - minLon) * MAP_PREVIEW_PADDING_FACTOR, MAP_PREVIEW_MIN_SPAN_DEGREES),
            MAP_PREVIEW_MAX_SPAN_DEGREES,
        )
    val xReq = max(lonSpan / 360.0, 1e-12)
    val yReq =
        max(
            abs(
                previewMercatorY(centerLat + latSpan / 2.0) - previewMercatorY(centerLat - latSpan / 2.0),
            ),
            1e-12,
        )
    val fitCssPx = min(widthPx / (density * xReq), heightPx / (density * yReq))
    val zoom =
        (ln(fitCssPx / MAP_PREVIEW_TILE_SIZE) / ln(2.0))
            .coerceIn(MAP_PREVIEW_MIN_ZOOM, MAP_PREVIEW_MAX_ZOOM)
    return normalizePreviewCamera(centerLat, centerLon, zoom)
}

/** Camera for a live fix at a fixed MapLibre zoom (Dashboard mirrors its detail map). */
internal fun livePreviewCamera(
    latitude: Double,
    longitude: Double,
    zoom: Double,
): MapPreviewCamera? {
    if (!latitude.isFinite() || !longitude.isFinite() || !zoom.isFinite()) return null
    if (abs(latitude) > MAP_PREVIEW_MERCATOR_MAX_LAT || abs(longitude) > 180.0) return null
    return normalizePreviewCamera(latitude, longitude, zoom.coerceIn(MAP_PREVIEW_MIN_ZOOM, MAP_PREVIEW_MAX_ZOOM))
}

/**
 * Keeps the cached live basemap camera stable while the fix is inside the central safe area;
 * recentres only when the fix moves beyond [thresholdFraction] of the viewport (or the zoom
 * changed). Returns [current] unchanged when no recenter is needed.
 */
internal fun updatedLivePreviewCamera(
    current: MapPreviewCamera?,
    latitude: Double,
    longitude: Double,
    zoom: Double,
    widthPx: Int,
    heightPx: Int,
    density: Float,
    thresholdFraction: Float = 0.24f,
): MapPreviewCamera? {
    val centered = livePreviewCamera(latitude, longitude, zoom) ?: return current
    if (current == null) return centered
    if (abs(current.zoom - centered.zoom) > 0.0005 || widthPx <= 0 || heightPx <= 0) return centered
    val projection = MapPreviewProjection(current, widthPx, heightPx, density)
    val p = projection.project(latitude, longitude)
    val limitX = widthPx * thresholdFraction.coerceIn(0.05f, 0.45f)
    val limitY = heightPx * thresholdFraction.coerceIn(0.05f, 0.45f)
    val offCenter = abs(p.x - widthPx / 2f) > limitX || abs(p.y - heightPx / 2f) > limitY
    return if (offCenter) centered else current
}

/** Requests that round a physical pixel size to a positive dp size for MapSnapshotter. */
internal fun snapshotDpSize(
    px: Int,
    density: Float,
): Int = max(1, kotlin.math.round(px / density).toInt())

/** Number of physical pixels MapLibre will allocate for the request's bitmap. */
internal fun snapshotBitmapSize(request: MapPreviewRequest): Pair<Int, Int> {
    val dpW = snapshotDpSize(request.widthPx, request.density)
    val dpH = snapshotDpSize(request.heightPx, request.density)
    return Pair(ceil(dpW * request.density).toInt(), ceil(dpH * request.density).toInt())
}
