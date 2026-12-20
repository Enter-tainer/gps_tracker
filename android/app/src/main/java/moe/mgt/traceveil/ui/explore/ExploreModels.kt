package moe.mgt.traceveil.ui.explore

import androidx.compose.ui.graphics.Color
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.native.FogRenderStyle
import moe.mgt.traceveil.core.track.GpsPoint
import moe.mgt.traceveil.core.track.PreviewCoord
import java.util.UUID
import kotlin.math.abs
import kotlin.math.ceil

enum class ExploreMode(
    val label: String,
) {
    FOG("迷雾"),
    REGIONS("足迹"),
    TRACKS("轨迹"),
}

enum class SpatialQueryTool(
    val label: String,
) {
    POINT("点查"),
    BBOX("框选"),
}

sealed interface SpatialQueryShape {
    data class Point(
        val lat: Double,
        val lon: Double,
        val radiusMeters: Double,
    ) : SpatialQueryShape

    data class Bbox(
        val minLat: Double,
        val minLon: Double,
        val maxLat: Double,
        val maxLon: Double,
    ) : SpatialQueryShape
}

enum class FogLodPreference(
    val raw: String,
    val label: String,
) {
    HYBRID("hybrid", "智能混合"),
    FINE("fine", "全程精细"),
    ;

    companion object {
        fun fromRaw(raw: String?): FogLodPreference = entries.firstOrNull { it.raw == raw } ?: HYBRID
    }
}

/** OpenFreeMap vector styles + a satellite raster style assembled from Esri World Imagery and OpenFreeMap labels. */
enum class MapStyleChoice(
    val raw: String,
    val label: String,
    val url: String?,
    val attribution: String,
) {
    LIBERTY("liberty", "Liberty · 标准", "https://tiles.openfreemap.org/styles/liberty", "OpenFreeMap · OpenMapTiles · OpenStreetMap"),
    BRIGHT("bright", "Bright · 明亮", "https://tiles.openfreemap.org/styles/bright", "OpenFreeMap · OpenMapTiles · OpenStreetMap"),
    DARK("dark", "Dark · 暗夜", "https://tiles.openfreemap.org/styles/dark", "OpenFreeMap · OpenMapTiles · OpenStreetMap"),
    FIORD("fiord", "Fiord · 峡湾", "https://tiles.openfreemap.org/styles/fiord", "OpenFreeMap · OpenMapTiles · OpenStreetMap"),
    SATELLITE("satellite", "卫星影像", null, "Esri World Imagery · OpenFreeMap · OpenStreetMap"),
    ;

    companion object {
        fun fromRaw(raw: String?): MapStyleChoice = entries.firstOrNull { it.raw == raw } ?: BRIGHT
    }
}

enum class MapOverlayStrategy(
    val raw: String,
) {
    HYBRID("hybrid"),
    FINE_ONLY("fineOnly"),
    REGIONS_ONLY("regionsOnly"),
    NONE("none"),
    ;

    fun shouldRenderRegion(z: Int): Boolean =
        when (this) {
            NONE, FINE_ONLY -> false
            REGIONS_ONLY -> true
            HYBRID -> z <= 10
        }

    fun regionLayerId(z: Int): Int =
        when {
            z <= 3 -> 0
            z <= 5 -> 1
            z <= 7 -> 2
            else -> 3
        }
}

sealed interface MapCameraRequest {
    val token: String

    data class Centered(
        val lat: Double,
        val lon: Double,
        val zoom: Double = 15.2,
        override val token: String = UUID.randomUUID().toString(),
    ) : MapCameraRequest

    data class Fitting(
        val minLat: Double,
        val maxLat: Double,
        val minLon: Double,
        val maxLon: Double,
        val padding: Int = 96,
        /** Asymmetric screen insets in dp, keeping fitted geometry clear of the HUD and bottom sheet. */
        val insetLeftDp: Int = 0,
        val insetTopDp: Int = 0,
        val insetRightDp: Int = 0,
        val insetBottomDp: Int = 0,
        override val token: String = UUID.randomUUID().toString(),
    ) : MapCameraRequest
}

/** Immutable snapshot consumed by the MapLibre renderer and the local fog tile server. */
data class MapDataSnapshot(
    val strategy: MapOverlayStrategy = MapOverlayStrategy.NONE,
    val fogHandle: moe.mgt.traceveil.core.cloud.CloudFogHandle? = null,
    val regionHandle: moe.mgt.traceveil.core.cloud.CloudRegionHandle? = null,
    /** Visited administrative regions (rid + heat), used to drive vector region feature-state. */
    val visitedRegions: List<CloudVisitedRegion> = emptyList(),
    val fogStyle: FogRenderStyle = FogRenderStyle.DARK,
    val fogOpacity: Int = 215,
    val selectedRegionRid: Int = 0,
    val overviewSegments: List<List<PreviewCoord>> = emptyList(),
    val selectedSegments: List<List<PreviewCoord>> = emptyList(),
    val playbackPoint: PreviewCoord? = null,
    val liveCoord: PreviewCoord? = null,
    val liveEpeMeters: Double? = null,
    val liveTrailSegments: List<List<PreviewCoord>> = emptyList(),
    val queryPin: PreviewCoord? = null,
    val spatialShape: SpatialQueryShape? = null,
    val startPoint: PreviewCoord? = null,
    val endPoint: PreviewCoord? = null,
    val overviewColorHex: String = "#66F2A93B",
    val selectedColorHex: String = "#FFF97316",
    val liveColorHex: String = "#FF3B82F6",
) {
    val overlayKey: String
        get() =
            listOf(
                strategy.raw,
                fogStyle.wire,
                fogOpacity,
                selectedRegionRid,
            ).joinToString("_")

    /**
     * Administrative regions are drawn as native MapLibre vector tiles (crisp outlines and
     * data-driven fills) whenever a region handle and a region-showing strategy are present;
     * the Rust-rendered raster overlay remains for fine fog and older handles without vector state.
     */
    val usesNativeRegionVectors: Boolean
        get() =
            regionHandle != null &&
                (strategy == MapOverlayStrategy.REGIONS_ONLY || strategy == MapOverlayStrategy.HYBRID)
}

/** A WGS-84 bounding box or track segment. */
data class MapBounds(
    val minLat: Double,
    val maxLat: Double,
    val minLon: Double,
    val maxLon: Double,
)

/** Same break threshold as Web `FogMapView.selectedTracksGeoJson` (haversine metres between fixes). */
const val TRACK_CONTINUITY_BREAK_METERS: Double = 2000.0

/** Up to this many fixes, every selected-track point is drawn (Web parity, no stride). */
const val TRACK_FULL_DETAIL_MAX_POINTS: Int = 30_000

/**
 * Splits a selected track into continuous polylines using the Web rules: every consecutive fix is
 * drawn, and a new segment starts only when the distance between adjacent raw fixes exceeds
 * [TRACK_CONTINUITY_BREAK_METERS] (or a fix is non-finite / out of range).
 *
 * Tracks larger than [TRACK_FULL_DETAIL_MAX_POINTS] are decimated per already-split segment; each
 * segment keeps its first and last fix so no gap is introduced or bridged by sampling.
 */
fun buildTrackSegments(
    points: List<GpsPoint>,
    maxFullDetailPoints: Int = TRACK_FULL_DETAIL_MAX_POINTS,
): List<List<PreviewCoord>> {
    if (points.size < 2) return emptyList()
    val runs = ArrayList<ArrayList<GpsPoint>>()
    var run: ArrayList<GpsPoint>? = null
    for (p in points) {
        val valid =
            p.latitude.isFinite() && p.longitude.isFinite() &&
                abs(p.latitude) <= 90.0 && abs(p.longitude) <= 180.0
        if (!valid) {
            run?.let { runs += it }
            run = null
            continue
        }
        val active = run
        if (active == null) {
            run = arrayListOf(p)
            continue
        }
        val prev = active[active.size - 1]
        if (CoordTransform.haversineMeters(prev.latitude, prev.longitude, p.latitude, p.longitude) >
            TRACK_CONTINUITY_BREAK_METERS
        ) {
            runs += active
            run = arrayListOf(p)
        } else {
            active += p
        }
    }
    run?.let { runs += it }

    val stride =
        if (points.size <= maxFullDetailPoints) {
            1
        } else {
            ceil(points.size.toDouble() / maxFullDetailPoints.toDouble()).toInt().coerceAtLeast(1)
        }
    val out = ArrayList<List<PreviewCoord>>(runs.size)
    for (r in runs) {
        if (r.size < 2) continue
        if (stride == 1) {
            out += r.map { PreviewCoord(it.latitude, it.longitude) }
            continue
        }
        val sampled = ArrayList<PreviewCoord>((r.size + stride - 1) / stride + 1)
        var i = 0
        while (i < r.size) {
            val p = r[i]
            sampled += PreviewCoord(p.latitude, p.longitude)
            i += stride
        }
        val last = r[r.size - 1]
        val lastCoord = PreviewCoord(last.latitude, last.longitude)
        if (sampled[sampled.size - 1] != lastCoord) sampled += lastCoord
        if (sampled.size >= 2) out += sampled
    }
    return out
}

/** Line colours matching iOS (systemCyan 62%, systemOrange, systemBlue). */
val MapOverviewColor = Color(0x9E32ADE6)
val MapSelectedColor = Color(0xFFF97316)
val MapLiveColor = Color(0xFF3B82F6)
